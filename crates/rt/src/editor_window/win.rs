//! The Windows editor window (see the parent module): a top-level frame, the header strip and the
//! content container the plug-in parents its view in, all owned by the thread that made them.
//!
//! The frame's per-window data ([`Data`]) is boxed, its pointer kept in the frame's
//! `GWLP_USERDATA` from the moment `CreateWindowExW` returns until `WM_NCDESTROY`, which frees it.
//! It is only ever read on the frame's own thread (window procedures run there, and every public
//! entry point checks the calling thread first), and only through `Cell`s, so a window procedure
//! that re-enters (a popup menu runs a modal loop inside one) never finds it borrowed.

// Window sizes are i32 pixels clamped to 16 384 and message words are documented 16-bit fields:
// the casts below cannot lose anything that matters.
#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap, clippy::cast_sign_loss)]

use super::{
    Control, Follow, HeaderCell, HeaderClick, HeaderView, MenuItem, button_click, click_for, content_size, layout, menu_items, preset_items,
};
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontIndirectW, CreatePen, CreateSolidBrush, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, HDC, HFONT, HGDIOBJ,
    InvalidateRect, PAINTSTRUCT, PS_SOLID, RoundRect, SRCCOPY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow, SystemParametersInfoForDpi};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    EnumThreadWindows, GCW_ATOM, GW_CHILD, GWL_EXSTYLE, GWL_STYLE, GWLP_USERDATA, GetClassLongPtrW, GetClientRect, GetParent, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IDC_ARROW, IsChild, IsWindow, IsWindowVisible, LoadCursorW, MF_CHECKED, MF_GRAYED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, MINMAXINFO, MoveWindow, NONCLIENTMETRICSW, RegisterClassExW, SPI_GETNONCLIENTMETRICS, SW_HIDE, SW_SHOW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, ShowWindowAsync,
    TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_TOPALIGN, TrackPopupMenu, WA_INACTIVE, WM_ACTIVATE, WM_CAPTURECHANGED, WM_CLOSE, WM_DPICHANGED,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT, WM_SETFOCUS, WM_SIZE, WNDCLASSEXW,
    WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_OVERLAPPED, WS_SYSMENU, WS_VISIBLE,
};

/// `WM_MOUSELEAVE` (winuser.h).
const WM_MOUSELEAVE: u32 = 0x02A3;
const FRAME_STYLE: u32 = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}
const BG: COLORREF = rgb(0x1E, 0x1F, 0x22);
const CONTROL: COLORREF = rgb(0x2E, 0x30, 0x36);
const HOVER: COLORREF = rgb(0x3A, 0x3D, 0x45);
const BORDER: COLORREF = rgb(0x45, 0x48, 0x50);
const TEXT: COLORREF = rgb(0xE6, 0xE6, 0xE6);
const DIM: COLORREF = rgb(0x7A, 0x7F, 0x87);
const BYPASSED: COLORREF = rgb(0xC7, 0x7D, 0x1A);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().filter(|&c| c != 0).chain(Some(0)).collect()
}

fn owns_window(hwnd: HWND) -> bool {
    // SAFETY: both calls accept any handle value (an invalid one yields 0) and take no buffers.
    unsafe { GetWindowThreadProcessId(hwnd, std::ptr::null_mut()) == windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// The frame's per-window state (see the module docs).
struct Data {
    header: Cell<HWND>,
    content: Cell<HWND>,
    cell: Option<Arc<HeaderCell>>,
    dpi: Cell<u32>,
    /// The DPI changed since the editor host last took the scale ([`EditorWindow::take_scale_change`]).
    scale_changed: Cell<bool>,
    font: Cell<HFONT>,
    /// The plug-in content's size in pixels (what the plug-in reported or its child measures).
    size: Cell<(i32, i32)>,
    /// When the host last resized the frame (the size follow leaves the child that long).
    resized: Cell<Option<Instant>>,
    follow: Cell<(Option<(i32, i32)>, u32)>,
    /// The header generation and title last shown.
    shown: Cell<u64>,
    hover: Cell<Option<Control>>,
    pressed: Cell<Option<Control>>,
    tracking: Cell<bool>,
    /// The plug-in window that had focus when the frame was deactivated.
    focus: Cell<HWND>,
    /// A focus redirection is under way: a plug-in that answers its `WM_SETFOCUS` by focusing the
    /// frame again is not redirected again (no recursion).
    focusing: Cell<bool>,
    /// Hidden by transit with the main window (issue #173, [`super::Group::Park`]), not by the
    /// user: the editor stays open and comes back with the main window.
    parked: Cell<bool>,
    /// The content container is DPI-unaware and Windows stretches the plug-in (issue #153,
    /// [`stretch`]): `size` is then in the plug-in's 96-DPI pixels, and the container is that
    /// times the frame's DPI over 96.
    stretch: bool,
}

impl Data {
    fn header_h(&self) -> i32 {
        if self.cell.is_some() { super::header_height(self.dpi.get()) } else { 0 }
    }

    fn view(&self) -> HeaderView {
        self.cell.as_ref().map(|c| c.view()).unwrap_or_default()
    }
}

/// The frame's data, if `hwnd` is a live frame of this thread.
fn data<'a>(hwnd: HWND) -> Option<&'a Data> {
    if hwnd.is_null() || !owns_window(hwnd) {
        return None;
    }
    // SAFETY: `IsWindow` and `GetClassLongPtrW` accept any handle; only a window of our frame
    // class is read further.
    if unsafe { IsWindow(hwnd) } == 0 || unsafe { GetClassLongPtrW(hwnd, GCW_ATOM) } != usize::from(classes()?.frame) {
        return None;
    }
    // SAFETY: a frame of this thread: its user data is null or the `Data` box `EditorWindow::new`
    // put there, freed only by `WM_NCDESTROY` on this thread (after which the window is gone and
    // `IsWindow` above fails). The reference does not outlive this thread's use of the window:
    // callers use it within one message or one method call.
    unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Data).as_ref() }
}

#[derive(Clone, Copy)]
struct Classes {
    frame: u16,
    header: u16,
    content: u16,
}

fn register(name: &str, proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT) -> Option<u16> {
    // The name must outlive the class: kept for the process.
    let name: &'static [u16] = Box::leak(wide(name).into_boxed_slice());
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        // SAFETY: null asks for this process's module handle.
        hInstance: unsafe { GetModuleHandleW(std::ptr::null()) },
        hIcon: std::ptr::null_mut(),
        // SAFETY: a system cursor (null instance and a predefined id).
        hCursor: unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) },
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: name.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    // SAFETY: a fully initialized class description whose name lives for the process.
    let atom = unsafe { RegisterClassExW(&raw const wc) };
    (atom != 0).then_some(atom)
}

/// The three window classes, registered once per process.
fn classes() -> Option<Classes> {
    static CLASSES: OnceLock<Option<Classes>> = OnceLock::new();
    *CLASSES.get_or_init(|| {
        Some(Classes {
            frame: register("TransitEditorFrame", frame_proc)?,
            header: register("TransitEditorHeader", header_proc)?,
            content: register("TransitEditorContent", content_proc)?,
        })
    })
}

fn dpi_of(hwnd: HWND) -> u32 {
    // SAFETY: accepts any handle; 0 for an invalid one (then 96 is used).
    let d = unsafe { GetDpiForWindow(hwnd) };
    if d == 0 { 96 } else { d }
}

/// The outer size of a frame whose client area is `w`×`h` at `dpi`.
fn outer(hwnd: HWND, w: i32, h: i32, dpi: u32) -> (i32, i32) {
    // SAFETY: style reads of a live window of this thread (null reads 0, giving the default).
    let (style, ex) = unsafe { (GetWindowLongPtrW(hwnd, GWL_STYLE) as u32, GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32) };
    let style = if style == 0 { FRAME_STYLE } else { style };
    let mut r = RECT { left: 0, top: 0, right: w, bottom: h };
    // SAFETY: `r` is a valid, writable rect.
    unsafe { AdjustWindowRectExForDpi(&raw mut r, style, 0, ex, dpi) };
    (r.right.saturating_sub(r.left), r.bottom.saturating_sub(r.top))
}

fn font_for(dpi: u32) -> HFONT {
    let mut m = NONCLIENTMETRICSW { cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32, ..NONCLIENTMETRICSW::default() };
    // SAFETY: `m` is a writable NONCLIENTMETRICSW whose size is passed and set in `cbSize`.
    let ok = unsafe { SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, m.cbSize, (&raw mut m).cast::<c_void>(), 0, dpi) } != 0;
    if !ok {
        return std::ptr::null_mut();
    }
    // SAFETY: a LOGFONTW the system just filled in.
    unsafe { CreateFontIndirectW(&raw const m.lfMessageFont) }
}

/// Resizes the frame so its content area is `w`×`h` plug-in pixels (plus the strip), keeping its
/// position. A stretched window's content area is that times its DPI over 96 (issue #153).
fn set_content(hwnd: HWND, d: &Data, w: i32, h: i32) {
    // A stretched plug-in's synchronous resize request reaches here from its DPI-unaware window
    // procedure: the frame's work runs in the frame's own context (#153 review).
    let _frame = stretch::ThreadDpi::of_window(hwnd, d.stretch);
    let (w, h) = (w.clamp(1, 16_384), h.clamp(1, 16_384));
    d.size.set((w, h));
    let (w, h) = if d.stretch { (stretch::physical(w, d.dpi.get()), stretch::physical(h, d.dpi.get())) } else { (w, h) };
    let (cw, ch) = super::client_size(w, h, d.header_h());
    d.resized.set(Some(Instant::now()));
    let (ow, oh) = outer(hwnd, cw, ch, d.dpi.get());
    // SAFETY: a live frame of this thread; only its size changes (WM_SIZE lays the children out).
    unsafe { SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, ow, oh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) };
    lay_out(hwnd, d);
}

/// Places the strip and the content container in the frame's client area.
fn lay_out(hwnd: HWND, d: &Data) {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: a live frame of this thread; `r` is writable.
    unsafe { GetClientRect(hwnd, &raw mut r) };
    let hh = d.header_h();
    let (w, h) = content_size(r.right - r.left, r.bottom - r.top, hh);
    // SAFETY: each child is moved only when it is not null (checked below), and then it is a live
    // child of this frame, on this thread.
    unsafe {
        if !d.header.get().is_null() {
            MoveWindow(d.header.get(), 0, 0, w, hh, 1);
        }
        if !d.content.get().is_null() {
            MoveWindow(d.content.get(), 0, hh, w, h, 1);
        }
    }
}

/// The plug-in's own top child window in the content container, if it made one.
fn plugin_child(d: &Data) -> HWND {
    let content = d.content.get();
    if content.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: a live child of this thread's frame; null when it has no child.
    unsafe { GetWindow(content, GW_CHILD) }
}

/// Gives keyboard focus back to the plug-in: the window it had, or its top child. False when the
/// plug-in has no window to take it.
fn focus_plugin(d: &Data) -> bool {
    if d.focusing.get() {
        return false;
    }
    let content = d.content.get();
    let last = d.focus.get();
    // SAFETY: `IsWindow`/`IsChild` accept any handles; `SetFocus` only gets a live descendant of
    // our content container, which belongs to this thread's frame.
    unsafe {
        let target = if !last.is_null() && IsWindow(last) != 0 && IsChild(content, last) != 0 { last } else { plugin_child(d) };
        if target.is_null() {
            return false;
        }
        d.focusing.set(true);
        SetFocus(target);
        d.focusing.set(false);
        true
    }
}

unsafe extern "system" fn frame_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE => {
            // Closing only hides: the editor link notices in `idle` and tears the view down first.
            if let Some(d) = data(hwnd) {
                d.parked.set(false);
            }
            // SAFETY: the window this procedure was called for.
            unsafe { ShowWindow(hwnd, SW_HIDE) };
            return 0;
        }
        WM_GETMINMAXINFO => {
            // The frame may be as small as the plug-in: no system minimum width (which would
            // leave an empty strip beside a narrow plug-in).
            // SAFETY: for this message `lparam` points to the MINMAXINFO to fill in.
            if let Some(m) = unsafe { (lparam as *mut MINMAXINFO).as_mut() } {
                m.ptMinTrackSize = POINT { x: 1, y: 1 };
            }
            return 0;
        }
        WM_SIZE => {
            if let Some(d) = data(hwnd) {
                lay_out(hwnd, d);
            }
        }
        WM_ACTIVATE => {
            if let Some(d) = data(hwnd) {
                if (wparam & 0xFFFF) as u32 == WA_INACTIVE {
                    // SAFETY: no arguments; the focus window of this thread (or null).
                    let f = unsafe { GetFocus() };
                    // SAFETY: `IsChild` accepts any handles.
                    if !f.is_null() && unsafe { IsChild(d.content.get(), f) } != 0 {
                        d.focus.set(f);
                    }
                } else if focus_plugin(d) {
                    return 0;
                }
            }
        }
        WM_SETFOCUS => {
            if data(hwnd).is_some_and(focus_plugin) {
                return 0;
            }
        }
        WM_DPICHANGED => {
            if let Some(d) = data(hwnd) {
                let dpi = (wparam & 0xFFFF) as u32;
                d.dpi.set(if dpi == 0 { 96 } else { dpi });
                d.scale_changed.set(true);
                let old = d.font.replace(font_for(d.dpi.get()));
                if !old.is_null() {
                    // SAFETY: the font this frame created and no DC still has selected (painting
                    // selects it only within one WM_PAINT).
                    unsafe { DeleteObject(old as HGDIOBJ) };
                }
                // The plug-in keeps its pixel size; the strip follows the new DPI. The editor host
                // passes the new scale to a plug-in that scales on request (issue #101), which then
                // asks for its new size itself.
                let (w, h) = d.size.get();
                set_content(hwnd, d, w, h);
                return 0;
            }
        }
        WM_NCDESTROY => {
            // SAFETY: the user data is null or our `Data` box (see the module docs); it is
            // cleared before the box is freed, so nothing reads it afterwards.
            let p = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *mut Data;
            if !p.is_null() {
                // SAFETY: the pointer `Box::into_raw` gave in `EditorWindow::new`, freed once here.
                let d = unsafe { Box::from_raw(p) };
                let font = d.font.get();
                if !font.is_null() {
                    // SAFETY: the font this frame created; its windows are gone.
                    unsafe { DeleteObject(font as HGDIOBJ) };
                }
            }
        }
        _ => {}
    }
    // SAFETY: default handling of a message for the window it was sent to.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn content_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_ERASEBKGND {
        // The plug-in covers the area; leave it to it (no flicker).
        return 1;
    }
    // SAFETY: default handling of a message for the window it was sent to.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn lparam_point(lparam: LPARAM) -> (i32, i32) {
    (i32::from((lparam & 0xFFFF) as u16 as i16), i32::from(((lparam >> 16) & 0xFFFF) as u16 as i16))
}

fn strip_width(hwnd: HWND) -> i32 {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: a live window of this thread; `r` is writable.
    unsafe { GetClientRect(hwnd, &raw mut r) };
    r.right - r.left
}

/// A popup menu holding `items` (submenus included); null when one cannot be made. The caller
/// destroys it, which destroys the submenus appended to it.
fn build_menu(items: &[MenuItem]) -> windows_sys::Win32::UI::WindowsAndMessaging::HMENU {
    // SAFETY: no arguments; a new empty menu (null on failure).
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return menu;
    }
    for it in items {
        let (flags, id, text) = match it {
            MenuItem::Heading(t) => (MF_STRING | MF_GRAYED, 0, wide(&t.replace('&', "&&"))),
            MenuItem::Item { id, label, checked, enabled } => (
                MF_STRING | if *checked { MF_CHECKED } else { 0 } | if *enabled { 0 } else { MF_GRAYED },
                *id as usize,
                wide(&label.replace('&', "&&")),
            ),
            MenuItem::Separator => (MF_SEPARATOR, 0, wide("")),
            MenuItem::Submenu { label, items } => {
                let sub = build_menu(items);
                if sub.is_null() {
                    continue;
                }
                // Win32 `AppendMenuW`: with `MF_POPUP` the id "specifies the handle to the drop-down
                // menu or submenu"; the submenu then belongs to `menu` and is destroyed with it.
                (MF_POPUP | MF_STRING, sub as usize, wide(&label.replace('&', "&&")))
            }
        };
        // SAFETY: a live menu we own; `text` is NUL-terminated and outlives the call; with
        // MF_POPUP `id` is the live submenu just built.
        let appended = unsafe { AppendMenuW(menu, flags, id, text.as_ptr()) } != 0;
        if !appended && flags & MF_POPUP != 0 {
            // Not attached, so not owned by `menu`: destroyed here (#153 review).
            // SAFETY: the submenu built above, attached to nothing and shown nowhere.
            unsafe { DestroyMenu(id as windows_sys::Win32::UI::WindowsAndMessaging::HMENU) };
        }
    }
    menu
}

/// Shows a popup list under `at` and returns the click chosen (the call runs a modal loop).
fn popup(hwnd: HWND, items: &[MenuItem], at: super::Rect) -> Option<HeaderClick> {
    let menu = build_menu(items);
    if menu.is_null() {
        return None;
    }
    let mut p = POINT { x: at.left, y: at.bottom };
    // SAFETY: a live window of this thread; `p` is writable.
    unsafe { ClientToScreen(hwnd, &raw mut p) };
    // SAFETY: a live menu and window of this thread; with TPM_RETURNCMD the result is the chosen
    // id (0: none), and the call returns when the menu closes.
    let id = unsafe { TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_LEFTALIGN | TPM_TOPALIGN, p.x, p.y, 0, hwnd, std::ptr::null()) };
    // SAFETY: the menu created above, no longer shown.
    unsafe { DestroyMenu(menu) };
    u32::try_from(id).ok().and_then(click_for)
}

unsafe extern "system" fn header_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: a child window's parent (null for none); `data` checks it is our frame.
    let parent = unsafe { GetParent(hwnd) };
    let Some(d) = data(parent) else {
        // SAFETY: default handling of a message for the window it was sent to.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };
    let invalidate = || {
        // SAFETY: a live window of this thread; the whole client area.
        unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
    };
    match msg {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            paint(hwnd, d);
            return 0;
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_point(lparam);
            let over = super::hit(strip_width(hwnd), d.dpi.get(), x, y);
            if over != d.hover.get() {
                d.hover.set(over);
                invalidate();
            }
            if !d.tracking.get() {
                let mut t =
                    TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                // SAFETY: a valid TRACKMOUSEEVENT for a live window of this thread.
                if unsafe { TrackMouseEvent(&raw mut t) } != 0 {
                    d.tracking.set(true);
                }
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            d.tracking.set(false);
            if d.hover.take().is_some() {
                invalidate();
            }
            return 0;
        }
        WM_LBUTTONDOWN => {
            let view = d.view();
            let (x, y) = lparam_point(lparam);
            let width = strip_width(hwnd);
            let Some(control) = super::hit(width, d.dpi.get(), x, y) else { return 0 };
            if view.disabled.is_some() {
                return 0;
            }
            let rect = layout(width, d.dpi.get()).into_iter().find(|(c, _)| *c == control).map(|(_, r)| r).unwrap_or_default();
            let list = match control {
                Control::Preset => Some(preset_items(&view)),
                Control::Menu => Some(menu_items(&view)),
                _ => None,
            };
            if let Some(items) = list {
                d.pressed.set(Some(control));
                invalidate();
                let chosen = popup(hwnd, &items, rect);
                d.pressed.set(None);
                invalidate();
                if let (Some(click), Some(cell)) = (chosen, &d.cell) {
                    cell.click(click);
                }
                return 0;
            }
            d.pressed.set(Some(control));
            // SAFETY: a live window of this thread takes the mouse until the button is released.
            unsafe { SetCapture(hwnd) };
            invalidate();
            return 0;
        }
        WM_LBUTTONUP => {
            let pressed = d.pressed.take();
            // SAFETY: releases this thread's capture (harmless when it holds none).
            unsafe { ReleaseCapture() };
            let (x, y) = lparam_point(lparam);
            let over = super::hit(strip_width(hwnd), d.dpi.get(), x, y);
            if let (Some(p), Some(cell)) = (pressed, &d.cell)
                && over == Some(p)
                && let Some(click) = button_click(p)
            {
                cell.click(click);
            }
            invalidate();
            return 0;
        }
        WM_CAPTURECHANGED => {
            if d.pressed.take().is_some() {
                invalidate();
            }
            return 0;
        }
        _ => {}
    }
    // SAFETY: default handling of a message for the window it was sent to.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// One rounded control: fill, border and centered (or left-aligned) text.
fn draw_control(dc: HDC, r: super::Rect, fill: COLORREF, text: &str, color: COLORREF, left: bool, radius: i32) {
    // SAFETY: `dc` is a DC of the current WM_PAINT (the memory DC, or the paint DC itself when no
    // memory DC could be made); every object created here is selected out and deleted before
    // returning, and a null brush or pen only makes those calls fail.
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, 1, BORDER);
        let old_brush = SelectObject(dc, brush as HGDIOBJ);
        let old_pen = SelectObject(dc, pen as HGDIOBJ);
        RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        DeleteObject(brush as HGDIOBJ);
        DeleteObject(pen as HGDIOBJ);
        SetTextColor(dc, color);
        let inset = if left { (r.bottom - r.top) / 3 } else { 2 };
        let mut tr = RECT { left: r.left + inset, top: r.top, right: r.right - inset, bottom: r.bottom };
        let w: Vec<u16> = text.encode_utf16().collect();
        let align = if left { DT_LEFT } else { DT_CENTER };
        DrawTextW(
            dc,
            w.as_ptr(),
            i32::try_from(w.len()).unwrap_or(0),
            &raw mut tr,
            align | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}

fn paint(hwnd: HWND, d: &Data) {
    let view = d.view();
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: a live window of this thread in WM_PAINT; `ps` is writable and ended below.
    let dc = unsafe { BeginPaint(hwnd, &raw mut ps) };
    if dc.is_null() {
        return;
    }
    let width = strip_width(hwnd);
    let height = d.header_h().max(1);
    // SAFETY: a memory DC and bitmap compatible with the paint DC, selected, drawn into, copied out
    // and released (bitmap deselected and deleted, DC deleted) before EndPaint.
    unsafe {
        let mem = CreateCompatibleDC(dc);
        let bmp = CreateCompatibleBitmap(dc, width.max(1), height);
        let target = if mem.is_null() || bmp.is_null() { dc } else { mem };
        let old_bmp = if target == mem { SelectObject(mem, bmp as HGDIOBJ) } else { std::ptr::null_mut() };
        let font = d.font.get();
        let old_font = if font.is_null() { std::ptr::null_mut() } else { SelectObject(target, font as HGDIOBJ) };
        let bg = CreateSolidBrush(BG);
        let all = RECT { left: 0, top: 0, right: width, bottom: height };
        FillRect(target, &raw const all, bg);
        DeleteObject(bg as HGDIOBJ);
        SetBkMode(target, TRANSPARENT as i32);
        let disabled = view.disabled.is_some();
        let radius = super::scale(6, d.dpi.get());
        for (control, r) in layout(width, d.dpi.get()) {
            let active = !disabled && (d.hover.get() == Some(control) || d.pressed.get() == Some(control));
            let mut fill = if active { HOVER } else { CONTROL };
            let mut color = if disabled { DIM } else { TEXT };
            let label = match control {
                Control::Preset => match &view.disabled {
                    Some(why) => why.clone(),
                    None if view.preset.is_empty() => "No preset  \u{25BE}".to_owned(),
                    None => format!("{}  \u{25BE}", view.preset),
                },
                Control::Previous => "\u{25C0}".into(),
                Control::Next => "\u{25B6}".into(),
                Control::Save => "Save".into(),
                Control::SaveAs => "Save As\u{2026}".into(),
                Control::Load => "Load\u{2026}".into(),
                Control::Bypass => {
                    if view.bypassed {
                        fill = BYPASSED;
                        color = BG;
                    } else if !view.can_bypass {
                        color = DIM;
                    }
                    "Bypass".into()
                }
                Control::Menu => "\u{2261}".into(),
            };
            draw_control(target, r, fill, &label, color, control == Control::Preset, radius);
        }
        if !old_font.is_null() {
            SelectObject(target, old_font);
        }
        if target == mem {
            BitBlt(dc, 0, 0, width, height, mem, 0, 0, SRCCOPY);
            SelectObject(mem, old_bmp);
        }
        if !bmp.is_null() {
            DeleteObject(bmp as HGDIOBJ);
        }
        if !mem.is_null() {
            DeleteDC(mem);
        }
        EndPaint(hwnd, &raw const ps);
    }
}

/// A plug-in editor window (see the parent module). Owns the frame; destroyed by
/// [`EditorWindow::close`] on its thread.
pub struct EditorWindow {
    hwnd: HWND,
}

// SAFETY: the handle is only used on the thread that created the window (every method checks
// with `owns_window`); the struct merely carries it between threads' locks.
unsafe impl Send for EditorWindow {}

impl EditorWindow {
    /// Makes a hidden frame for plug-in content of `w`×`h` pixels titled `title`, with the strip
    /// when `header` is given. Call [`EditorWindow::raise`] to show it once the plug-in attached.
    ///
    /// # Errors
    /// When the window classes cannot be registered or the windows cannot be created.
    pub fn new(title: &str, w: f64, h: f64, header: Option<Arc<HeaderCell>>) -> Result<EditorWindow, String> {
        EditorWindow::make(title, w, h, header, false)
    }

    /// [`EditorWindow::new`] for a plug-in Windows stretches (issue #153, [`stretch`]): the
    /// content container is DPI-unaware, `w`×`h` are the plug-in's 96-DPI pixels and the content
    /// area is that times the window's DPI over 96. The plug-in must make its window inside
    /// [`EditorWindow::plugin_scope`].
    ///
    /// # Errors
    /// As [`EditorWindow::new`], and when this Windows cannot host a DPI-unaware child (before
    /// Windows 10 version 1803).
    pub fn new_stretched(title: &str, w: f64, h: f64, header: Option<Arc<HeaderCell>>) -> Result<EditorWindow, String> {
        if !stretch::available() {
            return Err("this Windows cannot stretch an editor (it needs Windows 10 version 1803 or later)".into());
        }
        EditorWindow::make(title, w, h, header, true)
    }

    fn make(title: &str, w: f64, h: f64, header: Option<Arc<HeaderCell>>, stretched: bool) -> Result<EditorWindow, String> {
        let classes = classes().ok_or_else(|| "cannot register the editor window classes".to_string())?;
        let title = wide(title);
        // SAFETY: null asks for this process's module handle.
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        // No owner window (ADR 0018 section 7): an owner would be another editor or a plug-in's own
        // window, and destroying it would destroy this frame behind its plug-in's back. Editors that
        // follow the main window (issue #173) take the tool-window style instead: no taskbar
        // button, not in Alt-Tab.
        let ex = if super::follows() { group::TOOL } else { 0 };
        // A stretched editor's frame hosts a child of another DPI awareness (issue #153).
        let mixed = if stretched { Some(stretch::Mixed::enter().ok_or_else(|| "cannot host a DPI-unaware editor".to_string())?) } else { None };
        // Where Windows puts a new window, or where the window a reopen replaces was (issue #153).
        let (left, top) = group::next_place().unwrap_or((CW_USEDEFAULT, CW_USEDEFAULT));
        // SAFETY: a registered class and NUL-terminated strings that outlive the call; `ex` is an
        // extended-style value only (0 or `WS_EX_TOOLWINDOW`); no owner and no parent (a top-level
        // window). Created hidden at a placeholder size, at plain coordinates.
        let hwnd = unsafe {
            CreateWindowExW(
                ex,
                usize::from(classes.frame) as *const u16,
                title.as_ptr(),
                FRAME_STYLE,
                left,
                top,
                100,
                100,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            )
        };
        drop(mixed);
        if hwnd.is_null() {
            return Err("cannot create the editor window".into());
        }
        let dpi = dpi_of(hwnd);
        let d = Box::new(Data {
            header: Cell::new(std::ptr::null_mut()),
            content: Cell::new(std::ptr::null_mut()),
            cell: header,
            dpi: Cell::new(dpi),
            scale_changed: Cell::new(false),
            font: Cell::new(font_for(dpi)),
            size: Cell::new((1, 1)),
            resized: Cell::new(None),
            follow: Cell::new((None, 0)),
            shown: Cell::new(u64::MAX),
            hover: Cell::new(None),
            pressed: Cell::new(None),
            tracking: Cell::new(false),
            focus: Cell::new(std::ptr::null_mut()),
            focusing: Cell::new(false),
            parked: Cell::new(false),
            stretch: stretched,
        });
        let has_header = d.cell.is_some();
        // SAFETY: our frame, on this thread; the box is freed by its WM_NCDESTROY (module docs).
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(d) as isize) };
        let child = |class: u16, style: u32| {
            // SAFETY: a registered class; the parent is the live frame just made on this thread.
            unsafe {
                CreateWindowExW(
                    0,
                    usize::from(class) as *const u16,
                    std::ptr::null(),
                    WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | style,
                    0,
                    0,
                    1,
                    1,
                    hwnd,
                    std::ptr::null_mut(),
                    instance,
                    std::ptr::null(),
                )
            }
        };
        // The stretched container is made in the DPI-unaware context (issue #153, `stretch`).
        let content = {
            let _unaware = stretch::ThreadDpi::unaware(stretched);
            child(classes.content, WS_CLIPCHILDREN)
        };
        let strip = if has_header { child(classes.header, 0) } else { std::ptr::null_mut() };
        if content.is_null() || (has_header && strip.is_null()) {
            // SAFETY: the live frame just made (its children go with it); destroying it frees its
            // data, and no reference to that data is held here.
            unsafe { DestroyWindow(hwnd) };
            return Err("cannot create the editor window's parts".into());
        }
        let Some(d) = data(hwnd) else {
            // SAFETY: as above.
            unsafe { DestroyWindow(hwnd) };
            return Err("cannot create the editor window".into());
        };
        d.content.set(content);
        d.header.set(strip);
        set_content(hwnd, d, w as i32, h as i32);
        group::created(hwnd);
        let win = EditorWindow { hwnd };
        win.sync();
        Ok(win)
    }

    fn live(&self) -> Option<&Data> {
        data(self.hwnd)
    }

    /// The frame's handle (for the plug-in's resize requests, [`resize_content`]).
    #[must_use]
    pub fn raw(&self) -> *mut c_void {
        self.hwnd
    }

    /// The window the plug-in makes its child window in (the content container); null once the
    /// window is gone or on another thread.
    #[must_use]
    pub fn parent(&self) -> *mut c_void {
        self.live().map_or(std::ptr::null_mut(), |d| d.content.get())
    }

    /// Shows the window and brings it to the front. While the editors are parked with a minimized
    /// main window (issue #173) it is parked instead and comes back with the others.
    pub fn raise(&self) {
        let Some(d) = self.live() else { return };
        if super::follows() && super::parked() {
            d.parked.set(true);
            return;
        }
        d.parked.set(false);
        // SAFETY: a live window of this thread.
        unsafe {
            ShowWindow(self.hwnd, SW_SHOW);
            SetForegroundWindow(self.hwnd);
        }
    }

    /// The window's state ([`window_state`]); [`WindowState::Hidden`] once it is gone or on
    /// another thread.
    #[must_use]
    pub fn state(&self) -> super::WindowState {
        window_state(self.hwnd as usize).unwrap_or(super::WindowState::Hidden)
    }

    /// The window's content scale: its DPI over 96 (1.0 once the window is gone or on another
    /// thread). What a plug-in that scales on request is told (issue #101).
    #[must_use]
    pub fn scale(&self) -> f64 {
        self.live().map_or(1.0, |d| f64::from(d.dpi.get()) / 96.0)
    }

    /// The factor Windows stretches the plug-in by (the window's DPI over 96) when its content
    /// container is DPI-unaware ([`EditorWindow::new_stretched`]); `None` otherwise, once the window
    /// is gone, or on another thread.
    #[must_use]
    pub fn stretch(&self) -> Option<f64> {
        self.live().filter(|d| d.stretch).map(|d| f64::from(d.dpi.get()) / 96.0)
    }

    /// The scope the plug-in makes its window in (VST3 `attached`, CLAP `set_parent` and `show`):
    /// the DPI-unaware thread context for a stretched window, so its windows are DPI-unaware and
    /// the DPI it reads is 96 (issue #153); inert otherwise.
    #[must_use]
    pub fn plugin_scope(&self) -> stretch::ThreadDpi {
        stretch::ThreadDpi::unaware(self.live().is_some_and(|d| d.stretch))
    }

    /// The new [`EditorWindow::scale`] when the window's DPI changed since the last call (it moved
    /// to a monitor with other scaling, or the scaling changed); `None` otherwise.
    #[must_use]
    pub fn take_scale_change(&self) -> Option<f64> {
        let d = self.live()?;
        d.scale_changed.replace(false).then(|| f64::from(d.dpi.get()) / 96.0)
    }

    /// Tests: as if the host's last resize were long past, so the size follow need not wait
    /// [`Follow::GRACE`] on the real clock.
    #[cfg(test)]
    pub(crate) fn forget_resize(&self) {
        if let Some(d) = self.live() {
            d.resized.set(None);
        }
    }

    /// The plug-in content's size in pixels (the strip excluded); `(0, 0)` once the window is gone
    /// or on another thread.
    #[must_use]
    pub fn content_size(&self) -> (i32, i32) {
        self.live().map_or((0, 0), |d| d.size.get())
    }

    /// Whether the window is open for the user: shown, or parked with the main window (issue
    /// #173). False once the user closed it (closing only hides it; the editor then tears it down).
    #[must_use]
    pub fn is_visible(&self) -> bool {
        // SAFETY: a live window of this thread.
        self.live().is_some_and(|d| d.parked.get() || unsafe { IsWindowVisible(self.hwnd) } != 0)
    }

    /// Housekeeping on the window's thread, from the editor's `idle`: shows header changes (title
    /// and strip) and follows the plug-in child's size ([`Follow`]).
    pub fn sync(&self) {
        let Some(d) = self.live() else { return };
        if let Some(cell) = &d.cell {
            let generation = cell.generation();
            if generation != d.shown.get() {
                d.shown.set(generation);
                let view = cell.view();
                if !view.title.is_empty() {
                    let t = wide(&view.title);
                    // SAFETY: a live window of this thread; `t` is NUL-terminated.
                    unsafe { SetWindowTextW(self.hwnd, t.as_ptr()) };
                }
                // SAFETY: a live child of this thread's frame.
                unsafe { InvalidateRect(d.header.get(), std::ptr::null(), 0) };
            }
        }
        let child = plugin_child(d);
        let size = (!child.is_null()).then(|| {
            let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            // A stretched plug-in's child is measured in its own (96-DPI) pixels, as Windows maps
            // them for a DPI-unaware caller (issue #153).
            let _unaware = stretch::ThreadDpi::unaware(d.stretch);
            // SAFETY: a window handle from GetWindow (any value is accepted); `r` is writable.
            unsafe { GetWindowRect(child, &raw mut r) };
            (r.right - r.left, r.bottom - r.top)
        });
        let (seen, count) = d.follow.get();
        let mut f = Follow { seen, count };
        let to = f.observe(size, d.size.get(), super::since(d.resized.get()));
        d.follow.set((f.seen, f.count));
        if let Some((w, h)) = to {
            log::info!("editor window: the plug-in's view is {w}×{h}, not {:?}; the window follows it", d.size.get());
            set_content(self.hwnd, d, w, h);
        }
    }

    /// Destroys the window (after the plug-in's view was detached from it).
    pub fn close(self) {
        if self.live().is_some() {
            // SAFETY: our own live window on this thread; its data is freed by WM_NCDESTROY.
            unsafe { DestroyWindow(self.hwnd) };
        }
    }
}

/// Resizes the plug-in content of the editor window `window` ([`EditorWindow::raw`]) to `w`×`h`,
/// the frame growing or shrinking by exactly that (the strip keeps its height). Does nothing for a
/// window that is not a live editor window of the calling thread. Returns whether it resized (a
/// plug-in's `resizeView` is honored only then, issue #105).
pub fn resize_content(window: *mut c_void, w: f64, h: f64) -> bool {
    let Some(d) = data(window) else { return false };
    set_content(window, d, w as i32, h as i32);
    true
}

mod group;
pub use group::{apply, group, minimize_window, place_next, place_of, raise_window, take_created, window_state};
#[cfg(test)]
#[path = "win/scale_tests.rs"]
mod scale_tests;
pub mod stretch;

/// The calling thread's id as Windows knows it, for [`hide_thread_windows`] from another thread.
#[must_use]
pub fn current_thread_id() -> u32 {
    // SAFETY: no arguments; the calling thread's id.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// Asks every visible top-level window of `thread` to hide, without waiting for that thread:
/// "Hide <plug-in>'s windows" (issue #205, ADR 0018 F.6) for a plug-in host thread stuck inside a
/// plug-in, whose editor window the user cannot close otherwise. Returns how many windows were asked.
///
/// What Windows allows from a thread that does not own the window (Win32 documentation):
///
/// - `EnumThreadWindows`: "Enumerates all nonchild windows associated with a thread by passing the
///   handle to each window, in turn, to an application-defined callback function." It reads the
///   window list; no message reaches the owning thread.
/// - `ShowWindowAsync`: "Sets the show state of a window without waiting for the operation to
///   complete." Remarks: "This function posts a show-window event to the message queue of the
///   given window. An application can use this function to avoid becoming nonresponsive while
///   waiting for a nonresponsive application to finish processing a show-window event."
/// - `DestroyWindow`: "A thread cannot use `DestroyWindow` to destroy a window created by a different
///   thread." Not used; neither is `ShowWindow`, which waits for the owning thread to handle the
///   show messages it sends.
///
/// So the hide is queued: it takes effect when the owning thread next retrieves messages (a
/// plug-in's own modal loop that still pumps, or the thread returning from the plug-in). While the
/// thread stays hung, Windows keeps showing its "not responding" ghost in the window's place, which
/// no call from another thread removes.
pub fn hide_thread_windows(thread: u32) -> usize {
    unsafe extern "system" fn visible(hwnd: HWND, found: LPARAM) -> windows_sys::core::BOOL {
        // SAFETY: `found` is the `Vec` passed to `EnumThreadWindows` below, alive and not otherwise
        // borrowed for the whole enumeration, which calls this on the calling thread.
        let found = unsafe { &mut *(found as *mut Vec<HWND>) };
        // SAFETY: accepts any handle; it reads the window's style and sends no message.
        if unsafe { IsWindowVisible(hwnd) } != 0 {
            found.push(hwnd);
        }
        1
    }
    let mut found: Vec<HWND> = Vec::new();
    // SAFETY: a callback of the documented signature and an `LPARAM` pointing to `found`, which
    // outlives the call; the enumeration sends nothing to `thread` (see above).
    unsafe { EnumThreadWindows(thread, Some(visible), (&raw mut found) as LPARAM) };
    for &hwnd in &found {
        // SAFETY: accepts any handle (a window destroyed meanwhile fails harmlessly); it posts the
        // request to the owning thread's queue and returns at once (see above).
        unsafe { ShowWindowAsync(hwnd, SW_HIDE) };
    }
    found.len()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::time::Duration;

    /// Issue #205: the windows of a thread that retrieves no messages (a host thread stuck in a
    /// plug-in) are asked to hide without the asking thread waiting; the hide happens when the
    /// owner retrieves messages again. The owner blocks on a channel the test releases.
    #[test]
    fn another_threads_windows_are_hidden_without_waiting_for_it() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW};
        // `raise` reads the follow state the grouping tests change.
        let _globals = crate::editor_window::TEST_GLOBALS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (made, made_rx) = std::sync::mpsc::channel::<(u32, usize)>();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (seen, seen_rx) = std::sync::mpsc::channel::<bool>();
        let owner = std::thread::spawn(move || {
            let win = EditorWindow::new("hung", 200.0, 100.0, None).unwrap();
            win.raise();
            made.send((current_thread_id(), win.raw() as usize)).unwrap();
            let _ = held.recv(); // hung: no message is retrieved until the test releases it
            // SAFETY: `MSG` is plain data, valid as zero bits.
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            // SAFETY: `msg` is writable; retrieving this thread's messages processes the queued
            // show-window event.
            while unsafe { PeekMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {}
            seen.send(win.is_visible()).unwrap();
            win.close();
        });
        // A stall bound: the owner creates its window at once.
        let (thread, hwnd) = made_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let hwnd = hwnd as HWND;
        // SAFETY: accepts any handle.
        assert_ne!(unsafe { IsWindowVisible(hwnd) }, 0, "shown");
        // Returning at all shows it did not wait: the owner retrieves nothing until released.
        assert_eq!(hide_thread_windows(thread), 1, "the one visible window was asked to hide");
        // SAFETY: accepts any handle.
        assert_ne!(unsafe { IsWindowVisible(hwnd) }, 0, "nothing happens until the owner retrieves messages");
        release.send(()).unwrap();
        assert!(!seen_rx.recv_timeout(Duration::from_secs(10)).unwrap(), "hidden once the owner retrieves messages");
        owner.join().unwrap();
    }

    fn client(hwnd: HWND) -> (i32, i32) {
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: a live window of this thread; `r` is writable.
        unsafe { GetClientRect(hwnd, &raw mut r) };
        (r.right - r.left, r.bottom - r.top)
    }

    #[test]
    fn the_frame_is_the_content_plus_the_strip_on_open_and_on_resize() {
        let cell = HeaderCell::new();
        let win = EditorWindow::new("Drums · Insert A · Fixture", 640.0, 400.0, Some(Arc::clone(&cell))).unwrap();
        let hh = super::super::header_height(dpi_of(win.raw()));
        assert_eq!(client(win.raw()), (640, 400 + hh));
        assert_eq!(client(win.parent()), (640, 400), "the plug-in's area is exactly what it reported");
        assert!(resize_content(win.raw(), 333.0, 222.0), "resized");
        assert_eq!(client(win.raw()), (333, 222 + hh));
        assert_eq!(client(win.parent()), (333, 222));
        // A narrow plug-in gets a narrow window: no system minimum width.
        resize_content(win.raw(), 90.0, 60.0);
        assert_eq!(client(win.raw()), (90, 60 + hh));
        // Without a strip, the window is the content alone.
        let bare = EditorWindow::new("bare", 300.0, 200.0, None).unwrap();
        assert_eq!(client(bare.raw()), (300, 200));
        bare.close();
        win.close();
    }

    #[test]
    fn the_window_follows_a_plugin_child_of_another_size() {
        let win = EditorWindow::new("follow", 800.0, 500.0, Some(HeaderCell::new())).unwrap();
        let classes = classes().unwrap();
        // The "plug-in" makes its child smaller than it reported (the Battery 4 strip).
        // SAFETY: a registered class; the parent is our live content container on this thread.
        let child = unsafe {
            CreateWindowExW(
                0,
                usize::from(classes.content) as *const u16,
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                700,
                480,
                win.parent(),
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            )
        };
        assert!(!child.is_null());
        std::thread::sleep(Follow::GRACE + Duration::from_millis(20));
        for _ in 0..Follow::STABLE {
            win.sync();
        }
        assert_eq!(client(win.parent()), (700, 480), "the content area follows the child");
        let hh = super::super::header_height(dpi_of(win.raw()));
        assert_eq!(client(win.raw()), (700, 480 + hh));
        win.close();
    }

    /// ADR 0018 section 7: an editor window has no owner, so closing one editor (or a plug-in's
    /// own window) never destroys another editor's frame, even when that one was active.
    #[test]
    fn editor_windows_have_no_owner_and_outlive_each_other() {
        use windows_sys::Win32::UI::WindowsAndMessaging::GW_OWNER;
        let a = EditorWindow::new("A", 200.0, 100.0, Some(HeaderCell::new())).unwrap();

        let b = EditorWindow::new("B", 200.0, 100.0, Some(HeaderCell::new())).unwrap();
        for w in [&a, &b] {
            // SAFETY: a live window of this thread; a query.
            assert!(unsafe { GetWindow(w.raw(), GW_OWNER) }.is_null(), "no owner");
        }
        let b_raw = b.raw();
        a.close();
        // SAFETY: `IsWindow` accepts any value.
        assert_ne!(unsafe { IsWindow(b_raw) }, 0, "closing A left B alone");
        assert!(data(b_raw).is_some());
        b.close();
    }

    /// The focus redirection does not ping-pong: a "plug-in" child that hands focus back to the
    /// frame on `WM_SETFOCUS` gets one redirection, and the frame then keeps the focus. Without
    /// the guard, Windows itself stops the bounce after a bounded number of nested calls and the
    /// focus ends on the child, so the frame holding the focus is what shows the guard worked.
    #[test]
    fn a_plugin_that_bounces_focus_back_does_not_recurse() {
        use windows_sys::Win32::UI::WindowsAndMessaging::WM_SETFOCUS as SETFOCUS;
        unsafe extern "system" fn bouncer(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            if msg == SETFOCUS {
                // SAFETY: the frame is this window's grandparent, a live window of this thread.
                unsafe { SetFocus(GetParent(GetParent(hwnd))) };
                return 0;
            }
            // SAFETY: default handling of a message for the window it was sent to.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        let win = EditorWindow::new("bounce", 200.0, 100.0, None).unwrap();
        let class = register("TransitEditorBounceTest", bouncer).unwrap();
        // SAFETY: a registered class; the parent is our live content container on this thread.
        let child = unsafe {
            CreateWindowExW(
                0,
                usize::from(class) as *const u16,
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                200,
                100,
                win.parent(),
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            )
        };
        assert!(!child.is_null());
        // SAFETY: a live window of this thread. The child bounces the focus back once; the guard
        // makes the frame keep it (without it, Windows caps the nested bounce and the child ends
        // with the focus).
        unsafe { SetFocus(win.raw()) };
        // SAFETY: no arguments; the focus window of this thread.
        assert_eq!(unsafe { GetFocus() }, win.raw(), "the frame keeps the focus after one redirection");
        let d = data(win.raw()).unwrap();
        assert!(!d.focusing.get(), "the guard is released");
        win.close();
    }

    /// Issue #101: the scale is the window's DPI over 96, and a DPI change is reported once with
    /// its new scale while the plug-in content keeps its pixel size (no transform of ours).
    #[test]
    fn a_dpi_change_reports_the_new_scale_once_and_keeps_the_content_size() {
        use windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW;
        let win = EditorWindow::new("dpi", 320.0, 240.0, Some(HeaderCell::new())).unwrap();
        assert!((win.scale() - f64::from(dpi_of(win.raw())) / 96.0).abs() < 1e-9);
        assert_eq!(win.take_scale_change(), None, "no change yet");
        let mut suggested = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: a live window of this thread; WM_DPICHANGED's wparam carries the DPI twice and
        // its lparam points to a suggested RECT, which outlives the call.
        unsafe {
            SendMessageW(win.raw(), WM_DPICHANGED, (0x90 << 16) | 0x90 /* 144 DPI */, (&raw mut suggested) as LPARAM)
        };
        assert!((win.scale() - 1.5).abs() < 1e-9);
        assert_eq!(win.take_scale_change(), Some(1.5));
        assert_eq!(win.take_scale_change(), None, "reported once");
        // (The frame's measured client area is not checked: the message changes the DPI the frame
        // computes with, not the monitor's, so its non-client metrics no longer match.)
        assert_eq!(win.content_size(), (320, 240), "the plug-in keeps its pixel size until it resizes");
        win.close();
    }

    #[test]
    fn a_title_change_reaches_the_frame_and_other_threads_cannot_drive_it() {
        let cell = HeaderCell::new();
        let win = EditorWindow::new("old", 200.0, 100.0, Some(Arc::clone(&cell))).unwrap();
        cell.set(&HeaderView { title: "Drums · Insert A · Battery 4".into(), ..HeaderView::default() });
        win.sync();
        let mut buf = [0u16; 128];
        // SAFETY: a live window of this thread; the buffer and its length match.
        let n = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW(win.raw(), buf.as_mut_ptr(), 128) };
        assert_eq!(String::from_utf16_lossy(&buf[..usize::try_from(n).unwrap()]), "Drums · Insert A · Battery 4");
        let raw = win.raw() as usize;
        let other = std::thread::spawn(move || !resize_content(raw as *mut c_void, 50.0, 50.0) && data(raw as HWND).is_none()).join().unwrap();
        assert!(other, "another thread gets nothing");
        assert_eq!(client(win.parent()), (200, 100), "and changes nothing");
        win.close();
    }
}
