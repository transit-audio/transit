//! The screens' visible areas, to put the main window back where it was (`window_place`).
//!
//! macOS lists them through AppKit (`NSScreen.screens`, the main screen first). Elsewhere they are
//! not listed yet, and the window manager places the window as before: Windows hides a window
//! whose monitor is gone, so restoring a place there waits for a monitor query of its own, and on
//! Wayland a program cannot place its window at all.

use crate::window_place::Screen;

/// Every screen's visible area, the main screen first; None where they cannot be listed.
#[cfg(target_os = "macos")]
pub fn list() -> Option<Vec<Screen>> {
    use objc2_app_kit::NSScreen;
    use objc2_foundation::MainThreadMarker;
    // AppKit answers on the main thread only, where `main` runs.
    let mtm = MainThreadMarker::new()?;
    let screens = NSScreen::screens(mtm);
    // AppKit measures up from the bottom left of the main screen; a window position is measured
    // down from its top left. (Element by element: the array may be Swift storage, which the
    // debug build's check of a whole-array copy refuses.)
    let top = screens.first()?.frame().size.height;
    Some(
        (0..screens.len())
            .filter_map(|i| screens.get(i))
            .map(|s| {
                let v = s.visibleFrame();
                Screen { x: v.origin.x as f32, y: (top - (v.origin.y + v.size.height)) as f32, w: v.size.width as f32, h: v.size.height as f32 }
            })
            .collect(),
    )
}

#[cfg(not(target_os = "macos"))]
pub fn list() -> Option<Vec<Screen>> {
    None
}
