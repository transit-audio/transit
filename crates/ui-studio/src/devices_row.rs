//! The device row of the Devices pane (moved from `devices.rs`): the pane's height, the row of
//! cards right of the track tab (the MIDI effects group, a rack's card, the instrument, the
//! inserts, "+", the sends), the drag that reorders the inserts and its drop math.
//!
//! The row scrolls sideways when it is wider than the lane (ADR 0057 14.7, decided by the
//! maintainer on 2026-12-02): a horizontal wheel or trackpad gesture and Shift and the wheel
//! anywhere over the row, over any control included; a plain vertical wheel too, except over a
//! control that takes the wheel itself (a send's level and pan readouts keep adjusting their value)
//! or a part that scrolls vertically itself (none in the row yet);
//! a floating scroll bar in the pane's lower padding while the row overflows; and, while a device
//! is dragged by its title, near the lane's edge. The device just added, moved or copied, or
//! whose editor was opened from its card, is scrolled into view by the least movement that shows
//! it whole ([`reveal_offset`]). Cards outside the lane are neither drawn nor hit-tested. The
//! offset is per track, view state in memory (`MixerState::device_scroll`), not in the session.

use crate::StudioApp;
use crate::arrange::r4;
use crate::devices::{add_device_menu, card};
use crate::icons::Icon;
use crate::mixer::{DeviceCard, DevicesLayout};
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

/// The gap between two items of the row; the arrow between two devices sits in its middle.
const GAP: f32 = 14.0;
/// The "+" button's width.
const ADD_W: f32 = 40.0;
/// The gap before the sends.
const SENDS_GAP: f32 = 24.0;
/// A column of the sends section.
const SENDS_COL_W: f32 = 230.0;
const SENDS_ROW_H: f32 = 18.0;
/// While a device is dragged, the row scrolls with the pointer this close to the lane's edge
/// (and past it), by up to this much per frame (the arrangement's marquee uses the same).
const EDGE: f32 = 24.0;
const MAX_STEP: f32 = 24.0;

/// A card the row scrolls into view once it is laid out: the device just added, moved or copied,
/// or whose editor was opened from its card (ADR 0057 14.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reveal {
    /// The instrument card.
    Instrument,
    /// The insert with this `Insert.uid`, wherever it now is.
    Insert(u64),
    /// The MIDI effects group.
    MidiFx,
}

/// The scroll offset that shows the item at `x0` (row coordinates) of width `w` whole in a view of
/// `view` scrolled to `scroll`, by the least movement: unchanged when it is already whole, else its
/// left or right edge at the view's edge; its left edge when it is wider than the view.
pub(crate) fn reveal_offset(scroll: f32, x0: f32, w: f32, view: f32) -> f32 {
    if w >= view || x0 < scroll {
        x0
    } else if x0 + w > scroll + view {
        x0 + w - view
    } else {
        scroll
    }
}

/// The sends section's rows per column in `lane`.
fn sends_per_col(lane: Rect) -> usize {
    (((lane.max.y - (lane.min.y + 16.0)) / SENDS_ROW_H).floor() as usize).max(1)
}

/// The sends section's width in `lane`: its rows (the sends, then "+ Send" while a slot is free)
/// in columns.
fn sends_width(t: &transit_model::Track, lane: Rect) -> f32 {
    let used = t.mixer.sends.iter().flatten().count();
    let rows = used + usize::from(used < t.mixer.sends.len());
    let cols = rows.div_ceil(sends_per_col(lane)).max(1);
    cols as f32 * (SENDS_COL_W + 10.0) - 10.0
}

/// What the row holds, left to right, after the track tab.
enum Item {
    MidiFx,
    Rack,
    /// The instrument (`None`) or the insert in that slot.
    Card(Option<usize>),
}

impl StudioApp {
    /// Forgets every track's Devices row offset and a pending reveal: track ids belong to the
    /// session, so a replaced session starts with its rows unscrolled.
    pub(crate) fn reset_device_row_view(&mut self) {
        self.mixer.device_scroll.clear();
        self.mixer.device_reveal = None;
    }

    /// Asks the Devices row to scroll `what` on track `t` into view the next time it is laid out.
    pub(crate) fn reveal_device(&mut self, t: TrackId, what: Reveal) {
        self.mixer.device_reveal = Some((t, what));
    }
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
    // Track tab on the left: color and name. It stays put while the row scrolls.
    let tab = Rect::from_min_max(area.min, pos2(area.min.x + 120.0, area.max.y));
    p.rect_filled(tab, 0.0, TOKENS.panel_raised);
    p.rect_filled(Rect::from_min_size(tab.min, vec2(5.0, tab.height())), 0.0, theme::rgb(t.color));
    p.with_clip_rect(tab).text(pos2(tab.min.x + 12.0, tab.min.y + 16.0), Align2::LEFT_CENTER, &t.name, FontId::proportional(13.0), TOKENS.text);
    let used = t.mixer.inserts.iter().filter(|i| i.is_some()).count();
    let lane = Rect::from_min_max(pos2(tab.max.x + 8.0, area.min.y + LANE_PAD), pos2(area.max.x - 8.0, area.max.y - LANE_PAD));
    layout.lane = r4(lane);
    // Everything in the row is drawn and hit-tested through this child, clipped to the lane: a
    // widget partly scrolled under the track tab or past the right edge keeps its geometry and is
    // cropped, in paint and in input alike (egui intersects every widget's hit rect with its Ui's
    // clip). The track tab, the scroll bar in the padding and the wheel use the pane's own Ui.
    let mut row_ui = ui.new_child(egui::UiBuilder::new().max_rect(area).id_salt(("devices_row", tid.0)));
    row_ui.set_clip_rect(lane.intersect(ui.clip_rect()));
    // The track tab with the gap after it, and the gap at the right end, take the pointer
    // themselves (and do nothing with it), so egui's touch tolerance never hands a click or drag
    // just outside the lane to a widget cut by the lane's edge.
    for (k, side) in [Rect::from_min_max(area.min, pos2(lane.min.x, area.max.y)), Rect::from_min_max(pos2(lane.max.x, area.min.y), area.max)]
        .into_iter()
        .enumerate()
    {
        // Pointer only: `Sense::click_and_drag()` is also focusable, which would add Tab stops.
        let _ = ui.interact(side, ui.id().with(("devices_row_edge", tid.0, k)), Sense::CLICK | Sense::DRAG);
    }
    // A deleted track's offset is dropped (whenever the pane draws a focused track).
    let live: std::collections::HashSet<TrackId> = s.tracks.iter().map(|x| x.id).collect();
    app.mixer.device_scroll.retain(|id, _| live.contains(id));
    // The row's items, left to right: MIDI effects first, in their own group, then a rack's own
    // card (its macros and its members' zones, ADR 0034) or the instrument (an instrument track's
    // comes first, even when it has none yet: "Choose…"), then the inserts (#201, ADR 0036).
    let mut items: Vec<(Item, egui::Vec2)> = Vec::new();
    if crate::midi_fx_panel::shows(t) {
        let h = crate::midi_fx_panel::card_height(&app.ui.midi_fx_sections, t).max(STOCK_H);
        items.push((Item::MidiFx, vec2(crate::midi_fx_panel::CARD_W, h)));
    }
    if t.is_rack() {
        items.push((Item::Rack, vec2(crate::rack_panel::CARD_W, crate::rack_panel::card_height(&s, t))));
    }
    if t.kind == TrackKind::Instrument {
        items.push((Item::Card(None), card_size(None, t.instrument.as_ref())));
    }
    for (slot, ins) in t.mixer.inserts.iter().enumerate() {
        if let Some(i) = ins {
            items.push((Item::Card(Some(slot)), card_size(Some(slot), Some(i))));
        }
    }
    let sends = crate::mixer::takes_sends(t.kind).then(|| sends_width(t, lane));
    // The row scrolls sideways when it is wider than the lane (ADR 0057 14.7): the offset is per
    // track, view state in memory.
    let content_w = items.iter().map(|(_, size)| size.x + GAP).sum::<f32>() + ADD_W + sends.map_or(0.0, |w| SENDS_GAP + w);
    let max = (content_w - lane.width()).max(0.0);
    let mut scroll = app.mixer.device_scroll.get(&tid).copied().unwrap_or(0.0);
    if let Some((rt, what)) = app.mixer.device_reveal {
        if rt != tid {
            app.mixer.device_reveal = None;
        } else {
            let mut x0 = 0.0;
            for (item, size) in &items {
                let hit = match (item, what) {
                    (Item::MidiFx, Reveal::MidiFx) | (Item::Card(None), Reveal::Instrument) => true,
                    (Item::Card(Some(slot)), Reveal::Insert(uid)) => t.mixer.inserts[*slot].as_ref().is_some_and(|i| i.uid.get() == uid),
                    _ => false,
                };
                if hit {
                    scroll = reveal_offset(scroll, x0, size.x, lane.width());
                    app.mixer.device_reveal = None;
                    break;
                }
                x0 += size.x + GAP;
            }
        }
    }
    let scroll = scroll.clamp(0.0, max);
    app.mixer.device_scroll.insert(tid, scroll);
    layout.scroll = scroll;
    layout.content_width = content_w;
    let pc = p.with_clip_rect(lane);
    let mut x = lane.min.x - scroll;
    for (item, size) in items {
        let r = Rect::from_min_size(pos2(x, lane.min.y), size);
        // A card outside the lane is neither drawn nor hit-tested (ADR 0057 14.7).
        let shown = r.intersects(lane);
        match item {
            Item::MidiFx if shown => layout.midi_fx = Some(crate::midi_fx_panel::card(app, &mut row_ui, &p, lane, t, r, &mut layout.menu)),
            Item::MidiFx => layout.midi_fx = Some(crate::midi_fx_panel::MidiFxLayout { rect: r4(r), ..Default::default() }),
            Item::Rack if shown => layout.rack = Some(crate::rack_panel::card(app, &mut row_ui, &p, lane, t, r)),
            Item::Rack => layout.rack = Some(crate::rack_panel::RackLayout { rect: r4(r), ..Default::default() }),
            Item::Card(slot) if shown => {
                let ins = slot.map_or(t.instrument.as_ref(), |k| t.mixer.inserts[k].as_ref());
                let mut c = card(app, &mut row_ui, &p, lane, tid, slot, ins, r, &mut layout.menu);
                c.visible = true;
                layout.cards.push(c);
            }
            Item::Card(slot) => {
                let ins = slot.map_or(t.instrument.as_ref(), |k| t.mixer.inserts[k].as_ref());
                let plugin = ins.map(|i| i.plugin.clone()).unwrap_or_default();
                let name = if plugin.is_empty() { String::new() } else { app.plugin_name(&plugin, slot.is_none()) };
                let bypass = ins.is_some_and(|i| i.bypass);
                layout.cards.push(DeviceCard { slot, plugin, name, bypass, rect: r4(r), ..DeviceCard::default() });
            }
        }
        // An arrow between devices: the signal flows left to right.
        crate::icons::paint(&pc, pos2(r.max.x + GAP / 2.0, r.center().y), Icon::ChevronRight, 14.0, TOKENS.text_dim);
        x += size.x + GAP;
    }
    drag_devices(app, ui, &p, lane, tid, &mut layout);
    crate::hardware_ui::picker(app, ui.ctx());
    // "+": add a device.
    let add = Rect::from_min_size(pos2(x, lane.min.y), vec2(ADD_W, lane.height()));
    layout.add = r4(add);
    if add.intersects(lane) {
        let full = used >= t.mixer.inserts.len();
        let resp = row_ui.interact(add.intersect(lane), row_ui.id().with(("add_device", tid.0)), Sense::click());
        crate::help::hover(&row_ui, &resp, crate::help::Id::DeviceChainAdd);
        pc.rect_filled(add, crate::theme::RADIUS, if resp.hovered() && !full { TOKENS.button_hover } else { TOKENS.button });
        crate::icons::paint(&pc, add.center(), Icon::Plus, 20.0, if full { TOKENS.text_dim } else { TOKENS.text });
        let resp = resp.on_hover_text(if full { "All ten device slots are in use" } else { "Add an effect" });
        if !full {
            add_device_menu(app, &resp, tid, &mut layout.menu);
        }
    }
    // Sends of the focused track, after the chain.
    if let Some(w) = sends {
        let sx = add.max.x + SENDS_GAP;
        if sx < lane.max.x && sx + w > lane.min.x {
            // The sends' controls give a horizontal or Shift wheel to the row (decided 2026-12-02).
            app.mixer.in_devices_row = true;
            sends_section(app, &mut row_ui, &p, &s, t, sx, lane, &mut layout);
            app.mixer.in_devices_row = false;
        } else if app
            .mixer
            .edit
            .as_ref()
            .is_some_and(|e| e.salt == 1 && matches!(e.target, crate::fine::Target::Send(x, _) | crate::fine::Target::SendPan(x, _) if x == tid))
        {
            // A send value being typed whose section scrolled wholly out of view stops taking
            // keys: the edit is cancelled, as an edited readout scrolled out of its clip is.
            app.mixer.edit = None;
        }
    }
    // The scroll bar in the pane's lower padding, while the row is wider than the lane, and the
    // wheel anywhere over the row (right of the track tab): a horizontal wheel or trackpad
    // gesture or Shift and the wheel always, over any control; a plain vertical wheel unless a
    // control that takes the wheel (a send's level or pan) took it first.
    let band = Rect::from_min_max(pos2(lane.min.x, lane.max.y), pos2(lane.max.x, area.max.y));
    let mut offset = app.mixer.device_scroll.get(&tid).copied().unwrap_or(scroll);
    layout.bar = crate::mixer::scrollbar::h_bar(ui, ui.id().with(("devices_bar", tid.0)), lane, band, content_w, max, &mut offset);
    let row = Rect::from_min_max(pos2(tab.max.x, area.min.y), area.max);
    if max > 0.0
        && app.mixer.device_drag.is_none()
        && ui.input(|i| i.pointer.hover_pos()).is_some_and(|pos| row.contains(pos))
        && ui.rect_contains_pointer(row)
    {
        // egui turns Shift and the wheel into a horizontal delta.
        let d = ui.input(|i| i.smooth_scroll_delta);
        let sideways = d.x.abs() > d.y.abs();
        let d = if sideways { d.x } else { d.y };
        if d.abs() > 0.1 && (sideways || !app.mixer.wheel_taken) {
            offset = (offset - d).clamp(0.0, max);
            app.mixer.wheel_taken = true;
        }
    }
    app.mixer.device_scroll.insert(tid, offset.clamp(0.0, max));
    app.mixer.devices = layout;
}

/// Whether a field drawn at `field` lies wholly outside the Devices lane `lane`.
pub(crate) fn outside_lane(field: Rect, lane: Rect) -> bool {
    !field.intersects(lane)
}

/// The edit session of one typed field in the row (see [`typed_field`]).
#[derive(Clone, Copy, Default)]
struct FieldSession {
    /// The session number, part of the field's widget id.
    n: u64,
    /// The field had the keyboard focus when it was last drawn.
    editing: bool,
    /// The egui pass it was last drawn in.
    drawn: u64,
}

/// THE RULE for every field in the Devices row that can be typed into (ADR 0057 14.7): draw it
/// through this function. In a frame where `field` lies wholly outside the lane the field is not
/// instantiated, so egui drops its keyboard focus and never applies its text; and an edit in
/// progress that was not drawn in the previous pass (hidden, or its card scrolled out) has ended:
/// `discard` drops the draft the field's own code keeps (an app-side draft), and the field's widget
/// id moves to a new session. The new id matters for egui's `DragValue`: it keeps its typed text
/// in a private per-id edit state, which it commits when the widget is drawn again within two
/// passes of losing the focus and otherwise keeps for the next edit, and that state cannot be
/// removed from outside egui; under a new id the old text can never be applied. A field partly in
/// the lane is drawn and keeps working. `key` is the field's stable id (also the key of its
/// session); `draw` draws the field into a child Ui whose rect is `field`. Nothing here reads the
/// global focus, other panes or the frame's input.
pub(crate) fn typed_field(
    ui: &mut Ui,
    key: egui::Id,
    field: Rect,
    lane: Rect,
    discard: impl FnOnce(&mut Ui),
    draw: impl FnOnce(&mut Ui) -> egui::Response,
) -> Option<egui::Response> {
    let pass = ui.ctx().cumulative_pass_nr();
    let mut s = ui.data(|d| d.get_temp::<FieldSession>(key)).unwrap_or_default();
    let hidden = outside_lane(field, lane);
    if s.editing && (hidden || s.drawn + 1 != pass) {
        s.n += 1;
        s.editing = false;
        discard(ui);
    }
    let out = if hidden {
        None
    } else {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(field).id_salt((key, s.n)));
        let r = draw(&mut child);
        s.editing = r.has_focus();
        s.drawn = pass;
        Some(r)
    };
    ui.data_mut(|d| d.insert_temp(key, s));
    out
}

/// The device drag in progress, if any: the drop indicator while the pointer moves, the row
/// scrolling while the pointer is near the lane's edge, and on release one `mix.insert_move` (or
/// `mix.insert_copy` with Alt held) unless the drop changes nothing. The drop math reads the
/// cards' scrolled centers, those scrolled out of the lane included.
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
        if let Some(to) = target
            && app.reorder_device(tid, d.slot, to, alt).is_ok()
            && let Some(uid) = app.engine.session().track(tid).and_then(|t| t.mixer.inserts.get(to).cloned().flatten()).map(|i| i.uid.get())
        {
            app.reveal_device(tid, Reveal::Insert(uid));
        }
        return;
    }
    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    // Near the lane's edge (or past it) the row scrolls toward the pointer.
    let step = |over: f32| (over / EDGE * MAX_STEP).clamp(1.0, MAX_STEP);
    let by = if ptr.x < lane.min.x + EDGE {
        -step(lane.min.x + EDGE - ptr.x)
    } else if ptr.x > lane.max.x - EDGE {
        step(ptr.x - (lane.max.x - EDGE))
    } else {
        0.0
    };
    if by != 0.0 {
        let max = (layout.content_width - lane.width()).max(0.0);
        let now = app.mixer.device_scroll.get(&tid).copied().unwrap_or(0.0);
        let next = (now + by).clamp(0.0, max);
        // Only a moving row asks for the next frame: not at its end, not when it fits.
        if next != now {
            app.mixer.device_scroll.insert(tid, next);
            ui.ctx().request_repaint();
            #[cfg(test)]
            {
                app.mixer.edge_repaints += 1;
            }
        }
    }
    if target.is_some() {
        let x = match inserts.get(pos) {
            Some((_, r)) => r.min.x - GAP / 2.0,
            None => inserts.last().map_or(lane.min.x, |(_, r)| r.max.x + GAP / 2.0),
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
    let pc = p.with_clip_rect(lane);
    pc.text(pos2(x, lane.min.y + 6.0), Align2::LEFT_CENTER, "Sends", FontId::proportional(10.5), TOKENS.text_dim);
    let top = lane.min.y + 16.0;
    let per_col = sends_per_col(lane);
    let at = |i: usize| {
        Rect::from_min_size(
            pos2(x + (i / per_col) as f32 * (SENDS_COL_W + 10.0), top + (i % per_col) as f32 * SENDS_ROW_H),
            vec2(SENDS_COL_W, SENDS_ROW_H - 2.0),
        )
    };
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
