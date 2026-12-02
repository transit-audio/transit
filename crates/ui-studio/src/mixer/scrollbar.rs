//! The chrome's floating scroll bar, shared by every scrolling region of the mixer: the overflow
//! sections' rows (vertical, `overflow.rs`) and the strips lane (horizontal, `strip.rs`). The
//! rule (`docs/design/language`, Application chrome, Scroll bars): at rest a 4 px `ink.ghost`
//! handle, on hover 8 px `ink.arrow` on a `surface.panel` track, `text.faint` while dragged;
//! inset 2, handle at least 24, round ends. This file holds the axis-independent parts: the
//! handle's length, its place along the track, the drag's conversion back to a scroll offset, the
//! ink and the paint.

use super::*;
use crate::tokens::chrome;

/// The track length along the scroll axis and the handle's length in it, for a view of
/// `view_len` showing that share of `content` (at least the chrome's minimum handle).
pub(crate) fn handle_len(view_len: f32, content: f32) -> (f32, f32) {
    let track = view_len - 2.0 * chrome::SCROLL_INSET;
    let handle = (track * view_len / content.max(1.0)).clamp(chrome::SCROLL_MIN_HANDLE.min(track), track);
    (track, handle)
}

/// Where the handle starts along the scroll axis, from the view's start, for `offset` of `max`.
pub(crate) fn handle_start(track: f32, handle: f32, offset: f32, max: f32) -> f32 {
    chrome::SCROLL_INSET + if max > 0.0 { (track - handle) * offset / max } else { 0.0 }
}

/// The scroll offset after the handle is dragged `delta` along the axis.
pub(crate) fn dragged_offset(offset: f32, delta: f32, max: f32, track: f32, handle: f32) -> f32 {
    (offset + delta * max / (track - handle).max(1.0)).clamp(0.0, max)
}

/// The handle's thickness: wide on hover or drag, thin at rest.
pub(crate) fn thickness(hovered: bool, dragging: bool) -> f32 {
    if hovered || dragging { chrome::SCROLL_HOVER } else { chrome::SCROLL_REST }
}

/// The handle's ink.
pub(crate) fn ink(hovered: bool, dragging: bool) -> Color32 {
    if dragging {
        TOKENS.text_faint
    } else if hovered {
        TOKENS.ink_arrow
    } else {
        TOKENS.ink_ghost
    }
}

/// Paints the hover track (when `track` is given) and the handle, round ended.
pub(crate) fn paint(p: &egui::Painter, track: Option<Rect>, thumb: Rect, color: Color32) {
    let rad = chrome::SCROLL_HOVER / 2.0;
    if let Some(track) = track {
        p.rect_filled(track, rad, TOKENS.surface_panel);
    }
    p.rect_filled(thumb, rad, color);
}

/// The strips lane's horizontal bar as last drawn (`ui.inspect mixer`, tests).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct LaneBar {
    /// The strip along the lane's bottom edge the handle travels in and is dragged from.
    pub track: R4,
    pub thumb: R4,
    pub thumb_width: f32,
    #[serde(skip)]
    pub thumb_color: Color32,
}

/// The lane's bar, hit and painted; moves `hscroll` while the handle is dragged. `None` while the
/// strips fit (`max` is 0). `lane` is the scrolling lane alone: the pinned main bus and
/// "+ FX Channel" lie outside it, so they are outside the track.
pub(super) fn lane_bar(app: &mut StudioApp, ui: &mut Ui, lane: Rect, content_w: f32, max: f32) -> Option<LaneBar> {
    let band = Rect::from_min_max(pos2(lane.min.x, lane.max.y - chrome::SCROLL_HOVER), lane.max);
    let mut offset = app.mixer.hscroll;
    let bar = h_bar(ui, ui.id().with("lane_bar"), lane, band, content_w, max, &mut offset);
    app.mixer.hscroll = offset;
    bar
}

/// A horizontal floating bar for a view spanning `view`'s x range that shows `content_w` with
/// `max` to scroll: the handle travels in `band` (along its bottom edge) and is dragged from it,
/// moving `offset`. Hit and painted; `None` while the content fits (`max` is 0). Shared by the
/// mixer's strips lane and the Devices row.
pub(crate) fn h_bar(ui: &mut Ui, id: egui::Id, view: Rect, band: Rect, content_w: f32, max: f32, offset: &mut f32) -> Option<LaneBar> {
    if max <= 0.0 {
        return None;
    }
    let resp = ui.interact(band, id, Sense::drag());
    let (track, handle) = handle_len(view.width(), content_w);
    if resp.dragged() {
        *offset = dragged_offset(*offset, resp.drag_delta().x, max, track, handle);
    }
    let (hovered, dragging) = (resp.hovered() || resp.dragged(), resp.dragged());
    let left = view.min.x + handle_start(track, handle, *offset, max);
    let width = thickness(hovered, dragging);
    let thumb = Rect::from_min_max(pos2(left, band.max.y - width), pos2(left + handle, band.max.y));
    let color = ink(hovered, dragging);
    paint(&ui.painter().with_clip_rect(band), hovered.then_some(band), thumb, color);
    Some(LaneBar { track: r4(band), thumb: r4(thumb), thumb_width: width, thumb_color: color })
}
