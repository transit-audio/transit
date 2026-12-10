//! The edge between the track headers and the timeline (#516): drag it to resize the header
//! column, double-click it to reset. A 6-point hit band from the ruler's top to the bottom, on the
//! headers' side of the edge (the timeline's first points are a clip's start-trim zone; the
//! header's own controls end 6 or more before its edge); at rest
//! nothing marks it (the two grounds show the edge); on hover and while dragging a 2-point `signal`
//! line runs down it with the horizontal-resize cursor, the look of a lane's height handle. The
//! headers reflow live. The width is per machine view state (`UiState::header_width`, in
//! `ui.json`), never in the session.

use super::*;
use crate::tokens::track_header as th;

/// The header column's width as drawn: `w` kept within the column's range (a value that is not a
/// number reads as the default).
pub(crate) fn clamp(w: f32) -> f32 {
    if w.is_finite() { w.clamp(th::WIDTH_MIN, th::WIDTH_MAX) } else { th::WIDTH_DEFAULT }
}

/// Reads `header_width` from `ui.json` within the column's range: a width stored by an older build
/// below the minimum loads as the minimum.
pub(crate) fn deserialize_width<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    <f32 as serde::Deserialize>::deserialize(d).map(clamp)
}

/// The edge of the column `hw` wide at the left of `full`: its band and its gestures; where its
/// line goes while it is hovered or dragged (`layout.header_edge_line`, painted by [`paint`]).
pub(super) fn interact(app: &mut StudioApp, ui: &mut Ui, full: Rect, hw: f32, layout: &mut Layout) {
    let x = full.min.x + hw;
    let band = Rect::from_min_max(pos2(x - th::EDGE_HIT, full.min.y), pos2(x, full.max.y));
    let resp = ui.interact(band, ui.id().with("header_edge"), Sense::click_and_drag());
    crate::help::hover(ui, &resp, crate::help::Id::ArrangeHeaderWidth);
    let resp = resp.on_hover_text("Drag to resize the track headers; double-click to reset");
    if resp.drag_started() {
        app.arrange.edge_drag = Some(hw);
    }
    if resp.dragged()
        && let Some(start) = app.arrange.edge_drag
    {
        let dx = ui.input(|i| i.pointer.press_origin().zip(i.pointer.latest_pos()).map_or(0.0, |(a, b)| b.x - a.x));
        app.ui.header_width = clamp(start + dx);
    }
    if resp.drag_stopped() {
        app.arrange.edge_drag = None;
    }
    if crate::widgets::reset_click(&resp) {
        app.arrange.edge_drag = None;
        app.ui.header_width = th::WIDTH_DEFAULT;
    }
    let hot = resp.hovered() || resp.dragged();
    if hot {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        let line = Rect::from_min_max(pos2(x - th::EDGE_LINE / 2.0, full.min.y), pos2(x + th::EDGE_LINE / 2.0, full.max.y));
        layout.header_edge_line = Some(r4(line));
    }
    layout.header_edge = r4(band);
}

/// The edge's 2-point `signal` line while it is hovered or dragged, over everything beside it.
pub(super) fn paint(ui: &Ui, full: Rect, layout: &Layout) {
    if let Some(line) = layout.header_edge_line {
        ui.painter().with_clip_rect(full).rect_filled(Rect::from_min_max(pos2(line[0], line[1]), pos2(line[2], line[3])), 0.0, TOKENS.accent);
    }
}
