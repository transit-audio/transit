//! The device row of the Devices pane (moved from `devices.rs`): the pane's height, the row of
//! cards right of the track tab (the MIDI effects group, a rack's card, the instrument, the
//! inserts, "+", the sends), the drag that reorders the inserts and its drop math.

use crate::StudioApp;
use crate::arrange::r4;
use crate::devices::{add_device_menu, card};
use crate::icons::Icon;
use crate::mixer::DevicesLayout;
use crate::theme::{self, TOKENS};
use egui::{Align2, FontId, Rect, Sense, Stroke, Ui, pos2, vec2};
use transit_model::{Insert, TrackId, TrackKind};

/// Height of the device pane.
pub const PANE_H: f32 = 132.0;
/// The padding above and below the cards in the pane.
const LANE_PAD: f32 = 8.0;
/// A stock card's height: the pane of old, less its padding.
const STOCK_H: f32 = PANE_H - 2.0 * LANE_PAD;
const CARD_W: f32 = 168.0;

/// A device being dragged by its title: the insert slot it started in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DeviceDrag {
    pub track: TrackId,
    pub slot: usize,
}

/// Where a pointer at `x` would drop among the occupied devices: the number of cards (given by
/// their center x, left to right) whose center is left of `x`. 0 is before the first, `len` after
/// the last.
pub(crate) fn drop_pos(centers: &[f32], x: f32) -> usize {
    centers.iter().filter(|c| x > **c).count()
}

/// The `to` slot for dropping the device in `from` at position `pos` (see [`drop_pos`]) of the
/// occupied slots `occ` (ascending), or `None` when the drop changes nothing or is not possible.
/// A move lands so the chain order is exactly "everything else, with the device at `pos`" and
/// never opens a gap; dropping right before or after itself is a no-op. A copy lands before the
/// device at `pos` (that one and the rest shift up), or right after the last device; dropping a
/// copy beside its original puts it right after the original. `slots` is the number of slots.
pub(crate) fn drop_target(occ: &[usize], from: usize, pos: usize, copy: bool, slots: usize) -> Option<usize> {
    let rank = occ.iter().position(|s| *s == from)?;
    let pos = pos.min(occ.len());
    if copy {
        let to = match occ.get(pos) {
            Some(s) => *s,
            None => occ.last().map_or(0, |s| s + 1),
        };
        let to = if to == from { from + 1 } else { to };
        return (to < slots).then_some(to);
    }
    if pos == rank || pos == rank + 1 {
        None
    } else if pos < rank {
        occ.get(pos).copied()
    } else {
        occ.get(pos - 1).copied()
    }
}

/// The size a card asks for: the External Instrument's (`external_instrument::CARD_W`/`CARD_H`) has
/// the rows it needs; every other card keeps the stock size.
fn card_size(slot: Option<usize>, ins: Option<&Insert>) -> egui::Vec2 {
    if slot.is_none() && ins.and_then(Insert::external_instrument).is_some() {
        vec2(crate::external_instrument::CARD_W, crate::external_instrument::CARD_H)
    } else {
        vec2(CARD_W, STOCK_H)
    }
}

/// The height of the Devices pane for the focused track: its tallest card (the stock height at
/// least) and the padding. Read before the pane is laid out, so the row follows the cards at once.
pub(crate) fn pane_height(app: &StudioApp) -> f32 {
    let Some(t) = app.focus_track().and_then(|id| app.engine.session().track(id)) else { return PANE_H };
    let instrument = (t.kind == TrackKind::Instrument).then(|| card_size(None, t.instrument.as_ref()).y);
    let midi_fx = crate::midi_fx_panel::shows(t).then(|| crate::midi_fx_panel::card_height(&app.ui.midi_fx_sections, t));
    let rack = t.is_rack().then(|| crate::rack_panel::card_height(app.engine.session(), t));
    let inserts = t.mixer.inserts.iter().flatten().map(|i| card_size(Some(0), Some(i)).y);
    instrument.into_iter().chain(midi_fx).chain(rack).chain(inserts).fold(STOCK_H, f32::max) + 2.0 * LANE_PAD
}

pub fn chain(app: &mut StudioApp, ui: &mut Ui) {
    let area = ui.max_rect();
    let p = ui.painter().clone();
    p.line_segment([area.left_top(), area.right_top()], Stroke::new(1.0, TOKENS.line));
    let mut layout = DevicesLayout { visible: true, area: r4(area), menu: std::mem::take(&mut app.mixer.devices.menu), ..DevicesLayout::default() };
    let Some(tid) = app.focus_track() else {
        p.text(area.center(), Align2::CENTER_CENTER, "Click a track to see its devices", FontId::proportional(12.0), TOKENS.text_dim);
        app.mixer.devices = layout;
        return;
    };
    let s = app.engine.session_arc();
    let Some(t) = s.track(tid) else { return };
    layout.track = Some(tid.0);
    // Track tab on the left: color and name.
    let tab = Rect::from_min_max(area.min, pos2(area.min.x + 120.0, area.max.y));
    p.rect_filled(tab, 0.0, TOKENS.panel_raised);
    p.rect_filled(Rect::from_min_size(tab.min, vec2(5.0, tab.height())), 0.0, theme::rgb(t.color));
    p.with_clip_rect(tab).text(pos2(tab.min.x + 12.0, tab.min.y + 16.0), Align2::LEFT_CENTER, &t.name, FontId::proportional(13.0), TOKENS.text);
    let used = t.mixer.inserts.iter().filter(|i| i.is_some()).count();
    let lane = Rect::from_min_max(pos2(tab.max.x + 8.0, area.min.y + 8.0), pos2(area.max.x - 8.0, area.max.y - 8.0));
    let mut x = lane.min.x;
    // MIDI effects come first, in their own group, then a rack's own card (its macros and its
    // members' zones, ADR 0034) or the instrument, then the inserts (#201, ADR 0036).
    if crate::midi_fx_panel::shows(t) {
        let r = Rect::from_min_size(
            pos2(x, lane.min.y),
            vec2(crate::midi_fx_panel::CARD_W, crate::midi_fx_panel::card_height(&app.ui.midi_fx_sections, t).max(STOCK_H)),
        );
        layout.midi_fx = Some(crate::midi_fx_panel::card(app, ui, &p, lane, t, r, &mut layout.menu));
        crate::icons::paint(&p.with_clip_rect(lane), pos2(r.max.x + 7.0, r.center().y), Icon::ChevronRight, 14.0, TOKENS.text_dim);
        x += r.width() + 14.0;
    }
    if t.is_rack() {
        let r = Rect::from_min_size(pos2(x, lane.min.y), vec2(crate::rack_panel::CARD_W, crate::rack_panel::card_height(&s, t)));
        layout.rack = Some(crate::rack_panel::card(app, ui, &p, lane, t, r));
        crate::icons::paint(&p.with_clip_rect(lane), pos2(r.max.x + 7.0, r.center().y), Icon::ChevronRight, 14.0, TOKENS.text_dim);
        x += r.width() + 14.0;
    }
    // An instrument track's instrument comes first, even when it has none yet ("Choose…").
    let mut cards: Vec<(Option<usize>, Option<Insert>)> = Vec::new();
    if t.kind == TrackKind::Instrument {
        cards.push((None, t.instrument.clone()));
    }
    for (slot, ins) in t.mixer.inserts.iter().enumerate() {
        if let Some(i) = ins {
            cards.push((Some(slot), Some(i.clone())));
        }
    }
    for (slot, ins) in cards {
        let size = card_size(slot, ins.as_ref());
        let r = Rect::from_min_size(pos2(x, lane.min.y), size);
        if r.min.x < lane.max.x {
            let c = card(app, ui, &p, lane, tid, slot, ins.as_ref(), r, &mut layout.menu);
            layout.cards.push(c);
        }
        // An arrow between devices: the signal flows left to right.
        let ax = r.max.x + 7.0;
        crate::icons::paint(&p.with_clip_rect(lane), pos2(ax, r.center().y), Icon::ChevronRight, 14.0, TOKENS.text_dim);
        x += size.x + 14.0;
    }
    drag_devices(app, ui, &p, lane, tid, &mut layout);
    crate::hardware_ui::picker(app, ui.ctx());
    // "+": add a device.
    let add = Rect::from_min_size(pos2(x, lane.min.y), vec2(40.0, lane.height()));
    layout.add = r4(add);
    let full = used >= t.mixer.inserts.len();
    let resp = ui.interact(add.intersect(lane), ui.id().with(("add_device", tid.0)), Sense::click());
    crate::help::hover(ui, &resp, crate::help::Id::DeviceChainAdd);
    let pc = p.with_clip_rect(lane);
    pc.rect_filled(add, crate::theme::RADIUS, if resp.hovered() && !full { TOKENS.button_hover } else { TOKENS.button });
    crate::icons::paint(&pc, add.center(), Icon::Plus, 20.0, if full { TOKENS.text_dim } else { TOKENS.text });
    let resp = resp.on_hover_text(if full { "All ten device slots are in use" } else { "Add an effect" });
    if !full {
        add_device_menu(app, &resp, tid, &mut layout.menu);
    }
    // Sends of the focused track, after the chain.
    if crate::mixer::takes_sends(t.kind) {
        let sx = add.max.x + 24.0;
        if sx < lane.max.x {
            sends_section(app, ui, &p, &s, t, sx, lane, &mut layout);
        }
    }
    app.mixer.devices = layout;
}

/// The device drag in progress, if any: the drop indicator while the pointer moves, and on
/// release one `mix.insert_move` (or `mix.insert_copy` with Alt held) unless the drop changes
/// nothing.
fn drag_devices(app: &mut StudioApp, ui: &Ui, p: &egui::Painter, lane: Rect, tid: TrackId, layout: &mut DevicesLayout) {
    let Some(d) = app.mixer.device_drag else { return };
    let inserts: Vec<(usize, Rect)> =
        layout.cards.iter().filter_map(|c| c.slot.map(|s| (s, Rect::from_min_max(pos2(c.rect[0], c.rect[1]), pos2(c.rect[2], c.rect[3]))))).collect();
    let occ: Vec<usize> = inserts.iter().map(|(s, _)| *s).collect();
    if d.track != tid || !occ.contains(&d.slot) {
        app.mixer.device_drag = None;
        return;
    }
    let (ptr, alt, released) = ui.input(|i| (i.pointer.interact_pos().or(i.pointer.latest_pos()), i.modifiers.alt, i.pointer.any_released()));
    let Some(ptr) = ptr else {
        if released {
            app.mixer.device_drag = None;
        }
        return;
    };
    let centers: Vec<f32> = inserts.iter().map(|(_, r)| r.center().x).collect();
    let pos = drop_pos(&centers, ptr.x);
    let slots = app.engine.session().track(tid).map_or(0, |t| t.mixer.inserts.len());
    let target = drop_target(&occ, d.slot, pos, alt, slots);
    if released {
        app.mixer.device_drag = None;
        if let Some(to) = target {
            let _ = app.reorder_device(tid, d.slot, to, alt);
        }
        return;
    }
    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    if target.is_some() {
        let x = match inserts.get(pos) {
            Some((_, r)) => r.min.x - 7.0,
            None => inserts.last().map_or(lane.min.x, |(_, r)| r.max.x + 7.0),
        };
        layout.drop_x = Some(x);
        p.with_clip_rect(lane).line_segment([pos2(x, lane.min.y), pos2(x, lane.max.y)], Stroke::new(3.0, TOKENS.accent));
    }
}

/// The device chain's "Sends" section for the focused track: rows in columns, then "+ Send".
#[allow(clippy::too_many_arguments)]
fn sends_section(
    app: &mut StudioApp,
    ui: &mut Ui,
    p: &egui::Painter,
    s: &transit_model::Session,
    t: &transit_model::Track,
    x: f32,
    lane: Rect,
    layout: &mut DevicesLayout,
) {
    const COL_W: f32 = 230.0;
    const ROW_H: f32 = 18.0;
    let pc = p.with_clip_rect(lane);
    pc.text(pos2(x, lane.min.y + 6.0), Align2::LEFT_CENTER, "Sends", FontId::proportional(10.5), TOKENS.text_dim);
    let top = lane.min.y + 16.0;
    let per_col = (((lane.max.y - top) / ROW_H).floor() as usize).max(1);
    let at =
        |i: usize| Rect::from_min_size(pos2(x + (i / per_col) as f32 * (COL_W + 10.0), top + (i % per_col) as f32 * ROW_H), vec2(COL_W, ROW_H - 2.0));
    let mut i = 0;
    let mut menu = std::mem::take(&mut layout.menu);
    for (slot, snd) in t.mixer.sends.iter().enumerate() {
        let Some(snd) = snd else { continue };
        let row = crate::mixer::send_row(app, ui, s, t, slot, snd, at(i), lane, true, &mut menu);
        layout.sends.push(row);
        i += 1;
    }
    if i < t.mixer.sends.len() {
        layout.add_send = crate::mixer::add_send_row(app, ui, s, t, at(i), lane, &mut menu);
    }
    layout.menu = menu;
}

#[cfg(test)]
mod tests {
    use super::{drop_pos, drop_target};

    #[test]
    fn drop_pos_counts_the_cards_whose_center_is_left_of_the_pointer() {
        let centers = [100.0, 300.0, 500.0];
        assert_eq!(drop_pos(&centers, 10.0), 0, "before the first");
        assert_eq!(drop_pos(&centers, 100.0), 0, "exactly on a center is still before it");
        assert_eq!(drop_pos(&centers, 200.0), 1, "between the first and second");
        assert_eq!(drop_pos(&centers, 450.0), 2);
        assert_eq!(drop_pos(&centers, 900.0), 3, "after the last");
        assert_eq!(drop_pos(&[], 50.0), 0);
    }

    #[test]
    fn a_move_drops_among_the_occupied_devices_and_same_place_is_a_no_op() {
        // Devices in slots 0, 2, 3 (a gap at 1): moving never creates or closes a gap by itself.
        let occ = [0, 2, 3];
        let mv = |from, pos| drop_target(&occ, from, pos, false, 10);
        // The first device: before itself and right after itself change nothing.
        assert_eq!((mv(0, 0), mv(0, 1)), (None, None));
        assert_eq!(mv(0, 2), Some(2), "after the second device");
        assert_eq!(mv(0, 3), Some(3), "after the last: the end of the occupied chain, not slot 9");
        // The last device.
        assert_eq!((mv(3, 2), mv(3, 3)), (None, None));
        assert_eq!(mv(3, 0), Some(0), "before the first");
        assert_eq!(mv(3, 1), Some(2), "between the first and second");
        // The middle one.
        assert_eq!(mv(2, 0), Some(0));
        assert_eq!((mv(2, 1), mv(2, 2)), (None, None));
        assert_eq!(mv(2, 3), Some(3));
        assert_eq!(mv(2, 99), Some(3), "a position past the end clamps to the end");
        assert_eq!(mv(5, 0), None, "not an occupied slot");
    }

    #[test]
    fn a_copy_lands_before_the_device_at_the_position_or_after_the_last() {
        let occ = [0, 1, 2];
        let cp = |from, pos| drop_target(&occ, from, pos, true, 10);
        assert_eq!(cp(2, 0), Some(0), "before the first");
        assert_eq!(cp(2, 1), Some(1), "between");
        assert_eq!(cp(0, 3), Some(3), "after the last");
        assert_eq!(cp(1, 1), Some(2), "beside the original: right after it");
        assert_eq!(cp(1, 2), Some(2));
        assert_eq!(cp(2, 3), Some(3));
        // A full ten-slot chain has no room.
        let full: Vec<usize> = (0..10).collect();
        assert_eq!(drop_target(&full, 0, 10, true, 10), None);
        assert_eq!(drop_target(&full, 9, 9, true, 10), None, "beside the device in the last slot");
    }
}
