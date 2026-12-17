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

/// Frames with the row at `x`.
fn at_scroll(p: &mut Pane, x: f32, frames: usize) {
    p.app.mixer.device_scroll.insert(p.t, x);
    p.frames(frames);
}

fn pass(p: &Pane) -> u64 {
    p.ctx.cumulative_pass_nr()
}

/// The hidden-field rule, with the focused field typed into while visible: the departure frame
/// (the row moved to `out`, `event` delivered in that same frame), then the row back at `back` in
/// the very next pass, inside egui's two-pass lost-focus window (the passes are counted), then
/// later frames. `check` holds at each step, and nothing has focus once the field has left.
fn depart_and_return(p: &mut Pane, out: f32, back: f32, event: Vec<Event>, what: &str, check: &dyn Fn(&Pane) -> bool) {
    let visible = pass(p);
    p.app.mixer.device_scroll.insert(p.t, out);
    p.app.synthetic.extend(event);
    p.frames(1);
    let departure = pass(p);
    assert_eq!(departure, visible + 1, "{what}: one pass, the first with the field out");
    assert!(p.app.synthetic.is_empty(), "{what}: the event was delivered in the departure frame");
    assert!(check(p), "{what}: the departure frame");
    assert!(!p.focused(), "{what}: the field has lost the focus");
    at_scroll(p, back, 1);
    assert_eq!(pass(p), departure + 1, "{what}: back in the very next pass");
    assert!(check(p), "{what}: the next pass, back in view");
    p.frames(5);
    assert!(check(p), "{what}: later frames");
    assert!(!p.focused(), "{what}: still nothing has focus");
}

fn enter() -> Vec<Event> {
    let key = |pressed| Event::Key { key: egui::Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    vec![key(true), key(false)]
}

fn ext_card(p: &Pane) -> crate::mixer::DeviceCard {
    p.app.mixer.devices.cards.iter().find(|c| c.slot.is_none()).unwrap().clone()
}

fn ext_gain(p: &Pane) -> f32 {
    p.app.engine.session().track(p.t).unwrap().external_instrument().map_or(f32::NAN, |e| e.gain_db())
}

/// External Instrument Latency (an app-held draft): typed while visible, the field scrolled wholly
/// out (its card still drawn) with Enter pressed in that frame, back in the next pass: nothing is
/// applied, and back in view the field shows the old value.
#[test]
fn an_external_latency_draft_is_discarded_when_the_field_leaves_the_lane() {
    for ppp in SCALES {
        let mut p = external_pane(ppp);
        let f = ext_card(&p).external_latency;
        click(&mut p.app, mid(f));
        p.frames(3);
        assert!(p.focused(), "the Latency field takes the focus at {ppp}");
        retype(&mut p, "12.5");
        let out = p.scroll() + f[2] - p.lane()[0] + 10.0;
        depart_and_return(&mut p, out, 0.0, enter(), "latency", &|p| manual_ms(p).is_none());
        assert!(!has_text(&p.shapes(), "12.5"), "back in view, the field shows the old value at {ppp}");
        // Partly visible, it types and commits.
        p.straddle_left(ext_card(&p).external_latency);
        let f = ext_card(&p).external_latency;
        cut_by(p.lane(), f, p.lane()[0]);
        click(&mut p.app, (f[2] - 6.0, (f[1] + f[3]) / 2.0));
        p.frames(3);
        retype(&mut p, "7");
        key(&mut p.app, "Enter");
        p.frames(3);
        assert_eq!(manual_ms(&p), Some(7.0), "a partly visible field commits at {ppp}");
    }
}

/// External Instrument Gain (an app-held draft: one command when the typing ends): typed while
/// visible, scrolled wholly out with Enter in that frame, back in the next pass: the gain stays
/// what it was and no command runs.
#[test]
fn an_external_gain_draft_is_discarded_when_the_field_leaves_the_lane() {
    for ppp in SCALES {
        let mut p = external_pane(ppp);
        let f = ext_card(&p).external_gain;
        click(&mut p.app, mid(f));
        p.frames(3);
        assert!(p.focused(), "the Gain field takes the focus at {ppp}");
        retype(&mut p, "6");
        let undo = undo_len(&mut p.app);
        // Wholly out, a sliver of its card still drawn.
        let out = p.scroll() + f[2] - p.lane()[0] + 4.0;
        depart_and_return(&mut p, out, 0.0, enter(), "gain", &|p| ext_gain(p) == 0.0);
        assert_eq!(undo_len(&mut p.app), undo, "no instrument.external command ran at {ppp}");
    }
}

fn midi_pane(ppp: f32, external: bool) -> Pane {
    let mut app = app();
    app.engine.set_io_map(transit_model::IoMap::for_device("test", "test", 4, 4));
    let t = new_track(&mut app, json!({"kind": "instrument"}));
    if external {
        app.set_external_instrument(t).unwrap();
    }
    app.add_midi_effect(t, "midi_velocity").unwrap();
    add_gains(&mut app, t, 10);
    Pane::show(app, t, ppp)
}

fn scale_field(p: &Pane) -> [f32; 4] {
    p.app.mixer.devices.midi_fx.as_ref().unwrap().rows[0].params.iter().find(|(id, _, _)| id == "scale").unwrap().2
}

fn scale(p: &Pane) -> f32 {
    p.app.engine.session().track(p.t).unwrap().midi_effects[0].params.get("scale").copied().unwrap_or(100.0)
}

/// A MIDI effect's value field applies as you type, as before: what was typed while visible is
/// applied, and a digit typed in the frame the field leaves the lane reaches nothing.
#[test]
fn a_midi_effect_value_keeps_what_was_typed_and_takes_no_keys_once_out() {
    for ppp in SCALES {
        let mut p = midi_pane(ppp, false);
        let f = scale_field(&p);
        click(&mut p.app, mid(f));
        p.frames(3);
        assert!(p.focused(), "the field takes the focus at {ppp}");
        retype(&mut p, "50");
        assert_eq!(scale(&p), 50.0, "typing applies as you type");
        let out = p.scroll() + f[2] - p.lane()[0] + 4.0;
        depart_and_return(&mut p, out, 0.0, vec![Event::Text("7".into())], "scale", &|p| scale(p) == 50.0);
    }
}

/// The value being typed into External Gain keeps its focus, text and cursor when the card scrolls
/// left under it, its label column out and Gain cut by the lane's edge (Latency, in the same
/// column, is cut at the same edge in the accepted card).
#[test]
fn gain_keeps_its_edit_when_the_latency_field_before_it_scrolls_out() {
    for ppp in SCALES {
        let mut p = external_pane(ppp);
        let g = ext_card(&p).external_gain;
        click(&mut p.app, mid(g));
        p.frames(3);
        retype(&mut p, "1");
        let focus = p.ctx.memory(|m| m.focused());
        assert!(focus.is_some(), "Gain is being typed into at {ppp}");
        let c = ext_card(&p);
        let x = p.scroll() + c.rect[0] - p.lane()[0] + 110.0;
        at_scroll(&mut p, x, 2);
        let (lane, c) = (p.lane(), ext_card(&p));
        assert!(c.external_gain[0] < lane[0] && c.external_gain[2] > lane[0], "Gain {:?} partly in {lane:?}", c.external_gain);
        assert_eq!(p.ctx.memory(|m| m.focused()), focus, "Gain keeps the focus");
        typed(&mut p.app, "2");
        p.frames(2);
        key(&mut p.app, "Enter");
        p.frames(3);
        assert_eq!(ext_gain(&p), 12.0, "the text and its cursor were kept: 1 then 2 at {ppp}");
    }
}

/// A drag on External Gain carries on when the card scrolls left under it, its label column out and
/// Gain cut by the lane's edge. (The accepted card puts Latency and Gain in one column of one width,
/// so Latency can no longer leave the lane while Gain stays: both are cut at the same edge.)
#[test]
fn a_gain_drag_carries_on_when_the_latency_field_before_it_scrolls_out() {
    for ppp in SCALES {
        let mut p = external_pane(ppp);
        let g = ext_card(&p).external_gain;
        let from = (g[2] - 10.0, (g[1] + g[3]) / 2.0);
        hold_drag(&mut p.app, &p.ctx, &mut p.time, from, (from.0 + 10.0, from.1), Modifiers::NONE);
        let dragged = p.ctx.dragged_id();
        assert!(dragged.is_some(), "a drag on Gain at {ppp}");
        let c = ext_card(&p);
        let x = p.scroll() + c.rect[0] - p.lane()[0] + 110.0;
        at_scroll(&mut p, x, 2);
        let c = ext_card(&p);
        assert!(c.external_gain[0] < p.lane()[0] && c.external_gain[2] > p.lane()[0], "Gain is cut by the lane's edge");
        assert_eq!(p.ctx.dragged_id(), dragged, "the drag is the same widget's");
        for k in 1..=6 {
            p.app.synthetic.push(Event::PointerMoved(egui::pos2(from.0 + 10.0 + 5.0 * k as f32, from.1)));
        }
        play_queue(&mut p.app, &p.ctx, &mut p.time);
        release_at(&mut p.app, &p.ctx, &mut p.time, (from.0 + 40.0, from.1), Modifiers::NONE);
        assert!(ext_gain(&p) > 2.5, "the drag went on past the scroll: {} at {ppp}", ext_gain(&p));
    }
}

/// The value being typed into External Gain keeps its edit when the whole MIDI effect card before
/// it scrolls out (and is not drawn).
#[test]
fn gain_keeps_its_edit_when_a_whole_card_before_it_scrolls_out() {
    for ppp in SCALES {
        let mut p = midi_pane(ppp, true);
        let g = ext_card(&p).external_gain;
        click(&mut p.app, mid(g));
        p.frames(3);
        retype(&mut p, "1");
        let focus = p.ctx.memory(|m| m.focused());
        assert!(focus.is_some());
        let fx = p.app.mixer.devices.midi_fx.as_ref().unwrap().rect;
        let x = p.scroll() + fx[2] - p.lane()[0] + 30.0;
        at_scroll(&mut p, x, 2);
        let fx = p.app.mixer.devices.midi_fx.as_ref().unwrap().rect;
        assert!(fx[2] < p.lane()[0] && ext_card(&p).external_gain[2] > p.lane()[0], "the MIDI card is out, Gain in");
        assert_eq!(p.ctx.memory(|m| m.focused()), focus, "Gain keeps the focus at {ppp}");
        typed(&mut p.app, "2");
        p.frames(2);
        key(&mut p.app, "Enter");
        p.frames(3);
        assert_eq!(ext_gain(&p), 12.0, "the text was kept at {ppp}");
    }
}

/// A Latency draft whose whole card scrolls out (not drawn) is discarded by the row: back in view
/// in the next pass, nothing is applied and the field shows the old value.
#[test]
fn a_latency_draft_whose_card_scrolls_wholly_out_is_discarded() {
    for ppp in SCALES {
        let mut p = external_pane(ppp);
        let f = ext_card(&p).external_latency;
        click(&mut p.app, mid(f));
        p.frames(3);
        retype(&mut p, "12.5");
        let out = p.scroll() + ext_card(&p).rect[2] - p.lane()[0] + 10.0;
        depart_and_return(&mut p, out, 0.0, Vec::new(), "latency, card out", &|p| manual_ms(p).is_none());
        assert!(!has_text(&p.shapes(), "12.5"), "back in view, the field shows the old value at {ppp}");
    }
}

/// The row leaves the frame's input alone: in the frame a typed field leaves the lane, the text
/// typed in that frame is still in egui's input and no Escape was added.
#[test]
fn the_row_never_changes_the_frames_input() {
    for ppp in SCALES {
        let mut p = external_pane(ppp);
        let f = p.app.mixer.devices.cards.iter().find(|c| c.slot.is_none()).unwrap().external_latency;
        click(&mut p.app, mid(f));
        p.frames(3);
        retype(&mut p, "3");
        let out = p.scroll() + f[2] - p.lane()[0] + 10.0;
        p.app.mixer.device_scroll.insert(p.t, out);
        p.app.synthetic.push(Event::Text("9".into()));
        p.frames(1);
        let events = p.ctx.input(|i| i.events.clone());
        assert!(events.iter().any(|e| matches!(e, Event::Text(t) if t == "9")), "the typed text is still in the frame's input at {ppp}");
        assert!(!events.iter().any(|e| matches!(e, Event::Key { key: egui::Key::Escape, .. })), "no Escape was added");
    }
}

/// One frame at a window of `w` by `h` points.
fn frame_at(p: &mut Pane, w: f32, h: f32) {
    p.time += 1.0 / 60.0;
    let mut raw =
        egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h))), time: Some(p.time), ..Default::default() };
    p.app.raw_input_hook(&mut raw);
    let app = &mut p.app;
    let mut out = p.ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
}

fn volume(p: &Pane) -> f32 {
    p.app.engine.session().track(p.t).unwrap().mixer.volume_db
}

/// The Mixer's typing is the Mixer's: a gain value typed in the leftmost strip keeps its focus and
/// draft when the window gets shorter, and separately when the Devices pane opens under the Mixer
/// (both move the strip into the height the Devices pane had or takes), and Enter commits it.
#[test]
fn a_mixer_gain_being_typed_survives_a_shorter_window_and_the_devices_pane_opening() {
    for ppp in SCALES {
        for case in ["shorter window", "devices pane opens"] {
            let (mut app, _ctx, _time, t) = mixer_app();
            add_gains(&mut app, t, 10);
            app.ui.show_devices = case == "shorter window";
            let mut p = Pane { app, ctx: egui::Context::default(), time: 0.0, t };
            p.frames(3);
            p.ctx.set_pixels_per_point(ppp);
            p.frames(4);
            p.app.focus(t);
            p.frames(60);
            let ro = p.app.mixer.layout.strips.iter().find(|s| s.track == t.0).unwrap().readout_rect;
            click_with(&mut p.app, mid(ro), json!({"count": 2}));
            p.frames(12);
            assert!(p.app.mixer.edit.is_some(), "{case}: the gain field is open at {ppp}");
            typed(&mut p.app, "-6");
            p.frames(2);
            if case == "shorter window" {
                for _ in 0..4 {
                    frame_at(&mut p, 1400.0, 640.0);
                }
            } else {
                p.app.ui.show_devices = true;
                p.frames(4);
            }
            assert!(p.app.mixer.edit.as_ref().is_some_and(|e| e.text.contains("-6")), "{case}: the draft is kept at {ppp}");
            assert!(p.focused(), "{case}: the field keeps the focus");
            key(&mut p.app, "Enter");
            if case == "shorter window" {
                for _ in 0..4 {
                    frame_at(&mut p, 1400.0, 640.0);
                }
            } else {
                p.frames(4);
            }
            assert_eq!(volume(&p), -6.0, "{case}: Enter commits the Mixer's value at {ppp}");
        }
    }
}

/// "+ Send" keeps its identity while the row scrolls: its menu, opened with the button in view,
/// stays open and attached after a scroll of a few points, and a pick adds the send.
#[test]
fn the_add_send_menu_stays_attached_while_the_row_scrolls() {
    for ppp in SCALES {
        let mut p = send_pane(ppp);
        p.app.run("mix.send_remove", json!({"track": p.t.0, "slot": 0})).ok();
        p.frames(3);
        let end = p.max();
        p.scroll_to(end);
        let add = p.app.mixer.devices.add_send;
        assert!(add[0] >= p.lane()[0] && add[2] <= p.lane()[2], "+ Send is in view: {add:?}");
        click(&mut p.app, mid(add));
        p.frames(4);
        let open = |p: &Pane| p.app.mixer.devices.menu.iter().find(|m| m.value == crate::mixer::NEW_FX).cloned();
        assert!(open(&p).is_some(), "the menu opened at {ppp}");
        p.scroll_to(end - 6.0);
        let item = open(&p).expect("the menu stays open after a scroll of a few points");
        let add2 = p.app.mixer.devices.add_send;
        assert!((add2[0] - add[0] - 6.0).abs() < 0.5, "the button moved with the row");
        let sends = |p: &Pane| p.app.engine.session().track(p.t).unwrap().mixer.sends.iter().flatten().count();
        let before = sends(&p);
        click(&mut p.app, mid(item.rect));
        p.frames(4);
        assert_eq!(sends(&p), before + 1, "the pick adds the send at {ppp}");
    }
}

/// Decided (2026-12-02): the hidden-draft rule is about visibility, whatever the cause. A Gain
/// draft whose field a narrower window puts wholly outside the lane, without any scroll, is
/// discarded: back at the wide window nothing is applied.
#[test]
fn a_gain_draft_put_outside_the_lane_by_a_narrower_window_is_discarded() {
    for ppp in SCALES {
        let mut p = external_pane(ppp);
        let f = ext_card(&p).external_gain;
        click(&mut p.app, mid(f));
        p.frames(3);
        retype(&mut p, "6");
        assert_eq!(p.scroll(), 0.0);
        let narrow = f[0] - 40.0;
        frame_at(&mut p, narrow, 800.0);
        assert!(ext_card(&p).external_gain[0] > p.lane()[2], "the narrower window puts Gain wholly outside the lane at {ppp}");
        assert_eq!(p.scroll(), 0.0, "without any scroll");
        assert!(!p.focused(), "the field has lost the focus");
        frame_at(&mut p, 1400.0, 800.0);
        assert_eq!(ext_gain(&p), 0.0, "back at the wide window, the next pass applies nothing");
        p.frames(5);
        assert_eq!(ext_gain(&p), 0.0, "later frames apply nothing at {ppp}");
    }
}
