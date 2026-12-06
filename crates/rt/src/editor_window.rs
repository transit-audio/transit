//! The window a hosted plug-in's editor lives in (issue #68): a top-level window on the plug-in
//! host thread (ADR 0018) with a thin header strip above the plug-in's own child window.
//!
//! The strip is drawn here with GDI, not with egui: the editor window belongs to the plug-in host
//! thread, which has no egui context or renderer, and a second renderer on that thread would put
//! GPU and toolkit code next to every plug-in's view code. The strip is a child window of its own
//! that never takes keyboard focus; the plug-in's child window lives in a separate container below
//! it, so the plug-in can never draw over the strip, and focus goes back to the plug-in whenever
//! the window is activated.
//!
//! | Part | What it is |
//! |---|---|
//! | frame | top-level window, client area = strip + plug-in content, exactly |
//! | strip | [`header_height`] tall, preset dropdown, previous/next, Save, Save As…, Load…, Bypass, menu |
//! | content | child window the plug-in parents its view in (VST3 `attached`, CLAP `set_parent`) |
//!
//! The strip shows a [`HeaderView`] the editor handle puts in a [`HeaderCell`]; clicks go back
//! through the same cell ([`HeaderCell::take_clicks`]). Sizes are physical pixels, as plug-ins
//! report them on Windows. The window applies no scaling of its own to the plug-in: its
//! [`EditorWindow::scale`] (DPI / 96) is passed to plug-ins that scale on request, which then
//! report their scaled size (issue #101).
//!
//! Contract: every [`EditorWindow`] method and [`resize_content`] act only on a window of the
//! calling thread (they do nothing otherwise); [`HeaderCell`] may be used from any thread.
//! Nothing here panics. Linux has the same window on X11 (`x11.rs`, issue #147; Wayland sessions
//! through `XWayland`), without the strip yet; so has macOS (`macos.rs`, an `NSWindow` on the
//! process main thread).
//!
//! **Following the main window** (issue #173, ADR 0030). The windows have no owner (ADR 0018
//! section 7: a cross-thread owner attaches input queues, so a hung plug-in would hang the UI).
//! The UI groups them by hand instead: it posts a [`Group`] request to each host thread's queue,
//! and that thread applies it to its own windows with [`group`]. Nothing here is ever called on a
//! window of another thread, so a host thread that is stuck simply does not apply the request.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Height of the strip at 96 DPI, in pixels.
pub const HEADER_HEIGHT: i32 = 30;

/// Most entries a dropdown lists (a folder with thousands of presets stays usable).
pub const MAX_LISTED: usize = 500;

/// What the strip shows (see `transit_dsp::EditorHeader`, which the format hosts copy here).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)] // independent flags of a view, not a state
pub struct HeaderView {
    /// The window title.
    pub title: String,
    /// The current preset's name (empty: none).
    pub preset: String,
    /// User presets, in dropdown order.
    pub user: Vec<String>,
    /// Factory presets (read-only); empty when the format exposes none.
    pub factory: Vec<String>,
    /// The slot is bypassed.
    pub bypassed: bool,
    /// The slot can be bypassed.
    pub can_bypass: bool,
    /// A copied state can be pasted.
    pub can_paste: bool,
    /// The current preset can be deleted.
    pub can_delete: bool,
    /// Every control is disabled, with this reason shown in the strip.
    pub disabled: Option<String>,
    /// MIDI Learn waits for a parameter to be touched.
    pub learning: bool,
    /// The menu's Scale submenu (issue #153), as the format host built it from the editor's scale
    /// state: entries made with [`scale_item`], headings and separators. Empty: no Scale submenu.
    pub scale: Vec<MenuItem>,
}

/// What the user did in the strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderClick {
    /// A user preset, by index into [`HeaderView::user`].
    User(usize),
    /// A factory preset, by index into [`HeaderView::factory`].
    Factory(usize),
    /// The previous preset.
    Previous,
    /// The next preset.
    Next,
    /// Save over the current user preset.
    Save,
    /// Save under a new name.
    SaveAs,
    /// Load a preset file.
    Load,
    /// Toggle the bypass.
    Bypass,
    /// Back to the plug-in's default state.
    Reset,
    /// Copy the state.
    Copy,
    /// Paste a copied state.
    Paste,
    /// Delete the current user preset.
    Delete,
    /// Show the slot in the device chain.
    ShowInChain,
    /// Arm or cancel MIDI Learn for the next parameter the plug-in reports as edited.
    LearnNext,
    /// An entry of the Scale submenu, by its index in [`HeaderView::scale`] (issue #153).
    Scale(usize),
}

/// The strip's model, shared by the editor handle (any thread) and the window (its thread).
#[derive(Default)]
pub struct HeaderCell {
    inner: Mutex<CellInner>,
}

#[derive(Default)]
struct CellInner {
    view: HeaderView,
    /// Bumped by every change of `view`.
    generation: u64,
    clicks: Vec<HeaderClick>,
}

impl HeaderCell {
    /// An empty cell.
    #[must_use]
    pub fn new() -> Arc<HeaderCell> {
        Arc::new(HeaderCell::default())
    }

    fn lock(&self) -> MutexGuard<'_, CellInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Shows `view`; false when it is what the cell holds already.
    pub fn set(&self, view: &HeaderView) -> bool {
        let mut g = self.lock();
        if g.view == *view {
            return false;
        }
        g.view = view.clone();
        g.generation = g.generation.wrapping_add(1);
        true
    }

    /// What the strip shows.
    #[must_use]
    pub fn view(&self) -> HeaderView {
        self.lock().view.clone()
    }

    /// Bumped by every change of the view.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.lock().generation
    }

    /// Records a click. A click while the strip is disabled, or on an entry the view does not
    /// have, is dropped.
    pub fn click(&self, click: HeaderClick) {
        let mut g = self.lock();
        let valid = match click {
            HeaderClick::User(i) => i < g.view.user.len(),
            HeaderClick::Factory(i) => i < g.view.factory.len(),
            HeaderClick::Bypass => g.view.can_bypass,
            HeaderClick::Paste => g.view.can_paste,
            HeaderClick::Delete => g.view.can_delete,
            HeaderClick::Scale(i) => matches!(g.view.scale.get(i), Some(MenuItem::Item { enabled: true, .. })),
            _ => true,
        };
        if g.view.disabled.is_none() && valid && g.clicks.len() < 64 {
            g.clicks.push(click);
        }
    }

    /// The clicks since the last call, in order.
    pub fn take_clicks(&self) -> Vec<HeaderClick> {
        std::mem::take(&mut self.lock().clicks)
    }
}

/// The strip's height at `dpi` (96 when the window's is unknown).
#[must_use]
pub fn header_height(dpi: u32) -> i32 {
    scale(HEADER_HEIGHT, dpi)
}

fn scale(px: i32, dpi: u32) -> i32 {
    let dpi = i64::from(if dpi == 0 { 96 } else { dpi.min(960) });
    i32::try_from((i64::from(px) * dpi + 48) / 96).unwrap_or(px)
}

/// The frame's client size for plug-in content of `content_w`×`content_h` under a strip of
/// `header` pixels: exactly the content plus the strip, nothing else (issue #68).
#[must_use]
pub fn client_size(content_w: i32, content_h: i32, header: i32) -> (i32, i32) {
    (content_w.clamp(1, 16_384), content_h.clamp(1, 16_384).saturating_add(header.max(0)))
}

/// The plug-in content's size in a client area of `client_w`×`client_h` under a strip of
/// `header` pixels (the inverse of [`client_size`]).
#[must_use]
pub fn content_size(client_w: i32, client_h: i32, header: i32) -> (i32, i32) {
    (client_w.max(0), client_h.saturating_sub(header.max(0)).max(0))
}

/// A control of the strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Control {
    /// The preset name and its dropdown.
    Preset,
    /// The previous preset.
    Previous,
    /// The next preset.
    Next,
    /// Save.
    Save,
    /// Save As…
    SaveAs,
    /// Load…
    Load,
    /// The bypass toggle.
    Bypass,
    /// The menu.
    Menu,
}

/// A rectangle in strip pixels (right and bottom exclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    /// Left edge.
    pub left: i32,
    /// Top edge.
    pub top: i32,
    /// Right edge (exclusive).
    pub right: i32,
    /// Bottom edge (exclusive).
    pub bottom: i32,
}

impl Rect {
    /// Whether the point is inside.
    #[must_use]
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// Where the strip's controls go in a strip `width` wide at `dpi`. Narrow plug-ins lose the
/// optional buttons first (Load…, Save As…, Save, previous/next, Bypass, in that order); what
/// they do stays in the menu, and the preset dropdown and the menu always show.
#[must_use]
pub fn layout(width: i32, dpi: u32) -> Vec<(Control, Rect)> {
    let h = header_height(dpi);
    let (pad, gap, inner) = (scale(6, dpi), scale(4, dpi), scale(4, dpi));
    let w = |c: Control| -> i32 {
        scale(
            match c {
                Control::Preset => 120,
                Control::Previous | Control::Next => 24,
                Control::Save => 44,
                Control::SaveAs => 66,
                Control::Load => 54,
                Control::Bypass => 60,
                Control::Menu => 28,
            },
            dpi,
        )
    };
    // Dropped from the end of this list first.
    let mut optional = vec![Control::Bypass, Control::Previous, Control::Save, Control::SaveAs, Control::Load];
    let needed = |opt: &[Control]| -> i32 {
        let n = i32::try_from(opt.len()).unwrap_or(0) + i32::from(opt.contains(&Control::Previous));
        let widths: i32 = opt.iter().map(|&c| w(c)).sum::<i32>() + if opt.contains(&Control::Previous) { w(Control::Next) } else { 0 };
        2 * pad + w(Control::Preset) + w(Control::Menu) + widths + gap * (n + 1)
    };
    while !optional.is_empty() && needed(&optional) > width {
        optional.pop();
    }
    let (top, bottom) = (inner, (h - inner).max(inner + 1));
    let mut out = Vec::new();
    // Right group: the menu at the edge, Bypass before it.
    let mut right = width - pad;
    let menu = Rect { left: right - w(Control::Menu), top, right, bottom };
    right = menu.left - gap;
    out.push((Control::Menu, menu));
    if optional.contains(&Control::Bypass) {
        let r = Rect { left: right - w(Control::Bypass), top, right, bottom };
        right = r.left - gap;
        out.push((Control::Bypass, r));
    }
    // Left group: the buttons after the dropdown take their widths; the dropdown takes the rest,
    // up to a comfortable width.
    let buttons: Vec<Control> = [Control::Previous, Control::Next, Control::Save, Control::SaveAs, Control::Load]
        .into_iter()
        .filter(|c| optional.contains(c) || (*c == Control::Next && optional.contains(&Control::Previous)))
        .collect();
    let fixed: i32 = buttons.iter().map(|&c| w(c) + gap).sum();
    let preset_w = (right - pad - fixed).clamp(scale(40, dpi).min(right - pad).max(0), scale(280, dpi));
    let mut x = pad;
    out.push((Control::Preset, Rect { left: x, top, right: x + preset_w, bottom }));
    x += preset_w + gap;
    for c in buttons {
        out.push((c, Rect { left: x, top, right: x + w(c), bottom }));
        x += w(c) + gap;
    }
    out
}

/// The control under a point of the strip.
#[must_use]
pub fn hit(width: i32, dpi: u32, x: i32, y: i32) -> Option<Control> {
    layout(width, dpi).into_iter().find(|(_, r)| r.contains(x, y)).map(|(c, _)| c)
}

/// An entry of a dropdown or of the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuItem {
    /// A section title (not selectable).
    Heading(String),
    /// A selectable entry; `id` maps back to a click ([`click_for`]).
    Item {
        /// The id [`click_for`] maps.
        id: u32,
        /// What it reads.
        label: String,
        /// Shown checked.
        checked: bool,
        /// Selectable.
        enabled: bool,
    },
    /// A separator line.
    Separator,
    /// A submenu (issue #153: Scale).
    Submenu {
        /// What it reads.
        label: String,
        /// Its entries.
        items: Vec<MenuItem>,
    },
}

const ID_SAVE: u32 = 1;
const ID_SAVE_AS: u32 = 2;
const ID_LOAD: u32 = 3;
const ID_BYPASS: u32 = 4;
const ID_RESET: u32 = 5;
const ID_COPY: u32 = 6;
const ID_PASTE: u32 = 7;
const ID_DELETE: u32 = 8;
const ID_SHOW: u32 = 9;
const ID_LEARN: u32 = 10;
const ID_USER: u32 = 1_000;
const ID_FACTORY: u32 = 20_000;
/// The Scale submenu's entries: `ID_SCALE + index` (issue #153), below `ID_FACTORY`'s range end.
const ID_SCALE: u32 = 200_000;
/// Most entries the Scale submenu may have.
const SCALE_MAX: u32 = 100;

fn item(id: u32, label: &str, checked: bool, enabled: bool) -> MenuItem {
    MenuItem::Item { id, label: label.to_owned(), checked, enabled }
}

/// The Scale submenu entry at `index` of [`HeaderView::scale`]: a click on it is
/// [`HeaderClick::Scale`]`(index)` (issue #153).
#[must_use]
pub fn scale_item(index: usize, label: &str, checked: bool, enabled: bool) -> MenuItem {
    let i = u32::try_from(index).unwrap_or(SCALE_MAX).min(SCALE_MAX);
    item(ID_SCALE + i, label, checked, enabled && i < SCALE_MAX)
}

/// The preset dropdown: a User section and, when the format exposes one, a read-only Factory
/// section (selecting a factory preset loads it; it cannot be saved over).
#[must_use]
pub fn preset_items(view: &HeaderView) -> Vec<MenuItem> {
    let mut out = vec![MenuItem::Heading("User".into())];
    if view.user.is_empty() {
        out.push(item(0, "No user presets yet (Save As…)", false, false));
    }
    for (i, name) in view.user.iter().enumerate().take(MAX_LISTED) {
        let id = ID_USER + u32::try_from(i).unwrap_or(0);
        out.push(item(id, name, *name == view.preset, true));
    }
    if !view.factory.is_empty() {
        out.push(MenuItem::Separator);
        out.push(MenuItem::Heading("Factory".into()));
        for (i, name) in view.factory.iter().enumerate().take(MAX_LISTED) {
            let id = ID_FACTORY + u32::try_from(i).unwrap_or(0);
            out.push(item(id, name, *name == view.preset, true));
        }
    }
    out
}

/// The strip's menu: everything the buttons do (a narrow strip hides some), plus Reset, Copy,
/// Paste, Delete and Show in Device Chain.
#[must_use]
pub fn menu_items(view: &HeaderView) -> Vec<MenuItem> {
    let mut out = vec![item(ID_SAVE, "Save", false, true), item(ID_SAVE_AS, "Save As…", false, true), item(ID_LOAD, "Load…", false, true)];
    if view.can_bypass {
        out.push(MenuItem::Separator);
        out.push(item(ID_BYPASS, "Bypass", view.bypassed, true));
    }
    out.push(MenuItem::Separator);
    out.push(item(ID_RESET, "Reset to Default", false, true));
    out.push(item(ID_COPY, "Copy State", false, true));
    out.push(item(ID_PASTE, "Paste State", false, view.can_paste));
    if view.can_delete {
        out.push(item(ID_DELETE, &format!("Delete \"{}\"", view.preset), false, true));
    }
    out.push(MenuItem::Separator);
    out.push(item(ID_LEARN, "MIDI Learn: next touched parameter", view.learning, true));
    out.push(item(ID_SHOW, "Show in Device Chain", false, true));
    if !view.scale.is_empty() {
        out.push(MenuItem::Separator);
        out.push(MenuItem::Submenu { label: "Scale".into(), items: view.scale.clone() });
    }
    out
}

/// The click a dropdown or menu id stands for.
#[must_use]
pub fn click_for(id: u32) -> Option<HeaderClick> {
    Some(match id {
        ID_SAVE => HeaderClick::Save,
        ID_SAVE_AS => HeaderClick::SaveAs,
        ID_LOAD => HeaderClick::Load,
        ID_BYPASS => HeaderClick::Bypass,
        ID_RESET => HeaderClick::Reset,
        ID_COPY => HeaderClick::Copy,
        ID_PASTE => HeaderClick::Paste,
        ID_DELETE => HeaderClick::Delete,
        ID_SHOW => HeaderClick::ShowInChain,
        ID_LEARN => HeaderClick::LearnNext,
        i if (ID_USER..ID_FACTORY).contains(&i) => HeaderClick::User((i - ID_USER) as usize),
        i if (ID_FACTORY..ID_FACTORY + 100_000).contains(&i) => HeaderClick::Factory((i - ID_FACTORY) as usize),
        i if (ID_SCALE..ID_SCALE + SCALE_MAX).contains(&i) => HeaderClick::Scale((i - ID_SCALE) as usize),
        _ => return None,
    })
}

/// The click a button stands for (the dropdown and the menu open a list instead).
#[must_use]
pub fn button_click(control: Control) -> Option<HeaderClick> {
    Some(match control {
        Control::Previous => HeaderClick::Previous,
        Control::Next => HeaderClick::Next,
        Control::Save => HeaderClick::Save,
        Control::SaveAs => HeaderClick::SaveAs,
        Control::Load => HeaderClick::Load,
        Control::Bypass => HeaderClick::Bypass,
        Control::Preset | Control::Menu => return None,
    })
}

/// Follows the size of the plug-in's own child window (issue #68: a plug-in whose child is not the
/// size it reported left an empty strip in the window, seen with Battery 4). A size the child
/// keeps for [`Follow::STABLE`] observations, and no sooner than [`Follow::GRACE`] after the
/// host last resized the window, becomes the content size.
#[derive(Debug, Default)]
pub struct Follow {
    seen: Option<(i32, i32)>,
    count: u32,
}

impl Follow {
    /// Observations a different child size must last before the window follows it.
    pub const STABLE: u32 = 3;
    /// How long after a resize the host made the child is left to catch up.
    pub const GRACE: Duration = Duration::from_millis(200);
    /// Smaller children are taken as not laid out yet.
    pub const MIN: i32 = 16;

    /// One observation: the child's size, the content area's size, and the time since the host
    /// last resized the window. `Some(size)`: resize the content to it.
    pub fn observe(&mut self, child: Option<(i32, i32)>, content: (i32, i32), since_resize: Duration) -> Option<(i32, i32)> {
        let Some(child) = child.filter(|&(w, h)| w >= Follow::MIN && h >= Follow::MIN && w <= 16_384 && h <= 16_384) else {
            *self = Follow::default();
            return None;
        };
        if child == content {
            *self = Follow::default();
            return None;
        }
        if self.seen == Some(child) {
            self.count += 1;
        } else {
            self.seen = Some(child);
            self.count = 1;
        }
        if self.count >= Follow::STABLE && since_resize >= Follow::GRACE {
            *self = Follow::default();
            return Some(child);
        }
        None
    }
}

/// What the UI asks of the editor windows of a thread when its main window changes (issue #173,
/// ADR 0030), applied by [`group`] on that thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// The main window was minimized: hide the shown editors and remember them (parked).
    Park,
    /// The main window was restored: show the parked editors again where they were, without
    /// activating them.
    Unpark,
    /// The main window was activated: bring the shown editors above it, without activating them.
    Front,
    /// Editors follow the main window, in the tool-window style (no taskbar button, not in
    /// Alt-Tab), or they do not (their own taskbar button, no grouping: the behavior before #173).
    Follow(bool),
}

/// An editor window's state, as [`window_state`] reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowState {
    /// On screen.
    Shown,
    /// Hidden by transit with the main window ([`Group::Park`]); it comes back with it.
    Parked,
    /// Minimized on its own.
    Minimized,
    /// Hidden: the user closed it (the editor tears it down on its next idle).
    Hidden,
}

/// Serializes the tests that change or depend on the process-wide follow state below.
#[cfg(all(test, windows))]
pub(crate) static TEST_GLOBALS: Mutex<()> = Mutex::new(());

/// Editors follow the main window ([`Group::Follow`]); new windows take the tool-window style.
static FOLLOW: AtomicBool = AtomicBool::new(false);
/// The main window is minimized while editors follow it: a window shown now is parked instead.
static PARKED: AtomicBool = AtomicBool::new(false);

/// Records what `request` changes for the whole process, so a window made after it (an editor
/// whose open was queued behind it) follows it too. Any thread; [`group`] calls it as well.
pub fn note_group(request: Group) {
    match request {
        Group::Follow(on) => {
            FOLLOW.store(on, Ordering::Release);
            if !on {
                PARKED.store(false, Ordering::Release);
            }
        }
        Group::Park => PARKED.store(FOLLOW.load(Ordering::Acquire), Ordering::Release),
        Group::Unpark => PARKED.store(false, Ordering::Release),
        Group::Front => {}
    }
}

/// Whether editors follow the main window now ([`Group::Follow`]).
#[must_use]
pub fn follows() -> bool {
    FOLLOW.load(Ordering::Acquire)
}

/// Whether the editors are parked with a minimized main window now.
#[must_use]
pub fn parked() -> bool {
    PARKED.load(Ordering::Acquire)
}

/// When the host last resized a window (for [`Follow`]).
#[cfg(any(windows, test))]
fn since(at: Option<std::time::Instant>) -> Duration {
    at.map_or(Duration::MAX, |t| t.elapsed())
}

#[cfg(windows)]
mod win;
/// Whether this platform can stretch a plug-in editor that cannot scale itself (issue #153):
/// Windows 10 version 1803 or later (a DPI-unaware content container, [`stretch`]); never elsewhere.
#[must_use]
pub fn stretch_available() -> bool {
    #[cfg(windows)]
    return win::stretch::available();
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
pub use win::stretch;
#[cfg(windows)]
pub use win::{
    EditorWindow, apply, current_thread_id, group, hide_thread_windows, minimize_window, place_next, place_of, raise_window, resize_content,
    take_created, window_state,
};

#[cfg(target_os = "linux")]
mod x11;
#[cfg(target_os = "linux")]
pub use x11::{EditorWindow, apply, current_thread_id, group, hide_thread_windows, raise_window, resize_content, take_created, window_state};
#[cfg(all(target_os = "linux", not(feature = "force-fallback")))]
pub(crate) use x11::{connection_fd, dispatch_complete, pump};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{EditorWindow, resize_content};

/// macOS has its own window (`macos`) but none of the Windows grouping (ADR 0030); other platforms
/// have neither.
#[cfg(not(any(windows, target_os = "linux")))]
mod other {
    #[cfg(not(target_os = "macos"))]
    use super::HeaderCell;
    #[cfg(not(target_os = "macos"))]
    use std::ffi::c_void;
    #[cfg(not(target_os = "macos"))]
    use std::sync::Arc;

    /// No editor windows are hosted on this platform.
    #[cfg(not(target_os = "macos"))]
    pub struct EditorWindow;

    #[cfg(not(target_os = "macos"))]
    impl EditorWindow {
        /// Always an error here.
        ///
        /// # Errors
        /// Editor windows are not hosted on this platform.
        pub fn new(_title: &str, _w: f64, _h: f64, _header: Option<Arc<HeaderCell>>) -> Result<EditorWindow, String> {
            Err("plug-in editor windows are not hosted on this platform yet".into())
        }
        /// Null.
        #[must_use]
        pub fn raw(&self) -> *mut c_void {
            std::ptr::null_mut()
        }
        /// Null.
        #[must_use]
        pub fn parent(&self) -> *mut c_void {
            std::ptr::null_mut()
        }
        /// Nothing.
        pub fn raise(&self) {}
        /// False.
        #[must_use]
        pub fn is_visible(&self) -> bool {
            false
        }
        /// 1.0.
        #[must_use]
        pub fn scale(&self) -> f64 {
            1.0
        }
        /// `None`.
        #[must_use]
        pub fn take_scale_change(&self) -> Option<f64> {
            None
        }
        /// `(0, 0)`.
        #[must_use]
        pub fn content_size(&self) -> (i32, i32) {
            (0, 0)
        }
        /// Nothing.
        pub fn sync(&self) {}
        /// Nothing.
        pub fn close(self) {}
    }

    /// Nothing to resize on this platform (see the Windows version).
    #[cfg(not(target_os = "macos"))]
    pub fn resize_content(_window: *mut c_void, _w: f64, _h: f64) -> bool {
        false
    }

    /// 0: no editor windows live on a thread of their own here (see the Windows version).
    #[must_use]
    pub fn current_thread_id() -> u32 {
        0
    }

    /// Nothing to hide here (see the Windows version): on macOS editors live on the process main
    /// thread (inline mode, ADR 0018).
    #[must_use]
    pub fn hide_thread_windows(_thread: u32) -> usize {
        0
    }

    /// Records the request and applies it to no window: there are none here.
    #[must_use]
    pub fn group(request: super::Group) -> usize {
        super::note_group(request);
        0
    }

    /// Applies the request to no window: there are none here (Linux: #147).
    #[must_use]
    pub fn apply(_request: super::Group) -> usize {
        0
    }

    /// No window to raise here.
    #[must_use]
    pub fn raise_window(_window: usize) -> bool {
        false
    }

    /// No window here.
    #[must_use]
    pub fn window_state(_window: usize) -> Option<super::WindowState> {
        None
    }

    /// No window is made here.
    #[must_use]
    pub fn take_created() -> Vec<usize> {
        Vec::new()
    }
}
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub use other::{EditorWindow, resize_content};
#[cfg(not(any(windows, target_os = "linux")))]
pub use other::{apply, current_thread_id, group, hide_thread_windows, raise_window, take_created, window_state};

/// Elsewhere a new editor window goes where the window system puts it (an X11 window manager places
/// it itself): a reopen does not carry the old window's place (see the Windows version).
#[cfg(not(windows))]
#[must_use]
pub fn place_of(_window: usize) -> Option<(i32, i32)> {
    None
}

/// Nothing to place here (see [`place_of`]).
#[cfg(not(windows))]
pub fn place_next(_at: Option<(i32, i32)>) {}

/// A reopen does not minimize a window here (see the Windows version): false.
#[cfg(not(windows))]
#[must_use = "false: nothing was minimized"]
pub fn minimize_window(_window: usize) -> bool {
    false
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_client_area_is_the_content_plus_the_strip_and_nothing_else() {
        assert_eq!(client_size(1010, 600, 30), (1010, 630));
        assert_eq!(content_size(1010, 630, 30), (1010, 600));
        for dpi in [96, 120, 144, 192] {
            let h = header_height(dpi);
            let (w, ch) = client_size(733, 411, h);
            assert_eq!(content_size(w, ch, h), (733, 411), "round trip at {dpi} dpi");
        }
        assert_eq!(header_height(96), 30);
        assert_eq!(header_height(144), 45);
        assert_eq!(header_height(0), 30, "unknown DPI reads as 96");
        assert_eq!(client_size(0, -5, 30), (1, 31), "degenerate sizes clamp");
        assert_eq!(client_size(100, 100, 0), (100, 100), "no strip, no extra height");
    }

    #[test]
    fn the_layout_fits_the_width_and_never_overlaps() {
        for dpi in [96, 144] {
            for width in [60, 150, 240, 320, 400, 520, 640, 1200] {
                let l = layout(width, dpi);
                assert!(l.iter().any(|(c, _)| *c == Control::Preset));
                assert!(l.iter().any(|(c, _)| *c == Control::Menu));
                for (i, (_, a)) in l.iter().enumerate() {
                    for (_, b) in l.iter().skip(i + 1) {
                        assert!(a.right <= b.left || b.right <= a.left, "overlap at {width}: {l:?}");
                    }
                }
                if width >= 520 {
                    assert!(l.iter().all(|(_, r)| r.left >= 0 && r.right <= width), "fits {width}: {l:?}");
                }
            }
        }
        let wide = layout(1200, 96);
        assert_eq!(wide.len(), 8, "every control on a wide plug-in");
        let narrow = layout(260, 96);
        assert!(!narrow.iter().any(|(c, _)| *c == Control::Load), "Load… goes first");
        assert_eq!(hit(1200, 96, 10, 15), Some(Control::Preset));
        assert_eq!(hit(1200, 96, 10, 0), None, "the margin above the controls");
    }

    #[test]
    fn menu_ids_map_back_to_their_clicks() {
        let view = HeaderView {
            preset: "Kit B".into(),
            user: vec!["Kit A".into(), "Kit B".into()],
            factory: vec!["Init".into()],
            can_bypass: true,
            can_delete: true,
            ..HeaderView::default()
        };
        let ids = |items: Vec<MenuItem>| -> Vec<HeaderClick> {
            items.into_iter().filter_map(|m| if let MenuItem::Item { id, enabled: true, .. } = m { click_for(id) } else { None }).collect()
        };
        assert_eq!(ids(preset_items(&view)), vec![HeaderClick::User(0), HeaderClick::User(1), HeaderClick::Factory(0)]);
        assert!(preset_items(&view).contains(&item(ID_USER + 1, "Kit B", true, true)), "the current one is checked");
        let menu = ids(menu_items(&view));
        for c in [
            HeaderClick::Save,
            HeaderClick::SaveAs,
            HeaderClick::Load,
            HeaderClick::Bypass,
            HeaderClick::Reset,
            HeaderClick::Copy,
            HeaderClick::Delete,
            HeaderClick::ShowInChain,
            HeaderClick::LearnNext,
        ] {
            assert!(menu.contains(&c), "{c:?} in the menu");
        }
        assert!(!menu.contains(&HeaderClick::Paste), "nothing copied: Paste is disabled");
        assert!(!menu_items(&view).iter().any(|m| matches!(m, MenuItem::Submenu { .. })), "no Scale submenu without entries");
        assert_eq!(click_for(0), None);
        assert_eq!(click_for(12_345_678), None);
    }

    /// Issue #153: the Scale submenu is the last entry of the menu, its entries map back to their
    /// index, and a click on a disabled entry (or one the view does not have) is dropped.
    #[test]
    fn the_scale_submenu_maps_back_to_its_entries_and_drops_disabled_ones() {
        let scale = vec![
            MenuItem::Heading("In use: stretched by Windows to 150%".into()),
            MenuItem::Separator,
            scale_item(2, "Auto (150%)", true, true),
            scale_item(3, "50%", false, false),
            scale_item(4, "100%", false, true),
        ];
        let view = HeaderView { scale: scale.clone(), ..HeaderView::default() };
        let menu = menu_items(&view);
        assert_eq!(menu.last(), Some(&MenuItem::Submenu { label: "Scale".into(), items: scale }));
        assert_eq!(click_for(ID_SCALE + 4), Some(HeaderClick::Scale(4)));
        assert_eq!(click_for(ID_SCALE + SCALE_MAX), None, "past the submenu's range");
        assert!(matches!(scale_item(500, "far", false, true), MenuItem::Item { enabled: false, .. }), "an index past the range is disabled");
        let cell = HeaderCell::new();
        cell.set(&view);
        for i in [2, 3, 4, 0, 9] {
            cell.click(HeaderClick::Scale(i));
        }
        assert_eq!(cell.take_clicks(), vec![HeaderClick::Scale(2), HeaderClick::Scale(4)], "only enabled entries");
    }

    #[test]
    fn a_disabled_strip_drops_clicks_and_a_cell_reports_changes_once() {
        let cell = HeaderCell::new();
        let mut view = HeaderView { user: vec!["A".into()], ..HeaderView::default() };
        assert!(cell.set(&view));
        assert!(!cell.set(&view), "unchanged");
        cell.click(HeaderClick::User(0));
        cell.click(HeaderClick::User(5));
        cell.click(HeaderClick::Bypass);
        assert_eq!(cell.take_clicks(), vec![HeaderClick::User(0)], "out-of-range and unavailable clicks are dropped");
        view.disabled = Some("not responding".into());
        let g = cell.generation();
        assert!(cell.set(&view));
        assert_eq!(cell.generation(), g + 1);
        cell.click(HeaderClick::Save);
        assert!(cell.take_clicks().is_empty(), "disabled: nothing goes through");
    }

    #[test]
    fn the_size_follow_waits_for_a_stable_child_and_the_grace_after_a_resize() {
        let mut f = Follow::default();
        let long = Duration::from_secs(1);
        assert_eq!(f.observe(Some((900, 500)), (1000, 500), long), None);
        assert_eq!(f.observe(Some((900, 500)), (1000, 500), long), None);
        assert_eq!(f.observe(Some((900, 500)), (1000, 500), long), Some((900, 500)), "stable for three looks");
        // A child still catching up with a resize the host just made is left alone.
        let mut f = Follow::default();
        for _ in 0..5 {
            assert_eq!(f.observe(Some((640, 480)), (800, 600), Duration::from_millis(50)), None);
        }
        assert_eq!(f.observe(Some((640, 480)), (800, 600), long), Some((640, 480)));
        // A size that changes restarts the count; a matching or tiny child resets it.
        let mut f = Follow::default();
        f.observe(Some((700, 400)), (800, 400), long);
        f.observe(Some((710, 400)), (800, 400), long);
        assert_eq!(f.observe(Some((710, 400)), (800, 400), long), None);
        assert_eq!(f.observe(Some((800, 400)), (800, 400), long), None);
        assert_eq!(f.observe(Some((4, 4)), (800, 400), long), None);
        assert_eq!(f.observe(None, (800, 400), long), None);
        assert_eq!(since(None), Duration::MAX);
    }
}
