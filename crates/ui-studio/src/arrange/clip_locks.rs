//! Locking clips from the arrangement (#841): the clip menu's lock rows and the lock glyph in a
//! locked clip's name strip.
//!
//! The rows act on the selected clips through the engine's `clip.time_lock` and `clip.edit_lock`,
//! one undo step each. Each row reads Unlock only while every selected clip carries that lock:
//! the engine's toggle unlocks a selection only when all of it is locked and otherwise locks all
//! of it, so a mixed selection reads Lock and the row locks every selected clip.

use super::*;
use crate::tokens::clip_lock as cl;

/// The two locks, as the menu names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lock {
    /// `time_locked`: the clip keeps its place in the timeline.
    Position,
    /// `edit_locked`: the clip's content, place and playback are protected.
    Editing,
}

impl Lock {
    fn command(self) -> &'static str {
        match self {
            Lock::Position => "clip.time_lock",
            Lock::Editing => "clip.edit_lock",
        }
    }

    fn held(self, c: &Clip) -> bool {
        match self {
            Lock::Position => c.time_locked,
            Lock::Editing => c.edit_locked,
        }
    }

    /// The row's two labels: (lock, unlock).
    fn labels(self) -> [&'static str; 2] {
        match self {
            Lock::Position => ["Lock Position", "Unlock Position"],
            Lock::Editing => ["Lock Editing", "Unlock Editing"],
        }
    }

    /// The row's label for the selection in `s`: Unlock only while every selected clip holds the
    /// lock (the engine's toggle then unlocks them all), else Lock.
    pub(crate) fn label(self, s: &Session) -> &'static str {
        let ids = &s.edit.selected_clips;
        let all = !ids.is_empty() && ids.iter().all(|id| s.find_clip(*id).is_some_and(|(_, c)| self.held(c)));
        self.labels()[usize::from(all)]
    }
}

/// The clip menu's lock rows, for the selected clips. Each row is recorded in the arrangement's
/// menu list under its label as drawn.
pub(super) fn menu_rows(app: &mut StudioApp, ui: &mut Ui) {
    for lock in [Lock::Position, Lock::Editing] {
        let label = lock.label(app.engine.session());
        let b = ui.add(crate::chrome::MenuRow::new(label));
        app.arrange.menu.retain(|m| !lock.labels().contains(&m.label.as_str()));
        app.arrange.menu.push(crate::mixer::MenuItem::at(ui, label.into(), String::new(), b.rect));
        if b.clicked() {
            let _ = app.run(lock.command(), json!({}));
            ui.close();
        }
    }
}

/// The hover text of a clip's lock glyph, or `None` for a clip that holds neither lock.
pub(crate) fn tip(c: &Clip) -> Option<&'static str> {
    match (c.time_locked, c.edit_locked) {
        (false, false) => None,
        (true, false) => Some("Position locked"),
        (false, true) => Some("Editing locked"),
        (true, true) => Some("Position and editing locked"),
    }
}

/// A locked clip's glyph as drawn: the clip, the glyph's rect and its hover text.
#[derive(Debug, Clone, serde::Serialize)]
pub struct LockGlyph {
    pub clip: u64,
    pub rect: R4,
    pub tip: &'static str,
}

/// Where a locked clip's glyph goes in its name strip, given where the name would start and
/// where its room ends: at the name's start, the name moved past it. `None` (the glyph yields,
/// the name keeps the strip) when the name would keep less than `clipLock.nameFloor` after it,
/// or the strip is too short for it.
pub(super) fn glyph_rect(name_x: f32, name_end: f32, strip: Rect) -> Option<Rect> {
    let size = cl::SIZE.min(strip.height() - 2.0);
    if size < cl::SIZE * 0.6 || name_end - (name_x + size + cl::GAP) < cl::NAME_FLOOR {
        return None;
    }
    Some(Rect::from_center_size(pos2(name_x + size / 2.0, strip.center().y), vec2(size, size)))
}

/// Paints the glyph in `r` in the name's `ink`.
pub(super) fn paint(p: &egui::Painter, r: Rect, ink: Color32) {
    crate::icons::paint(p, r.center(), crate::icons::Icon::Lock, r.width(), ink);
}

/// The name's start after a glyph drawn at `r`.
pub(super) fn name_after(r: Rect) -> f32 {
    r.max.x + cl::GAP
}
