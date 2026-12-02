//! Partly visible widgets in the scrolled Devices row (ADR 0057 14.7, K2a round 1): a MIDI effect
//! parameter field, a rack macro knob, an External Instrument field and a send's typed value, each
//! scrolled half under the track tab's margin or past the lane's right edge, keep their geometry
//! and are cropped to the lane in what they paint (read from the frame's shapes and their clip
//! rects) and in the input they take. And the wheel over a send readout: a plain vertical wheel
//! adjusts the send, a horizontal gesture or Shift and the wheel scrolls the row (decided
//! 2026-12-02). Every case at 1.0 and 1.5 pixels per point.

use crate::tests::*;
use egui::{Event, Modifiers};

const SCALES: [f32; 2] = [1.0, 1.5];

struct Pane {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    t: TrackId,
}

impl Pane {
    /// The Devices pane on track `t` of `app` at `ppp`, the row at its left end.
    fn show(mut app: StudioApp, t: TrackId, ppp: f32) -> Self {
        app.ui.show_devices = true;
        app.focus(t);
        let mut p = Pane { app, ctx: egui::Context::default(), time: 0.0, t };
        // The app's first frames set its interface zoom; the scale is set after them.
        p.frames(3);
        p.ctx.set_pixels_per_point(ppp);
        p.frames(4);
        p.app.mixer.device_scroll.insert(t, 0.0);
        p.frames(3);
        assert_eq!(p.ctx.pixels_per_point(), ppp);
        assert!(p.max() > 0.0, "the row overflows");
        p
    }

    fn frames(&mut self, n: usize) {
        frames(&mut self.app, &self.ctx, n, &mut self.time);
    }

    fn shapes(&mut self) -> Vec<egui::epaint::ClippedShape> {
        frame_shapes(&mut self.app, &self.ctx, &mut self.time)
    }

    fn lane(&self) -> [f32; 4] {
        self.app.mixer.devices.lane
    }

    fn scroll(&self) -> f32 {
        self.app.mixer.devices.scroll
    }

    fn max(&self) -> f32 {
        let l = self.lane();
        (self.app.mixer.devices.content_width - (l[2] - l[0])).max(0.0)
    }

    fn scroll_to(&mut self, x: f32) {
        self.app.mixer.device_scroll.insert(self.t, x);
        self.frames(3);
    }

    /// Scrolls so that `ctl` (as drawn now) is cut in half by the lane's left edge.
    fn straddle_left(&mut self, ctl: [f32; 4]) {
        let x = self.scroll() + ctl[0] - self.lane()[0] + (ctl[2] - ctl[0]) / 2.0;
        self.scroll_to(x);
    }

    fn focused(&self) -> bool {
        self.ctx.memory(|m| m.focused()).is_some()
    }
}

fn add_gains(app: &mut StudioApp, t: TrackId, n: usize) {
    for _ in 0..n {
        app.add_device(t, "gain").unwrap();
    }
}

/// Asserts every shape the control `ctl` paints (shapes over it no wider than it, plus a margin;
/// not the track tab's fill, color strip and name, which start at the pane's left edge or are
/// clipped to the tab) is visible only inside the lane's span; returns how many there were.
fn own_shapes_in_lane(shapes: &[egui::epaint::ClippedShape], p: &Pane, ctl: [f32; 4]) -> usize {
    let (lane, area) = (p.lane(), p.app.mixer.devices.area);
    let tab = egui::Rect::from_min_max(egui::pos2(area[0], area[1]), egui::pos2(area[0] + 120.0, area[3]));
    let c = egui::Rect::from_min_max(egui::pos2(ctl[0], ctl[1]), egui::pos2(ctl[2], ctl[3]));
    let mut n = 0;
    for s in shapes {
        let b = s.shape.visual_bounding_rect();
        if !b.is_positive() || !b.intersects(c) || b.width() > c.width() + 8.0 {
            continue;
        }
        if (b.min.x - area[0]).abs() < 0.5 || tab.contains_rect(s.clip_rect) {
            continue;
        }
        let vis = b.intersect(s.clip_rect);
        if !vis.is_positive() {
            continue;
        }
        n += 1;
        assert!(vis.min.x >= lane[0] - 1.0 && vis.max.x <= lane[2] + 1.0, "a shape of {ctl:?} paints outside the lane {lane:?}: {vis:?}");
    }
    n
}

fn cut_by(lane: [f32; 4], ctl: [f32; 4], x: f32) {
    assert!(ctl[0] < x && x < ctl[2], "the control {ctl:?} is cut by x = {x} (lane {lane:?})");
}

#[test]
fn a_midi_effect_field_half_under_the_left_edge_is_cropped_in_paint_and_input() {
    for ppp in SCALES {
        let mut app = app();
        let t = new_track(&mut app, json!({"kind": "instrument"}));
        app.add_midi_effect(t, "midi_velocity").unwrap();
        add_gains(&mut app, t, 10);
        let mut p = Pane::show(app, t, ppp);
        let field = |p: &Pane| p.app.mixer.devices.midi_fx.as_ref().unwrap().rows[0].params.iter().find(|(id, _, _)| id == "scale").unwrap().2;
        p.straddle_left(field(&p));
        let (lane, f) = (p.lane(), field(&p));
        cut_by(lane, f, lane[0]);
        let shapes = p.shapes();
        assert!(own_shapes_in_lane(&shapes, &p, f) > 0, "the field paints");
        // A click on its part outside the lane reaches nothing; on its part inside, the field.
        click(&mut p.app, (lane[0] - 4.0, (f[1] + f[3]) / 2.0));
        p.frames(3);
        assert!(!p.focused(), "no widget took the click outside the lane at {ppp}");
        click(&mut p.app, (f[2] - 4.0, (f[1] + f[3]) / 2.0));
        p.frames(3);
        assert!(p.focused(), "the field's visible part takes a click");
    }
}

#[test]
fn a_rack_macro_half_under_the_left_edge_keeps_its_geometry_and_takes_no_input_outside() {
    for ppp in SCALES {
        let mut app = app();
        let a = new_track(&mut app, json!({"kind": "instrument", "name": "A"}));
        let b = new_track(&mut app, json!({"kind": "instrument", "name": "B"}));
        let rack = app.group_into_rack(&[a, b]).unwrap();
        add_gains(&mut app, rack, 6);
        let mut p = Pane::show(app, rack, ppp);
        let cell = |p: &Pane| p.app.mixer.devices.rack.as_ref().unwrap().macros[0];
        p.straddle_left(cell(&p));
        let (lane, c) = (p.lane(), cell(&p));
        cut_by(lane, c, lane[0]);
        let name = p.app.engine.session().track(rack).unwrap().rack.clone().unwrap_or_default().macro_name(0);
        let shapes = p.shapes();
        assert!(own_shapes_in_lane(&shapes, &p, c) > 0, "the knob paints");
        // Its label stays centered on its own cell: the knob is cropped, not moved into view.
        let label = shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(x) if x.galley.job.text == name => Some(s.shape.visual_bounding_rect()),
                _ => None,
            })
            .expect("the macro's label");
        assert!((label.center().x - (c[0] + c[2]) / 2.0).abs() < 1.0, "the label {label:?} is centered on the cell {c:?} at {ppp}");
        let value = |p: &Pane| p.app.engine.session().track(rack).unwrap().rack.as_ref().map_or(0.0, |r| r.macros.first().map_or(0.0, |m| m.value));
        let cy = (c[1] + c[3]) / 2.0;
        hold_drag(&mut p.app, &p.ctx, &mut p.time, (lane[0] - 12.0, cy), (lane[0] - 12.0, cy - 40.0), Modifiers::NONE);
        release_at(&mut p.app, &p.ctx, &mut p.time, (lane[0] - 12.0, cy - 40.0), Modifiers::NONE);
        assert_eq!(value(&p), 0.0, "a drag outside the lane does not turn the knob");
        hold_drag(&mut p.app, &p.ctx, &mut p.time, (c[2] - 8.0, cy), (c[2] - 8.0, cy - 40.0), Modifiers::NONE);
        release_at(&mut p.app, &p.ctx, &mut p.time, (c[2] - 8.0, cy - 40.0), Modifiers::NONE);
        assert!(value(&p) > 0.0, "a drag on its visible part does");
    }
}

#[test]
fn an_external_instrument_field_half_under_the_left_edge_is_cropped_in_paint_and_input() {
    for ppp in SCALES {
        let mut app = app();
        app.engine.set_io_map(transit_model::IoMap::for_device("test", "test", 4, 4));
        let t = new_track(&mut app, json!({"kind": "instrument"}));
        app.set_external_instrument(t).unwrap();
        add_gains(&mut app, t, 10);
        let mut p = Pane::show(app, t, ppp);
        let gain = |p: &Pane| p.app.mixer.devices.cards.iter().find(|c| c.slot.is_none()).unwrap().external_gain;
        p.straddle_left(gain(&p));
        let (lane, g) = (p.lane(), gain(&p));
        cut_by(lane, g, lane[0]);
        let shapes = p.shapes();
        assert!(own_shapes_in_lane(&shapes, &p, g) > 0, "the field paints");
        click(&mut p.app, (lane[0] - 12.0, (g[1] + g[3]) / 2.0));
        p.frames(3);
        assert!(!p.focused(), "no widget took the click outside the lane at {ppp}");
        click(&mut p.app, (g[2] - 4.0, (g[1] + g[3]) / 2.0));
        p.frames(3);
        assert!(p.focused(), "the field's visible part takes a click");
    }
}

/// An audio track with ten inserts and a send to a new FX channel.
fn send_pane(ppp: f32) -> Pane {
    let (mut app, _ctx, _time, t) = mixer_app();
    add_gains(&mut app, t, 10);
    app.add_send(t, crate::mixer::NEW_FX).unwrap();
    Pane::show(app, t, ppp)
}

fn readout(p: &Pane) -> [f32; 4] {
    p.app.mixer.devices.sends[0].readout_rect
}

fn send_db(p: &Pane) -> f32 {
    p.app.engine.session().track(p.t).unwrap().mixer.sends[0].as_ref().unwrap().level_db
}

#[test]
fn a_send_value_typed_past_the_right_edge_is_cropped_and_scrolling_it_out_ends_the_edit() {
    for ppp in SCALES {
        let mut p = send_pane(ppp);
        // The sends are at the row's end: from there, push the readout half past the right edge.
        p.scroll_to(p.max());
        let r = readout(&p);
        let x = p.scroll() - (p.lane()[2] - (r[0] + r[2]) / 2.0);
        p.scroll_to(x);
        let (lane, r) = (p.lane(), readout(&p));
        cut_by(lane, r, lane[2]);
        // After a pause, so egui does not count it with an earlier click.
        p.frames(60);
        click_with(&mut p.app, ((r[0] + lane[2]) / 2.0, (r[1] + r[3]) / 2.0), json!({"count": 2}));
        p.frames(12);
        assert!(p.app.mixer.edit.is_some(), "a double-click on its visible part types a value at {ppp}");
        let edit = p.app.mixer.edit_rect;
        assert!(edit[2] > lane[2], "the field reaches past the lane: {edit:?}");
        let shapes = p.shapes();
        assert!(own_shapes_in_lane(&shapes, &p, edit) > 0, "the field paints");
        // Scrolled wholly out of view, the field stops taking keys.
        p.scroll_to(0.0);
        assert!(p.app.mixer.edit.is_none(), "the edit ends when the field leaves the lane");
    }
}

/// With the pointer over a send's level readout: a plain vertical wheel adjusts the send and
/// leaves the row; a horizontal gesture and Shift and the wheel scroll the row and leave the send.
#[test]
fn over_a_send_readout_the_vertical_wheel_adjusts_it_and_a_sideways_or_shift_wheel_scrolls_the_row() {
    for ppp in SCALES {
        let mut p = send_pane(ppp);
        // The sends are at the row's end.
        // Each gesture starts from the row's end, the pointer re-aimed at the readout as drawn.
        let wheel = |p: &mut Pane, delta: egui::Vec2, m: Modifiers| {
            p.scroll_to(p.max());
            let r = readout(p);
            assert!(r[0] >= p.lane()[0] && r[2] <= p.lane()[2], "the readout is in the lane");
            let at = egui::pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
            p.app.synthetic.push(Event::PointerMoved(at));
            p.app.synthetic.push(Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, modifiers: m, phase: egui::TouchPhase::Move });
            play_queue(&mut p.app, &p.ctx, &mut p.time);
            p.frames(30);
        };
        let end = p.max();
        let db = send_db(&p);
        wheel(&mut p, egui::vec2(0.0, 50.0), Modifiers::NONE);
        assert_ne!(send_db(&p), db, "a vertical wheel adjusts the send at {ppp}");
        assert_eq!(p.scroll(), end, "and does not scroll the row");
        let db = send_db(&p);
        wheel(&mut p, egui::vec2(50.0, 0.0), Modifiers::NONE);
        assert_eq!(send_db(&p), db, "a horizontal gesture leaves the send");
        assert!(p.scroll() < end, "and scrolls the row");
        let db = send_db(&p);
        wheel(&mut p, egui::vec2(0.0, 50.0), Modifiers::SHIFT);
        assert_eq!(send_db(&p), db, "Shift and the wheel leave the send");
        assert!(p.scroll() < end, "and scroll the row");
    }
}

/// The track tab's and the right gap's pointer blockers take no keyboard focus: Tab through the
/// whole interface never lands on either (they sense clicks and drags, not focus).
#[test]
fn the_pointer_blockers_are_never_tab_stops() {
    for ppp in SCALES {
        let mut p = send_pane(ppp);
        let (lane, area) = (p.lane(), p.app.mixer.devices.area);
        let left = egui::Rect::from_min_max(egui::pos2(area[0], area[1]), egui::pos2(lane[0], area[3]));
        let right = egui::Rect::from_min_max(egui::pos2(lane[2], area[1]), egui::pos2(area[2], area[3]));
        let mut seen = 0;
        for _ in 0..300 {
            key(&mut p.app, "Tab");
            p.frames(1);
            if let Some(id) = p.ctx.memory(|m| m.focused()) {
                seen += 1;
                if let Some(r) = p.ctx.read_response(id) {
                    assert!(r.rect != left && r.rect != right, "Tab focused a pointer blocker at {ppp}: {:?}", r.rect);
                }
            }
        }
        assert!(seen > 0, "Tab moves the focus at all");
    }
}

/// Typed text no longer than `n` characters cleared, then `text` typed, in the focused field.
fn retype(p: &mut Pane, text: &str) {
    for _ in 0..8 {
        key(&mut p.app, "Backspace");
        p.frames(1);
    }
    typed(&mut p.app, text);
    p.frames(3);
}

fn has_text(shapes: &[egui::epaint::ClippedShape], needle: &str) -> bool {
    shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(x) if x.galley.job.text.contains(needle)))
}

fn external_pane(ppp: f32) -> Pane {
    let mut app = app();
    app.engine.set_io_map(transit_model::IoMap::for_device("test", "test", 4, 4));
    let t = new_track(&mut app, json!({"kind": "instrument"}));
    app.set_external_instrument(t).unwrap();
    add_gains(&mut app, t, 10);
    Pane::show(app, t, ppp)
}

fn manual_ms(p: &Pane) -> Option<f32> {
    p.app.engine.session().track(p.t).unwrap().external_instrument().and_then(|e| e.manual_ms())
}

/// A draft typed into the External Instrument's Latency field, then scrolled wholly out of the
/// lane (the card's right part still in view): Enter commits nothing, nothing has focus, and
/// scrolled back the field shows the old value. Partly visible, the field types and commits.
#[test]
fn an_external_latency_draft_scrolled_out_of_the_lane_is_cancelled_not_committed() {
    for ppp in SCALES {
        let mut p = external_pane(ppp);
        let field = |p: &Pane| p.app.mixer.devices.cards.iter().find(|c| c.slot.is_none()).unwrap().external_latency;
        let card = |p: &Pane| p.app.mixer.devices.cards.iter().find(|c| c.slot.is_none()).unwrap().rect;
        let f = field(&p);
        click(&mut p.app, mid(f));
        p.frames(3);
        assert!(p.focused(), "the Latency field takes the focus at {ppp}");
        retype(&mut p, "12.5");
        // Wholly left of the lane, the card's right part still in it.
        let x = p.scroll() + f[2] - p.lane()[0] + 10.0;
        p.scroll_to(x);
        let (lane, f, c) = (p.lane(), field(&p), card(&p));
        assert!(f[2] < lane[0] && c[2] > lane[0], "the field {f:?} is out, the card {c:?} still in {lane:?}");
        key(&mut p.app, "Enter");
        p.frames(3);
        assert_eq!(manual_ms(&p), None, "Enter commits nothing");
        assert!(!p.focused(), "nothing has focus");
        p.scroll_to(0.0);
        let shapes = p.shapes();
        assert!(!has_text(&shapes, "12.5"), "scrolled back, the field shows the old value");
        // Partly visible, it types and commits.
        p.straddle_left(field(&p));
        let f = field(&p);
        cut_by(p.lane(), f, p.lane()[0]);
        click(&mut p.app, (f[2] - 6.0, (f[1] + f[3]) / 2.0));
        p.frames(3);
        assert!(p.focused());
        retype(&mut p, "7");
        key(&mut p.app, "Enter");
        p.frames(3);
        assert_eq!(manual_ms(&p), Some(7.0), "a partly visible field commits at {ppp}");
    }
}

/// The same for a MIDI effect's value field (Velocity's Scale).
#[test]
fn a_midi_effect_value_typed_and_scrolled_out_of_the_lane_is_cancelled_not_committed() {
    for ppp in SCALES {
        let mut app = app();
        let t = new_track(&mut app, json!({"kind": "instrument"}));
        app.add_midi_effect(t, "midi_velocity").unwrap();
        add_gains(&mut app, t, 10);
        let mut p = Pane::show(app, t, ppp);
        // Start with the MIDI card a little scrolled in, so the field can leave the lane while
        // the card's right part stays.
        let field = |p: &Pane| p.app.mixer.devices.midi_fx.as_ref().unwrap().rows[0].params.iter().find(|(id, _, _)| id == "scale").unwrap().2;
        let scale = |p: &Pane| p.app.engine.session().track(p.t).unwrap().midi_effects[0].params.get("scale").copied().unwrap_or(100.0);
        let f = field(&p);
        click(&mut p.app, mid(f));
        p.frames(3);
        assert!(p.focused(), "the field takes the focus at {ppp}");
        retype(&mut p, "50");
        let x = p.scroll() + f[2] - p.lane()[0] + 4.0;
        p.scroll_to(x);
        let (lane, f) = (p.lane(), field(&p));
        assert!(f[2] < lane[0], "the field {f:?} is out of {lane:?}");
        key(&mut p.app, "Enter");
        p.frames(3);
        assert_eq!(scale(&p), 100.0, "Enter commits nothing");
        assert!(!p.focused(), "nothing has focus");
        p.scroll_to(0.0);
        let shapes = p.shapes();
        let f = field(&p);
        let in_field: Vec<String> = shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(x)
                    if s.shape.visual_bounding_rect().intersects(egui::Rect::from_min_max(egui::pos2(f[0], f[1]), egui::pos2(f[2], f[3]))) =>
                {
                    Some(x.galley.job.text.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(in_field.concat(), "100 %", "scrolled back, the field shows the old value");
        p.straddle_left(field(&p));
        let f = field(&p);
        click(&mut p.app, (f[2] - 6.0, (f[1] + f[3]) / 2.0));
        p.frames(3);
        assert!(p.focused());
        retype(&mut p, "50");
        key(&mut p.app, "Enter");
        p.frames(3);
        assert_eq!(scale(&p), 50.0, "a partly visible field commits at {ppp}");
    }
}
