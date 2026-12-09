//! Issue #173: the grouping requests on real windows of the test's thread (no plug-in).
#![allow(clippy::unwrap_used)]

use super::*;
use crate::editor_window::{EditorWindow, HeaderCell, TEST_GLOBALS};
use std::sync::{MutexGuard, PoisonError};
use windows_sys::Win32::Foundation::{LRESULT, RECT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GW_OWNER, GetClientRect, GetWindow, GetWindowRect, SendMessageW, WM_CLOSE};

/// Holds the process-wide follow state for one test and puts it back (off, not parked) after.
struct Globals {
    _lock: MutexGuard<'static, ()>,
}

impl Globals {
    fn follow(on: bool) -> Globals {
        let g = Globals { _lock: TEST_GLOBALS.lock().unwrap_or_else(PoisonError::into_inner) };
        note_group(Group::Unpark);
        note_group(Group::Follow(on));
        g
    }
}

impl Drop for Globals {
    fn drop(&mut self) {
        note_group(Group::Follow(false));
    }
}

fn rect(hwnd: *mut std::ffi::c_void) -> (i32, i32, i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: a live window of this thread; `r` is writable.
    unsafe { GetWindowRect(hwnd, &raw mut r) };
    (r.left, r.top, r.right, r.bottom)
}

fn client(hwnd: *mut std::ffi::c_void) -> (i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: a live window of this thread; `r` is writable.
    unsafe { GetClientRect(hwnd, &raw mut r) };
    (r.right - r.left, r.bottom - r.top)
}

fn ex_style(hwnd: *mut std::ffi::c_void) -> u32 {
    // SAFETY: a style read of a live window of this thread.
    unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 }
}

/// The desktop's top-level windows, top of the z-order first, as one snapshot. `EnumWindows` lists
/// them all before it calls back, so other applications' windows that come, go or move meanwhile
/// cannot end the list early or loop it, as a walk with `GetWindow` can.
fn z_order() -> Vec<usize> {
    unsafe extern "system" fn push(hwnd: HWND, found: LPARAM) -> windows_sys::core::BOOL {
        // SAFETY: `found` is the `Vec` passed to `EnumWindows` below, alive and not otherwise
        // borrowed for the whole enumeration, which calls this on the calling thread.
        let found = unsafe { &mut *(found as *mut Vec<usize>) };
        found.push(hwnd as usize);
        1
    }
    let mut found: Vec<usize> = Vec::new();
    // SAFETY: a callback of the documented signature and an `LPARAM` pointing to `found`, which
    // outlives the call; the enumeration sends no message.
    unsafe { EnumWindows(Some(push), (&raw mut found) as LPARAM) };
    found
}

/// Whether `upper` is above `lower` in the z-order (both live top-level windows).
fn above(upper: *mut std::ffi::c_void, lower: *mut std::ffi::c_void) -> bool {
    let z = z_order();
    let at = |w: *mut std::ffi::c_void| z.iter().position(|&x| x == w as usize);
    matches!((at(upper), at(lower)), (Some(u), Some(l)) if u < l)
}

thread_local! {
    /// The window procedure a [`ZOrderMoves`] subclass forwards to (0: none installed).
    static NEXT_PROC: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    /// For every z-order change of the watched frame, whether it was topmost after the change.
    static Z_MOVES: std::cell::RefCell<Vec<bool>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Records the z-order changes of an editor frame of this thread, and for each whether it left the
/// frame in the topmost band, by subclassing it for the test; takes the subclass out again on drop
/// (before the frame is closed). Windows replaces the special places a caller asks for
/// (`HWND_TOP`, `HWND_TOPMOST`, ...) with the window to go behind before it reports a move, so
/// where the frame ended up is what can be watched.
struct ZOrderMoves {
    hwnd: HWND,
}

impl ZOrderMoves {
    fn watch(hwnd: HWND) -> ZOrderMoves {
        use windows_sys::Win32::UI::WindowsAndMessaging::GWLP_WNDPROC;
        let watcher: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT = Self::watcher;
        // SAFETY: a live window of this thread; the new procedure has the window procedure's
        // signature and forwards every message to the one it replaces, saved before any message
        // can reach it (the swap sends none).
        let next = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, (watcher as usize).cast_signed()) };
        assert_ne!(next, 0);
        NEXT_PROC.with(|p| p.set(next));
        Z_MOVES.with(|z| z.borrow_mut().clear());
        ZOrderMoves { hwnd }
    }

    /// The z-order changes since the last call, oldest first: whether each left the frame topmost.
    fn take() -> Vec<bool> {
        Z_MOVES.with(|z| std::mem::take(&mut *z.borrow_mut()))
    }

    unsafe extern "system" fn watcher(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CallWindowProcW, WINDOWPOS, WM_WINDOWPOSCHANGED, WNDPROC, WS_EX_TOPMOST};
        if msg == WM_WINDOWPOSCHANGED {
            // SAFETY: for this message `lparam` points to a `WINDOWPOS`, valid for the call.
            let pos = unsafe { &*(lparam as *const WINDOWPOS) };
            if pos.flags & SWP_NOZORDER == 0 {
                Z_MOVES.with(|z| z.borrow_mut().push(ex_style(hwnd) & WS_EX_TOPMOST != 0));
            }
        }
        // SAFETY: the frame's own procedure as `SetWindowLongPtrW` returned it (non-zero, checked
        // when it was saved): a function pointer, or a handle `CallWindowProcW` accepts in its place.
        let next = unsafe { std::mem::transmute::<isize, WNDPROC>(NEXT_PROC.with(std::cell::Cell::get)) };
        // SAFETY: this message, unchanged, for the procedure that handled it before the subclass.
        unsafe { CallWindowProcW(next, hwnd, msg, wparam, lparam) }
    }
}

impl Drop for ZOrderMoves {
    fn drop(&mut self) {
        use windows_sys::Win32::UI::WindowsAndMessaging::GWLP_WNDPROC;
        // SAFETY: the live window of this thread `watch` subclassed, given its own procedure back.
        unsafe { SetWindowLongPtrW(self.hwnd, GWLP_WNDPROC, NEXT_PROC.with(std::cell::Cell::get)) };
    }
}

/// The test's stand-in for the UI thread (issue #265): a thread of its own with a main window and a
/// window of another application, both off-screen tool windows (no taskbar button, not in Alt-Tab)
/// that nothing outside the test can reach or move. It brings one of them to the top of the windows
/// that are not topmost, where activation puts a window, only when the test asks, and answers once
/// it has; between requests it waits on the channel and owns nothing the editor thread waits for.
struct UiThread {
    ask: std::sync::mpsc::Sender<Option<usize>>,
    done: std::sync::mpsc::Receiver<()>,
    main: usize,
    other: usize,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl UiThread {
    fn start() -> UiThread {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_EX_NOACTIVATE, WS_POPUP};
        let (ask, asked) = std::sync::mpsc::channel::<Option<usize>>();
        let (answer, done) = std::sync::mpsc::channel::<()>();
        let (made, made_rx) = std::sync::mpsc::channel::<(usize, usize)>();
        let thread = std::thread::spawn(move || {
            let class = super::super::wide("STATIC");
            let window = || {
                // SAFETY: a system class by its null-terminated name; a top-level popup of this
                // thread, off-screen, with no parent, menu, module or creation data.
                let w = unsafe {
                    CreateWindowExW(
                        TOOL | WS_EX_NOACTIVATE,
                        class.as_ptr(),
                        std::ptr::null(),
                        WS_POPUP,
                        -6000,
                        -6000,
                        120,
                        80,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null(),
                    )
                };
                assert!(!w.is_null());
                // SAFETY: a live window of this thread, shown without activation.
                unsafe { ShowWindow(w, SW_SHOWNA) };
                w
            };
            let (main, other) = (window(), window());
            made.send((main as usize, other as usize)).unwrap();
            while let Ok(Some(w)) = asked.recv() {
                let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                // SAFETY: one of this thread's two live windows: only its z-order changes, and it
                // ends where it started, not topmost.
                unsafe {
                    SetWindowPos(w as HWND, HWND_TOPMOST, 0, 0, 0, 0, flags);
                    SetWindowPos(w as HWND, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
                }
                answer.send(()).unwrap();
            }
            // SAFETY: this thread's two live windows, destroyed by the thread that made them.
            unsafe {
                DestroyWindow(main);
                DestroyWindow(other);
            }
        });
        let (main, other) = made_rx.recv().unwrap();
        UiThread { ask, done, main, other, thread: Some(thread) }
    }

    /// Brings `w` (one of the thread's windows) to the front, as activating it does.
    fn front(&self, w: usize) {
        self.ask.send(Some(w)).unwrap();
        self.done.recv().unwrap();
    }

    fn main(&self) -> *mut std::ffi::c_void {
        self.main as *mut std::ffi::c_void
    }

    fn other(&self) -> *mut std::ffi::c_void {
        self.other as *mut std::ffi::c_void
    }
}

impl Drop for UiThread {
    fn drop(&mut self) {
        let _ = self.ask.send(None);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn close_by_user(w: &EditorWindow) {
    // SAFETY: a live window of this thread; the frame's close only hides it.
    unsafe { SendMessageW(w.raw(), WM_CLOSE, 0, 0) };
}

fn shown(title: &str) -> EditorWindow {
    let w = EditorWindow::new(title, 240.0, 120.0, Some(HeaderCell::new())).unwrap();
    w.raise();
    w
}

#[test]
fn minimizing_parks_the_shown_editors_and_restoring_brings_them_back_in_place() {
    let _g = Globals::follow(true);
    let a = shown("A");
    let closed = shown("closed by the user");
    close_by_user(&closed);
    assert_eq!(closed.state(), WindowState::Hidden);
    let at = rect(a.raw());
    assert_eq!(group(Group::Park), 1, "only the shown editor is parked");
    assert_eq!(a.state(), WindowState::Parked);
    assert!(!visible(a.raw()), "hidden with the main window");
    assert!(a.is_visible(), "but still open for the user: its editor is not torn down");
    assert!(!closed.is_visible(), "the closed one stays closed");
    // An editor that opens while the main window is minimized waits with the others.
    let late = shown("opened while minimized");
    assert_eq!(late.state(), WindowState::Parked);
    assert_eq!(group(Group::Unpark), 2);
    assert_eq!((a.state(), late.state(), closed.state()), (WindowState::Shown, WindowState::Shown, WindowState::Hidden));
    assert_eq!(rect(a.raw()), at, "back in its place");
    for w in [a, closed, late] {
        w.close();
    }
}

#[test]
fn without_following_nothing_is_parked_or_restyled() {
    let _g = Globals::follow(false);
    let a = shown("A");
    assert_eq!(ex_style(a.raw()) & TOOL, 0, "its own taskbar button, as before #173");
    assert_eq!(group(Group::Park), 0);
    assert_eq!(a.state(), WindowState::Shown, "today's behavior: minimizing transit leaves it up");
    assert_eq!(group(Group::Front), 0);
    a.close();
}

#[test]
fn following_gives_the_tool_window_style_and_keeps_the_content_size() {
    let _g = Globals::follow(false);
    let a = shown("A");
    let content = client(a.parent());
    assert_eq!(group(Group::Follow(true)), 1);
    assert_ne!(ex_style(a.raw()) & TOOL, 0, "no taskbar button, not in Alt-Tab");
    assert_eq!(a.state(), WindowState::Shown, "still shown after the restyle");
    assert_eq!(client(a.parent()), content, "the plug-in keeps its pixel size");
    // SAFETY: a query on a live window of this thread.
    assert!(unsafe { GetWindow(a.raw(), GW_OWNER) }.is_null(), "still no owner (ADR 0018 section 7)");
    let b = EditorWindow::new("B", 100.0, 100.0, None).unwrap();
    assert_ne!(ex_style(b.raw()) & TOOL, 0, "a window made later takes the style");
    assert_eq!(group(Group::Park), 1, "B was never shown");
    assert_eq!(a.state(), WindowState::Parked);
    // Turning it off brings a parked editor back and gives back its own taskbar button.
    assert_eq!(group(Group::Follow(false)), 1, "the parked one came back");
    assert_eq!(a.state(), WindowState::Shown);
    assert_eq!(ex_style(a.raw()) & TOOL, 0);
    assert_eq!(client(a.parent()), content);
    a.close();
    b.close();
}

#[test]
fn raising_one_editor_brings_it_above_the_others_without_a_new_window() {
    let _g = Globals::follow(true);
    let a = shown("A");
    let b = shown("B");
    let _ = take_created();
    assert!(above(b.raw(), a.raw()), "B was shown last");
    assert!(raise_window(a.raw() as usize));
    assert!(above(a.raw(), b.raw()), "A is on top now");
    assert!(take_created().is_empty(), "raising made no new window");
    // Front keeps their order among themselves.
    assert_eq!(group(Group::Front), 2);
    assert!(above(a.raw(), b.raw()));
    // A parked or closed editor is not raised; another thread's window is not touched.
    assert_eq!(group(Group::Park), 2);
    assert!(!raise_window(a.raw() as usize));
    assert_eq!(group(Group::Unpark), 2);
    let raw = a.raw() as usize;
    let other = std::thread::spawn(move || (raise_window(raw), window_state(raw))).join().unwrap();
    assert_eq!(other, (false, None), "another thread gets nothing");
    close_by_user(&b);
    assert!(!raise_window(b.raw() as usize), "closed by the user: not brought back");
    a.close();
    b.close();
}

#[test]
fn the_windows_an_open_made_are_handed_out_once() {
    let _ = take_created();
    let a = EditorWindow::new("A", 100.0, 100.0, None).unwrap();
    assert_eq!(take_created(), vec![a.raw() as usize]);
    assert!(take_created().is_empty(), "once");
    let other = std::thread::spawn(take_created).join().unwrap();
    assert!(other.is_empty(), "per thread");
    a.close();
}

/// #173 review: a host thread that was stuck applies its queued requests late. They bring its
/// windows to the state the process is in now and never record anything, so the UI's later
/// restore stands and an editor opened meanwhile (on another thread) is shown.
#[test]
fn a_late_request_follows_what_the_ui_did_since_and_records_nothing() {
    let _g = Globals::follow(true);
    let a = shown("A");
    // The UI minimized and restored while this thread was held: both were recorded then.
    note_group(Group::Park);
    note_group(Group::Unpark);
    // The held thread catches up: its stale park hides nothing and leaves the state alone.
    assert_eq!(apply(Group::Park), 0);
    assert_eq!(a.state(), WindowState::Shown);
    assert!(!crate::editor_window::parked(), "the restore stands");
    let late = std::thread::spawn(|| {
        let w = shown("opened on another thread");
        let s = w.state();
        w.close();
        s
    })
    .join()
    .unwrap();
    assert_eq!(late, WindowState::Shown, "an editor opening now is shown, not parked");
    // A stale setting change restyles to the current setting, and does not change it.
    assert_eq!(apply(Group::Follow(false)), 1);
    assert!(crate::editor_window::follows());
    assert_ne!(ex_style(a.raw()) & TOOL, 0, "still the tool style: the setting is on");
    // The stale unpark after it changes nothing either.
    assert_eq!(apply(Group::Unpark), 0);
    a.close();
}

/// Issue #265: the editors' thread is never the foreground thread (the main window, on the UI
/// thread, was just activated), and a window such a thread brings to `HWND_TOP` can stay below the
/// foreground window. Front, the restore's front and a raise must still put the editor above the
/// main window, unactivated and not left topmost.
///
/// Every window whose order is asserted is the test's own, off-screen and out of the user's reach:
/// the editor on this thread and the main window on a thread of the test's ([`UiThread`]), which
/// brings it to the top of the windows that are not topmost before each request, where activation
/// puts the real one. Whatever the desktop does meanwhile (another application activated, a window
/// opened or closed) cannot change their order. Whether a plain `HWND_TOP` stops below the
/// foreground window depends on which window that is and on the process that owns it, which a test
/// cannot choose without taking the foreground from the user; so the editor's moves are also watched
/// ([`ZOrderMoves`]): into the topmost band and out of it, which ends above every window that is not
/// topmost, the foreground window included.
#[test]
fn front_and_raise_bring_an_editor_above_the_main_window_of_another_thread() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, HWND_BOTTOM, WS_EX_TOPMOST};
    let _g = Globals::follow(true);
    let ui = UiThread::start();
    let main = ui.main();
    let a = EditorWindow::new("A", 120.0, 80.0, None).unwrap();
    let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
    // SAFETY: a live window of this thread: moved off-screen and shown without activation.
    unsafe {
        SetWindowPos(a.raw(), std::ptr::null_mut(), -6000, -6000, 0, 0, flags);
        ShowWindow(a.raw(), SW_SHOWNA);
    }
    let moves = ZOrderMoves::watch(a.raw());
    let through_the_topmost_band = vec![true, false];
    let not_topmost = |w: *mut std::ffi::c_void| ex_style(w) & WS_EX_TOPMOST == 0;
    ui.front(ui.main);
    assert!(above(main, a.raw()), "the main window is in front of the editor");
    assert_eq!(group(Group::Front), 1);
    assert_eq!(ZOrderMoves::take(), through_the_topmost_band, "front: into the topmost band and out of it, not HWND_TOP");
    // Another application's window coming to the front afterwards (what the desktop-dependent form
    // of this test tripped over) leaves the editor and the main window as they are.
    ui.front(ui.other);
    assert!(!above(a.raw(), ui.other()), "the other application's window is in front now");
    assert!(above(a.raw(), main), "front: the editor comes above the main window");
    assert!(not_topmost(a.raw()) && not_topmost(main), "and is not left topmost");
    // SAFETY: no arguments.
    assert_ne!(unsafe { GetForegroundWindow() }, a.raw(), "unactivated");
    // Minimize and restore: the restored main window is activated, and the restore posts unpark,
    // then front.
    assert_eq!(group(Group::Park), 1);
    assert_eq!(group(Group::Unpark), 1);
    ui.front(ui.main);
    assert!(above(main, a.raw()), "the main window is in front of the editor again");
    let _ = ZOrderMoves::take();
    assert_eq!(group(Group::Front), 1);
    assert_eq!(ZOrderMoves::take(), through_the_topmost_band, "the restore's front too");
    assert!(above(a.raw(), main), "restore: the editor comes back above the main window");
    // Selecting its plug-in in the main window raises it from wherever it is.
    // SAFETY: a live window of this thread, sent to the bottom without activation.
    unsafe { SetWindowPos(a.raw(), HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    ui.front(ui.main);
    assert!(above(main, a.raw()));
    let _ = ZOrderMoves::take();
    assert!(raise_window(a.raw() as usize));
    assert_eq!(ZOrderMoves::take(), through_the_topmost_band, "a raise too");
    assert!(above(a.raw(), main), "raise: above the main window");
    assert!(not_topmost(a.raw()));
    drop(moves);
    a.close();
}

/// Issue #153: a reopen keeps the window's place. `place_of` reads an editor frame's top-left
/// corner; a frame made while `place_next` holds a place is created there, stretched or not; with
/// it cleared, frames go where Windows puts them again. Not for a window of another kind.
#[test]
fn a_frame_made_after_place_next_is_created_at_the_old_frames_place() {
    let _g = Globals::follow(false);
    place_next(Some((611, 377)));
    let first = EditorWindow::new("placed", 240.0, 120.0, None).unwrap();
    place_next(None);
    let at = place_of(first.raw() as usize);
    assert_eq!(at, Some((611, 377)), "made at the place");
    assert_eq!(at, Some((rect(first.raw()).0, rect(first.raw()).1)), "the frame's window rectangle");
    place_next(at);
    let again = EditorWindow::new("again", 300.0, 200.0, None).unwrap();
    let stretched = super::super::stretch::available().then(|| EditorWindow::new_stretched("stretched", 300.0, 200.0, None).unwrap());
    place_next(None);
    assert_eq!(place_of(again.raw() as usize), at, "the reopened frame at the old one's place");
    if let Some(s) = &stretched {
        assert_eq!(place_of(s.raw() as usize), at, "a stretched frame too");
    }
    let unplaced = EditorWindow::new("unplaced", 240.0, 120.0, None).unwrap();
    assert_ne!(place_of(unplaced.raw() as usize), at, "cleared: where Windows puts it");
    assert_eq!(place_of(0), None);
    assert_eq!(place_of(first.parent() as usize), None, "the content container is not an editor frame");
    for w in [first, again, unplaced].into_iter().chain(stretched) {
        w.close();
    }
}

/// Issue #153 review: the reach rule is pure. A frame's grab point (48, 8 in from its top-left
/// corner) must be inside a work area; negative coordinates are ordinary for a monitor left of or
/// above the primary one and are never clamped; the place Windows parks minimized windows at is
/// on no monitor.
#[test]
fn a_place_is_kept_only_where_its_title_bar_can_be_grabbed() {
    let primary = (0, 0, 1920, 1040);
    let left_monitor = (-2560, -200, 0, 1240);
    assert!(grabbable((611, 377), primary));
    assert!(grabbable((-1500, 100), left_monitor), "on a monitor left of the primary one");
    assert!(grabbable((-1000, -150), left_monitor), "and above the primary one's top");
    assert!(!grabbable((-1500, 100), primary), "not on the primary one");
    assert!(grabbable((-40, 100), primary), "partly off the left edge: the grab point is on screen");
    assert!(!grabbable((-60, 100), primary), "the grab point is off the left edge");
    assert!(!grabbable((1880, 100), primary), "the grab point is past the right edge");
    assert!(!grabbable((100, 1035), primary), "the grab point is below the work area (on the taskbar)");
    assert!(!grabbable((-32000, -32000), primary) && !grabbable((-32000, -32000), left_monitor), "the minimized parking place");
    assert!(!grabbable((i32::MAX, i32::MAX), primary), "no overflow at the edge of the range");
}

/// Workspace coordinates are relative to the primary monitor's work area: with the taskbar on the
/// left (work area starting at 48) or at the top, a restored place moves by that much on screen.
#[test]
fn workspace_coordinates_are_moved_by_the_primary_work_areas_offset() {
    let monitor = (0, 0, 1920, 1080);
    assert_eq!(workspace_to_screen((611, 377), monitor, (0, 0, 1920, 1040)), (611, 377), "taskbar at the bottom: the same");
    assert_eq!(workspace_to_screen((611, 377), monitor, (48, 0, 1920, 1080)), (659, 377), "taskbar on the left");
    assert_eq!(workspace_to_screen((-1500, 100), monitor, (0, 40, 1920, 1080)), (-1500, 140), "taskbar at the top, a place on a left monitor");
}

/// Issue #153 review: a minimized editor frame's place is where it is when restored, for an
/// ordinary frame (workspace coordinates) and a tool frame (an editor that follows the main window;
/// screen coordinates) alike; a frame whose title bar is on no monitor has no place to keep.
#[test]
fn a_minimized_frame_keeps_its_restored_place_and_an_unreachable_one_none() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_MINIMIZE, SW_SHOWNOACTIVATE};
    for follow in [false, true] {
        let _g = Globals::follow(follow);
        place_next(Some((611, 377)));
        let w = EditorWindow::new("minimized", 240.0, 120.0, None).unwrap();
        place_next(None);
        assert_eq!(ex_style(w.raw()) & TOOL != 0, follow, "a tool frame while following");
        // SAFETY: a live window of this thread.
        unsafe { ShowWindow(w.raw(), SW_SHOWNOACTIVATE) };
        assert_eq!(place_of(w.raw() as usize), Some((611, 377)), "shown (follow {follow})");
        // SAFETY: as above.
        unsafe { ShowWindow(w.raw(), SW_MINIMIZE) };
        assert_eq!(window_state(w.raw() as usize), Some(WindowState::Minimized));
        assert_ne!((rect(w.raw()).0, rect(w.raw()).1), (611, 377), "Windows moved the minimized frame (follow {follow})");
        assert_eq!(place_of(w.raw() as usize), Some((611, 377)), "its restored place (follow {follow})");
        assert!(minimize_window(w.raw() as usize), "minimizing it again is a no-op that succeeds");
        w.close();
    }
    let _g = Globals::follow(false);
    place_next(Some((30_000, 30_000)));
    let far = EditorWindow::new("far", 240.0, 120.0, None).unwrap();
    place_next(None);
    assert_eq!((rect(far.raw()).0, rect(far.raw()).1), (30_000, 30_000), "made there");
    assert_eq!(place_of(far.raw() as usize), None, "on no monitor: Windows places the replacement");
    assert!(!minimize_window(0), "not an editor frame");
    far.close();
}
