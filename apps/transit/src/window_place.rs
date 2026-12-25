//! The main window between runs: its size, where it was, and whether it was maximized or full
//! screen (`ui.json`: `window_size`, `window_position`, `window_maximized`, `window_fullscreen`).
//!
//! [`record`] reads what the window shows every frame into the preferences, which are saved
//! every two seconds when they change and again when closing, so a crash keeps the last place
//! too. [`placement`] turns the saved values into the window the next run opens.
//!
//! macOS: egui reads a window's maximized state there only when the window is created (reading it
//! later can deadlock, emilk/egui#3494), and a Maximized command sets the flag it reports. After
//! the first run's maximize the flag stayed true whatever the user did, so it was saved, the size
//! was never recorded again and every later run opened maximized. A zoomed Mac window is a
//! frame like any other: there its size and place are recorded as they are, and the flag is
//! never saved as true.
//!
//! The place is restored only where the screens can be listed ([`crate::screens`], macOS today) and
//! only onto one of them: a window whose top edge would be on no screen (its monitor is gone)
//! opens centered on the main screen, at most that screen's size. Elsewhere the window manager
//! places it, as before.

use transit_ui_studio::UiState;

/// A screen's visible area (without the menu bar and the Dock) in logical points, measured from
/// the top left of the main screen, the space a window position is given in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// How the window starts, sent once it exists (`with_maximized` on Windows only sets the style).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    Normal,
    Maximized,
    Fullscreen,
}

/// The window a run opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// Inner size, logical points.
    pub size: [f32; 2],
    /// The frame's top left, what `ViewportBuilder::with_position` places (on macOS too: winit
    /// 0.30 places the frame there, checked on macOS 27). None: the window manager places it.
    pub position: Option<[f32; 2]>,
    pub start: Start,
}

/// What the window showed this frame, from egui's viewport info.
#[derive(Clone, Copy, Debug, Default)]
pub struct Seen {
    /// Content and frame rectangles in egui points (None while minimized).
    pub inner: Option<egui::Rect>,
    pub outer: Option<egui::Rect>,
    pub maximized: Option<bool>,
    pub fullscreen: Option<bool>,
    /// The interface zoom: egui points times this are logical points.
    pub zoom: f32,
}

/// The smallest window (`with_min_inner_size`) and the size a nonsense value falls back to.
pub const MIN_SIZE: [f32; 2] = [960.0, 600.0];
const DEFAULT_SIZE: [f32; 2] = [1600.0, 1000.0];
/// The strip along the top of the frame a user drags the window by (the title bar): it must lie
/// on a screen, this high and at least [`GRAB_WIDTH`] wide, for a saved place to be kept.
const GRAB_HEIGHT: f32 = 24.0;
const GRAB_WIDTH: f32 = 96.0;

pub fn sane_window_size([w, h]: [f32; 2]) -> [f32; 2] {
    if w.is_finite() && h.is_finite() && w >= MIN_SIZE[0] && h >= MIN_SIZE[1] { [w.min(16_384.0), h.min(16_384.0)] } else { DEFAULT_SIZE }
}

/// Records what the window shows into `ui`. Full screen keeps the size and place it returns to;
/// so does maximized, except on macOS (`mac`), where the reported flag is not live (module docs).
pub fn record(ui: &mut UiState, seen: &Seen, mac: bool) {
    if seen.fullscreen == Some(true) {
        ui.window_fullscreen = true;
        return;
    }
    ui.window_fullscreen = false;
    let maximized = !mac && seen.maximized == Some(true);
    ui.window_maximized = maximized;
    let Some(inner) = seen.inner.filter(|_| !maximized) else { return };
    let zoom = if seen.zoom.is_finite() && seen.zoom > 0.0 { seen.zoom } else { 1.0 };
    ui.window_size = (inner.size() * zoom).round().into();
    if let Some(at) = seen.outer.map(|o| o.min).filter(|p| p.x.is_finite() && p.y.is_finite()) {
        ui.window_position = Some([(at.x * zoom).round(), (at.y * zoom).round()]);
    }
}

/// The window to open for the saved `ui`, on `screens` (the main screen first; None: they cannot
/// be listed here, and no place is restored).
pub fn placement(ui: &UiState, screens: Option<&[Screen]>) -> Placement {
    let start = if ui.window_fullscreen {
        Start::Fullscreen
    } else if ui.window_maximized {
        Start::Maximized
    } else {
        Start::Normal
    };
    let size = sane_window_size(ui.window_size);
    let (Some(screens), Some(at)) = (screens, ui.window_position.filter(|p| p[0].is_finite() && p[1].is_finite())) else {
        return Placement { size, position: None, start };
    };
    let Some(main) = screens.first() else { return Placement { size, position: None, start } };
    if let Some(on) = screens.iter().find(|s| grab_visible(at, size[0], s)) {
        return Placement { size: [size[0].min(on.w), size[1].min(on.h)], position: Some(at), start };
    }
    // Its monitor is gone: centered on the main screen, at most its size.
    let size = [size[0].min(main.w), size[1].min(main.h)];
    let position = [(main.x + (main.w - size[0]) / 2.0).round(), (main.y + (main.h - size[1]) / 2.0).round()];
    Placement { size, position: Some(position), start }
}

/// Whether the strip the window is dragged by, at `at` and `width` wide, is on `s`.
fn grab_visible(at: [f32; 2], width: f32, s: &Screen) -> bool {
    let w = (at[0] + width).min(s.x + s.w) - at[0].max(s.x);
    let h = (at[1] + GRAB_HEIGHT).min(s.y + s.h) - at[1].max(s.y);
    w >= GRAB_WIDTH.min(width) && h >= GRAB_HEIGHT
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Screen = Screen { x: 0.0, y: 25.0, w: 1440.0, h: 850.0 };
    const RIGHT: Screen = Screen { x: 1440.0, y: 0.0, w: 1920.0, h: 1080.0 };

    fn saved(size: [f32; 2], at: Option<[f32; 2]>) -> UiState {
        UiState { window_size: size, window_position: at, ..UiState::default() }
    }

    fn seen(inner: [f32; 4], maximized: bool) -> Seen {
        let r = egui::Rect::from_min_size(egui::pos2(inner[0], inner[1]), egui::vec2(inner[2], inner[3]));
        Seen { inner: Some(r), outer: Some(r.translate(egui::vec2(0.0, -28.0))), maximized: Some(maximized), fullscreen: Some(false), zoom: 1.0 }
    }

    /// The macOS defect: after the first run's maximize egui keeps reporting maximized there, and the
    /// size and place the user leaves must still be recorded, with the flag off.
    #[test]
    fn a_mac_window_records_its_frame_whatever_the_stale_maximized_flag_says() {
        let mut ui = UiState { window_maximized: true, ..UiState::default() };
        record(&mut ui, &seen([100.0, 80.0, 1200.0, 700.0], true), true);
        assert!(!ui.window_maximized, "the stale flag is not saved");
        assert_eq!(ui.window_size, [1200.0, 700.0]);
        assert_eq!(ui.window_position, Some([100.0, 52.0]), "the frame's top left");
        // Negative control: elsewhere the flag is live, and a maximized window keeps the size and
        // place it goes back to.
        let mut ui = saved([1300.0, 800.0], Some([5.0, 6.0]));
        record(&mut ui, &seen([0.0, 0.0, 1900.0, 1000.0], true), false);
        assert!(ui.window_maximized);
        assert_eq!((ui.window_size, ui.window_position), ([1300.0, 800.0], Some([5.0, 6.0])));
        record(&mut ui, &seen([40.0, 60.0, 1000.0, 650.0], false), false);
        assert!(!ui.window_maximized);
        assert_eq!((ui.window_size, ui.window_position), ([1000.0, 650.0], Some([40.0, 32.0])));
    }

    #[test]
    fn full_screen_and_minimized_keep_the_size_and_place_to_return_to() {
        let mut ui = saved([1300.0, 800.0], Some([5.0, 6.0]));
        let mut full = seen([0.0, 0.0, 1440.0, 900.0], false);
        full.fullscreen = Some(true);
        record(&mut ui, &full, true);
        assert!(ui.window_fullscreen);
        assert_eq!((ui.window_size, ui.window_position), ([1300.0, 800.0], Some([5.0, 6.0])));
        assert_eq!(placement(&ui, Some(&[MAIN])).start, Start::Fullscreen);
        let minimized = Seen { inner: None, outer: None, maximized: Some(false), fullscreen: Some(false), zoom: 1.0 };
        record(&mut ui, &minimized, true);
        assert!(!ui.window_fullscreen);
        assert_eq!((ui.window_size, ui.window_position), ([1300.0, 800.0], Some([5.0, 6.0])));
    }

    #[test]
    fn the_interface_zoom_is_taken_out_so_the_size_is_in_logical_points() {
        let mut ui = UiState::default();
        let mut s = seen([100.0, 50.0, 800.0, 500.0], false);
        s.zoom = 1.5;
        record(&mut ui, &s, true);
        assert_eq!((ui.window_size, ui.window_position), ([1200.0, 750.0], Some([150.0, 33.0])));
    }

    #[test]
    fn a_place_on_a_screen_is_kept_and_one_on_a_gone_monitor_is_centered_on_the_main_screen() {
        let ui = saved([1200.0, 700.0], Some([1600.0, 100.0]));
        assert_eq!(placement(&ui, Some(&[MAIN, RIGHT])).position, Some([1600.0, 100.0]), "on the right monitor");
        // The right monitor is unplugged: centered on the main one.
        let p = placement(&ui, Some(&[MAIN]));
        assert_eq!(p.position, Some([120.0, 100.0]));
        assert_eq!(p.size, [1200.0, 700.0]);
        // Bigger than the screen left: at most its size.
        let big = saved([2400.0, 1300.0], Some([1500.0, 10.0]));
        assert_eq!(placement(&big, Some(&[MAIN])), Placement { size: [1440.0, 850.0], position: Some([0.0, 25.0]), start: Start::Normal });
        // A window hanging partly off its screen keeps its place while its top edge can be grabbed.
        let hanging = saved([1200.0, 700.0], Some([-1000.0, 600.0]));
        assert_eq!(placement(&hanging, Some(&[MAIN])).position, Some([-1000.0, 600.0]));
        // Its top edge above every screen, or a sliver of it: moved.
        for at in [[100.0, -500.0], [1400.0, 100.0], [100.0, 870.0]] {
            assert_eq!(placement(&saved([1200.0, 700.0], Some(at)), Some(&[MAIN])).position, Some([120.0, 100.0]), "{at:?}");
        }
    }

    #[test]
    fn no_screens_or_no_saved_place_leaves_the_place_to_the_window_manager() {
        let ui = saved([1200.0, 700.0], Some([100.0, 100.0]));
        assert_eq!(placement(&ui, None), Placement { size: [1200.0, 700.0], position: None, start: Start::Normal });
        assert_eq!(placement(&ui, Some(&[])).position, None);
        assert_eq!(placement(&saved([1200.0, 700.0], None), Some(&[MAIN])).position, None);
        assert_eq!(placement(&saved([1200.0, 700.0], Some([f32::NAN, 1.0])), Some(&[MAIN])).position, None);
        let maximized = UiState { window_maximized: true, ..UiState::default() };
        assert_eq!(placement(&maximized, None).start, Start::Maximized);
    }

    #[test]
    fn nonsense_window_sizes_fall_back() {
        assert_eq!(sane_window_size([f32::NAN, 10.0]), [1600.0, 1000.0]);
        assert_eq!(sane_window_size([1200.0, 800.0]), [1200.0, 800.0]);
    }
}
