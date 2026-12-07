//! Two type roles side by side on one line (a label and its count, a number and its name, a "P"
//! and a send's name), set by their caps and not by their line boxes.
//!
//! Each role's line box is its own height (Sans 11 is 14.3 points, Mono 10 is 13), so anchoring
//! each text `LEFT_CENTER` puts the two baselines at two different offsets and leaves both
//! fractional. The rule (`docs/design/language`, Type): the caps of both texts share the line's
//! vertical center, and every baseline and start sits on a whole device pixel. This module is
//! that placement; callers keep their own horizontal layout and pass the starts they want.

use crate::tokens::TypeRole;
use egui::{Color32, Painter, Pos2, Rect, pos2};
use std::sync::Arc;

/// Cap height of IBM Plex Sans and Mono, in ems (their `OS/2` `sCapHeight`, 698 of 1000).
pub const PLEX_CAP_HEIGHT: f32 = 0.698;

/// `v` rounded to a whole device pixel at `ppp` pixels per point.
#[must_use]
pub fn snap(ppp: f32, v: f32) -> f32 {
    (v * ppp).round() / ppp
}

/// The baselines of two roles whose caps share the vertical center `center_y`: `first`'s caps
/// are centered there and `second`'s baseline sits half the size difference of the caps higher
/// (lower when `second` is the larger). Both are on whole device pixels at `ppp`.
#[must_use]
pub fn pair_baselines(ppp: f32, center_y: f32, first: &TypeRole, second: &TypeRole) -> (f32, f32) {
    let first_base = snap(ppp, center_y + PLEX_CAP_HEIGHT * first.size / 2.0);
    let second_base = snap(ppp, first_base - PLEX_CAP_HEIGHT * (first.size - second.size) / 2.0);
    (first_base, second_base)
}

/// Paints `galley` with its first baseline on `base` and its left edge at `x`, and returns the
/// rect it takes. The caller snaps `x` (the starts are where each layout wants them).
pub fn paint_at_baseline(p: &Painter, galley: Arc<egui::Galley>, x: f32, base: f32, ink: Color32) -> Rect {
    let up = galley.rows.first().map_or(0.0, |row| row.pos.y + row.row.glyphs.first().map_or(0.0, |glyph| glyph.pos.y));
    let at: Pos2 = pos2(x, base - up);
    let rect = Rect::from_min_size(at, galley.size());
    p.galley(at, galley, ink);
    rect
}

/// `text` in `role` on one line, its first baseline on `base` and its left edge at `x` snapped
/// to a whole pixel; returns the rect it takes.
pub fn role_text_at_baseline(p: &Painter, role: &TypeRole, text: &str, ink: Color32, x: f32, base: f32) -> Rect {
    let galley = p.layout_job(role.job(p.ctx(), text, ink));
    paint_at_baseline(p, galley, snap(p.ctx().pixels_per_point(), x), base, ink)
}
