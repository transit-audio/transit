use super::*;
use crate::{Services, StudioApp};

struct Harness {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    clip: ClipId,
}
impl Harness {
    fn new() -> Self {
        let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
        let track = app.run("track.new", json!({"kind":"instrument"})).unwrap()["tracks"][0].clone();
        let clip = ClipId(app.run("midi.new_clip", json!({"tracks":[track],"start":0,"end":96000})).unwrap()["clip"].as_u64().unwrap());
        app.open_keys(clip);
        let mut h = Self { app, ctx: egui::Context::default(), time: 0.0, clip };
        h.frames();
        h
    }
    fn frames(&mut self) {
        for _ in 0..30 {
            self.time += 1.0 / 60.0;
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 800.0))),
                time: Some(self.time),
                ..Default::default()
            };
            self.app.raw_input_hook(&mut raw);
            let mut output = self.ctx.run_ui(raw, |ui| {
                self.app.logic(ui.ctx());
                self.app.ui(ui);
            });
            output.textures_delta.clear();
        }
    }
    fn input(&mut self, method: &str, params: Value) {
        let (req, _) = crate::ControlRequest::new(method, params);
        let _ = crate::control::handle_for_test(&mut self.app, &self.ctx, &req);
        self.frames();
    }
    fn pos(&self, tick: i64, v: i32) -> Pos2 {
        let l = &self.app.keys.layout;
        pos2(
            l.velocity[0] + ((tick as f64 - l.scroll_ticks) * l.px_per_tick) as f32,
            l.velocity[3] - 4.0 - (l.velocity[3] - l.velocity[1] - 8.0) * v as f32 / 127.0,
        )
    }
    fn click(&mut self, p: Pos2) {
        self.input("ui.click", json!({"x":p.x,"y":p.y}));
    }
    fn points(&self) -> Vec<CtrlEvent> {
        clip_view(self.app.engine.session(), self.clip).unwrap().ctrls
    }
}
#[test]
fn cc_lane_pointer_draw_move_delete_and_undo_with_sustain_regions() {
    let mut h = Harness::new();
    // Open the real selector, then choose Sustain through egui's menu by its text geometry.
    let r = h.app.keys.layout.cc.selector;
    h.click(pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0));
    let r = h.app.keys.layout.cc.choices.iter().find(|(n, _)| *n == LaneKind::Ctrl(CtrlKind::Cc(64))).unwrap().1;
    h.click(pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0));
    assert_eq!(h.app.keys.cc.kind, LaneKind::Ctrl(CtrlKind::Cc(64)));
    let before = h.app.engine.undo_pushes();
    h.click(h.pos(480, 100));
    assert_eq!(h.points().len(), 1);
    assert_eq!(h.points()[0].tick, 480);
    assert!((h.points()[0].value - 100).abs() <= 1);
    assert_eq!(h.app.engine.undo_pushes(), before + 1);
    assert!(!h.app.keys.layout.cc.sustain.is_empty());
    // A drag's axis is chosen by its first `AXIS_LOCK` of travel (`point_drag`): sideways moves the point in time
    // and keeps its value, up or down changes the value and keeps its tick.
    let value = h.points()[0].value;
    let from = h.pos(480, value);
    let to = h.pos(960, value - 3);
    h.input("ui.drag", json!({"x":from.x,"y":from.y,"to_x":to.x,"to_y":to.y}));
    assert_eq!((h.points()[0].tick, h.points()[0].value), (960, value), "mostly sideways: in time only");
    let from = h.pos(960, value);
    let to = h.pos(960, 75);
    h.input("ui.drag", json!({"x":from.x + 1.0,"y":from.y,"to_x":to.x,"to_y":to.y + AXIS_LOCK}));
    assert_eq!(h.points()[0].tick, 960);
    assert!((h.points()[0].value - 75).abs() <= 1);
    assert_eq!(h.app.engine.undo_pushes(), before + 3);
    assert!(h.app.engine.undo());
    assert!(h.app.engine.undo());
    h.frames();
    assert_eq!(h.points()[0].tick, 480);
    assert!(h.app.engine.redo());
    assert!(h.app.engine.redo());
    h.frames();
    let pos = h.pos(960, h.points()[0].value);
    h.input("ui.click", json!({"x":pos.x,"y":pos.y,"button":"secondary"}));
    assert!(h.points().is_empty());
    assert!(h.app.engine.undo());
    h.frames();
    assert_eq!(h.points().len(), 1);
}

#[test]
fn cc_lane_separates_channels_and_controllers_and_bounds_pedal_regions() {
    let mut h = Harness::new();
    for (tick, channel, controller, value) in
        [(0, 0, 64, 63), (480, 0, 64, 64), (960, 0, 64, 0), (1440, 0, 64, 127), (0, 1, 64, 127), (240, 0, 1, 42)]
    {
        h.app.run("midi.cc_add", json!({"clip":h.clip.0,"tick":tick,"channel":channel,"controller":controller,"value":value})).unwrap();
    }
    h.app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::Cc(64));
    h.frames();
    let l = &h.app.keys.layout;
    assert_eq!(l.cc.points.len(), 4);
    assert_eq!(l.cc.sustain.len(), 2);
    let x = |tick: i64| l.grid[0] + ((tick as f64 - l.scroll_ticks) * l.px_per_tick) as f32;
    assert!((l.cc.sustain[0][0] - x(480)).abs() < 0.1);
    assert!((l.cc.sustain[0][2] - x(960)).abs() < 0.1);
    assert!((l.cc.sustain[1][2] - x(l.clip_ticks)).abs() < 0.1);
    h.app.keys.cc.channel = 1;
    h.frames();
    assert_eq!(h.app.keys.layout.cc.points.len(), 1);
    assert_eq!(h.app.keys.layout.cc.sustain.len(), 1);
    h.app.keys.cc.channel = 0;
    h.app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::Cc(1));
    h.frames();
    assert_eq!(h.app.keys.layout.cc.points.len(), 1);
    assert!(h.app.keys.layout.cc.sustain.is_empty());
    h.click(h.pos(960, 90));
    assert_eq!(h.points().iter().filter(|c| c.kind == CtrlKind::Cc(1)).count(), 2);
    assert_eq!(h.points().iter().filter(|c| c.kind == CtrlKind::Cc(64)).count(), 5);
    let before = h.app.engine.undo_pushes();
    let from = h.pos(2400, 40);
    let to = h.pos(2880, 80);
    h.input("ui.drag", json!({"x":from.x,"y":from.y,"to_x":to.x,"to_y":to.y}));
    assert!(h.points().iter().any(|c| c.kind == CtrlKind::Cc(1) && c.tick == 2880 && (c.value - 80).abs() <= 1));
    assert_eq!(h.app.engine.undo_pushes(), before + 1);
}

// ---- the pitch bend lane (#676) ---------------------------------------------------------------

impl Harness {
    fn lane(&self) -> Rect {
        let v = self.app.keys.layout.velocity;
        Rect::from_min_max(pos2(v[0], v[1]), pos2(v[2], v[3]))
    }
    /// The point in the bend lane at `tick` and bend `v`.
    fn bend_pos(&self, tick: i64, v: i32) -> Pos2 {
        let l = &self.app.keys.layout;
        pos2(l.velocity[0] + ((tick as f64 - l.scroll_ticks) * l.px_per_tick) as f32, y_of(self.lane(), CtrlKind::PitchBend, v))
    }
    fn bends(&self) -> Vec<CtrlEvent> {
        self.points().into_iter().filter(|c| c.kind == CtrlKind::PitchBend).collect()
    }
    fn store(&mut self, ctrls: &[CtrlEvent]) {
        if let transit_model::ClipContent::Midi { sequence } = &mut self.app.engine.session_mut().find_clip_mut(self.clip).unwrap().content {
            sequence.ctrls = ctrls.to_vec();
            sequence.sort();
        }
        self.frames();
    }
    fn press(&mut self, r: R4) {
        self.click(pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0));
    }
    /// Presses at `at` and holds past egui's click time, so any move after it is a drag.
    fn hold(&mut self, at: Pos2) {
        self.app.synthetic.push(egui::Event::PointerMoved(at));
        self.app.synthetic.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        self.frames();
        self.frames();
    }
    fn release(&mut self, at: Pos2) {
        self.app.synthetic.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        self.frames();
    }
    /// A press at `at`, a move to `to` and a release, one event per frame: done in well under egui's
    /// click time, so egui calls it a click while the travel stays under its click distance.
    fn quick(&mut self, at: Pos2, to: Pos2) {
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        self.app.synthetic.extend([egui::Event::PointerMoved(at), button(at, true), egui::Event::PointerMoved(to), button(to, false)]);
        self.frames();
    }
    /// A drag too short for egui to call it one unless held: a one-point nudge.
    fn slow_drag(&mut self, from: Pos2, to: Pos2) {
        self.hold(from);
        self.app.synthetic.push(egui::Event::PointerMoved(to));
        self.frames();
        self.release(to);
    }
}

fn bend(tick: i64, value: i32) -> CtrlEvent {
    CtrlEvent { tick, channel: 0, kind: CtrlKind::PitchBend, value }
}

/// A recorded bend gesture (a fast rise, a dip below and back to rest) and a mod wheel point.
fn gesture() -> Vec<CtrlEvent> {
    let mut c: Vec<CtrlEvent> =
        [0, 1500, 4096, 8191, 6000, 0, -3000, -8192, -2000, 0].iter().enumerate().map(|(i, v)| bend(i as i64 * 60, *v)).collect();
    c.push(CtrlEvent { tick: 30, channel: 0, kind: CtrlKind::Cc(1), value: 99 });
    c
}

/// Fails on the base: the lane has no pitch bend kind and draws nothing for bends.
/// Negative control: `CtrlKind::PitchBend => -8192..=8191` becomes `0..=127` in `CtrlKind::values`
/// (the handles leave the lane and the center moves off the middle).
#[test]
fn a_recorded_bend_gesture_shows_around_the_center_line_at_each_scale() {
    for ppp in [1.0f32, 1.5, 2.0] {
        let mut h = Harness::new();
        h.ctx.set_pixels_per_point(ppp);
        h.store(&gesture());
        h.app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::PitchBend);
        h.frames();
        let lane = h.lane();
        let l = &h.app.keys.layout.cc;
        assert_eq!(l.points.len(), 10, "ppp {ppp}: every bend has a handle, the mod wheel point none");
        let center = l.center.expect("the bend lane draws its center line");
        assert!((center - (lane.max.y - 4.0 - (lane.height() - 8.0) * 8192.0 / 16383.0)).abs() < 0.01, "ppp {ppp}");
        assert!((center - lane.center().y).abs() < 0.5, "ppp {ppp}: no bend sits mid-lane");
        for ((_, r), c) in l.points.iter().zip(gesture().iter().filter(|c| c.kind == CtrlKind::PitchBend)) {
            let y = (r[1] + r[3]) / 2.0;
            assert!((y - y_of(lane, CtrlKind::PitchBend, c.value)).abs() < 0.5 / ppp, "ppp {ppp}: {c:?}");
            assert!(y >= lane.min.y + 4.0 - 0.01 && y <= lane.max.y - 4.0 + 0.01, "ppp {ppp}: inside the lane");
            assert_eq!(c.value > 0, y < center - 0.01, "ppp {ppp}: up is above the center");
        }
        assert_eq!(h.app.keys.cc.channel, 0);
    }
}

/// Fails on the base: no Pitch bend choice, and the bend commands are refused.
/// Negative control: in `point_drag`, never lock: the time-only move then picks up the hand's wobble.
#[test]
fn bend_lane_pointer_add_move_delete_ramp_and_undo_keep_14_bit_values() {
    let mut h = Harness::new();
    h.press(h.app.keys.layout.cc.selector);
    let choice = h.app.keys.layout.cc.choices.iter().find(|(k, _)| *k == LaneKind::Ctrl(CtrlKind::PitchBend)).unwrap().1;
    h.press(choice);
    assert_eq!(h.app.keys.cc.kind, LaneKind::Ctrl(CtrlKind::PitchBend));
    let lane = h.lane();
    let undo = h.app.engine.undo_pushes();
    h.click(h.bend_pos(480, 4096));
    assert_eq!(h.bends().len(), 1);
    let first = h.bends()[0];
    assert_eq!(first.tick, 480);
    assert_eq!(first.value, value_at(lane, CtrlKind::PitchBend, h.bend_pos(480, 4096).y));
    assert!((first.value - 4096).abs() <= 400, "{first:?}");
    assert_eq!(h.app.engine.undo_pushes(), undo + 1);
    // Set an exact 14-bit value, then move it in time only: the value is kept to the bit.
    h.app.run("midi.cc_edit", json!({"clip": h.clip.0, "kind": "pitch_bend", "index": 0, "value": 4097})).unwrap();
    h.frames();
    let (from, to) = (h.bend_pos(480, 4097), h.bend_pos(960, 4097));
    h.input("ui.drag", json!({"x": from.x, "y": from.y, "to_x": to.x, "to_y": from.y}));
    assert_eq!(h.bends(), [bend(960, 4097)]);
    // A vertical drag moves it by the distance dragged, not by a 7-bit re-reading.
    let from = h.bend_pos(960, 4097);
    h.input("ui.drag", json!({"x": from.x, "y": from.y, "to_x": from.x, "to_y": from.y - 10.0 - AXIS_LOCK}));
    let want = (4097.0 + 10.0 / (lane.height() - 8.0) * 16383.0).round() as i32;
    assert_eq!(h.bends(), [bend(960, want)]);
    // Shift-drag on empty space draws a ramp from the floor to the top: exact ends, one step.
    let pushes = h.app.engine.undo_pushes();
    let (a, b) = (h.bend_pos(1920, -8192), h.bend_pos(3360, 8191));
    h.input("ui.drag", json!({"x": a.x, "y": a.y, "to_x": b.x, "to_y": b.y, "shift": true}));
    assert_eq!(h.app.engine.undo_pushes(), pushes + 1, "{}", h.app.status);
    let ramp: Vec<CtrlEvent> = h.bends().into_iter().filter(|c| c.tick >= 1920).collect();
    assert!(ramp.len() >= 3, "{ramp:?}");
    assert_eq!((ramp[0].tick, ramp[0].value), (1920, -8192));
    assert_eq!(ramp.last().map(|c| (c.tick, c.value)), Some((3360, 8191)));
    assert!(ramp.windows(2).all(|w| w[0].tick < w[1].tick && w[0].value <= w[1].value));
    // Right-click deletes; undo brings back every value exactly.
    let before = h.bends();
    let p = h.bend_pos(960, want);
    h.input("ui.click", json!({"x": p.x, "y": p.y, "button": "secondary"}));
    assert_eq!(h.bends().len(), before.len() - 1);
    assert!(h.app.engine.undo());
    h.frames();
    assert_eq!(h.bends(), before);
    for _ in 0..4 {
        assert!(h.app.engine.undo());
    }
    h.frames();
    assert_eq!(h.bends(), [bend(480, first.value)]);
}

/// The values a bend lane point holds per point of travel.
fn per_point(lane: Rect) -> f32 {
    16383.0 / (lane.height() - 8.0)
}

/// The center snap follows what a musician expects (#676 review B1): a new bend snaps only when
/// drawn on the center line itself; a drag snaps when it crosses the center or comes into the band
/// from outside it; the readout says so while it holds.
/// Fails before the fix: a press one point off the line drew no bend (the old 3-point band), and
/// the old rule had no readout state. Negative control: in `drawn`, never snap (`if false && ..`):
/// the press on the center line then draws a small bend (the Alt test fails too).
#[test]
fn a_bend_snaps_to_center_when_drawn_on_the_line_or_dragged_across_or_into_the_band() {
    let mut h = Harness::new();
    h.store(&[bend(240, 2000), bend(1200, -2000)]);
    h.app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::PitchBend);
    h.frames();
    let lane = h.lane();
    let center = h.app.keys.layout.cc.center.unwrap();
    // Drawn on the line: no bend. One point off it: a bend of about one point's worth.
    h.click(pos2(h.bend_pos(2400, 0).x, center - 0.3));
    assert_eq!(h.bends()[2], bend(2400, 0), "drawn on the center line");
    h.click(pos2(h.bend_pos(3360, 0).x, center - 1.0));
    assert_eq!(h.bends()[3], bend(3360, value_at(lane, CtrlKind::PitchBend, center - 1.0)));
    assert!((h.bends()[3].value - per_point(lane).round() as i32).abs() <= 1, "{:?}", h.bends()[3]);
    // Into the band from outside, held: the readout says it snapped; released: no bend.
    let from = h.bend_pos(240, 2000);
    let into = pos2(from.x, from.y + 2000.0 / per_point(lane) - 1.0 + AXIS_LOCK);
    h.hold(from);
    h.app.synthetic.push(egui::Event::PointerMoved(into));
    h.frames();
    assert!(h.app.keys.layout.cc.snapped);
    let readout = h.app.keys.layout.cc.readout.clone().unwrap();
    assert!(readout.ends_with(" · 0 · value · snapped to center"), "{readout}");
    h.release(into);
    assert_eq!(h.bends()[0], bend(240, 0), "dragged into the band from outside");
    // Across the center into the band: no bend. Across and well past the band: kept as dragged.
    let from = h.bend_pos(1200, -2000);
    let up = 2000.0 / per_point(lane) + 1.0 + AXIS_LOCK;
    h.slow_drag(from, pos2(from.x, from.y - up));
    assert_eq!(h.bends()[1], bend(1200, 0), "dragged across the center");
    h.store(&[bend(1200, -2000)]);
    let from = h.bend_pos(1200, -2000);
    h.input("ui.drag", json!({"x": from.x, "y": from.y, "to_x": from.x, "to_y": from.y - 12.0 - AXIS_LOCK}));
    assert_eq!(h.bends(), [bend(1200, (-2000.0 + 12.0 * per_point(lane)).round() as i32)], "past the band the drag is kept");
}

/// A recorded small bend is never erased for being small: nudged one point down and back up it
/// returns to its exact value. Fails before the fix: +500 nudged down became 128, inside the old
/// 3-point band, and snapped to 0. Negative control: in `dragged`, snap any value that ends in the
/// band (`(crossed || !band(old) || true)`).
#[test]
fn a_small_recorded_bend_survives_a_one_point_nudge_down_and_up() {
    let mut h = Harness::new();
    h.store(&[bend(240, 500)]);
    h.app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::PitchBend);
    h.frames();
    let per = per_point(h.lane());
    let down = (500.0 - per).round() as i32;
    assert_eq!(down, 128, "500 - 16383/44 = 127.66");
    let from = h.bend_pos(240, 500);
    h.slow_drag(from, pos2(from.x, from.y + 1.0 + AXIS_LOCK));
    assert_eq!(h.bends(), [bend(240, down)], "one point down");
    let from = h.bend_pos(240, down);
    h.slow_drag(from, pos2(from.x, from.y - 1.0 - AXIS_LOCK));
    assert_eq!((down as f32 + per).round() as i32, 500);
    assert_eq!(h.bends(), [bend(240, 500)], "and back up: the exact value");
}

/// Alt bypasses the center snap for draw, drag and ramp. Fails before the fix: Alt meant nothing
/// in the lane. Negative control: `let free = false;` in `cc::lane`.
#[test]
fn alt_draws_drags_and_ramps_bends_without_the_center_snap() {
    let mut h = Harness::new();
    h.store(&[bend(240, 4000)]);
    h.app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::PitchBend);
    h.frames();
    let lane = h.lane();
    let center = h.app.keys.layout.cc.center.unwrap();
    let y = center - 0.3;
    let small = value_at(lane, CtrlKind::PitchBend, y);
    assert!(small > 0, "{small}");
    let p = pos2(h.bend_pos(1440, 0).x, y);
    h.input("ui.click", json!({"x": p.x, "y": p.y, "alt": true}));
    assert!(h.bends().contains(&bend(1440, small)), "Alt-drawn on the line keeps its value");
    let from = h.bend_pos(240, 4000);
    let to_y = from.y + 4000.0 / per_point(lane) - 1.0 + AXIS_LOCK;
    h.input("ui.drag", json!({"x": from.x, "y": from.y, "to_x": from.x, "to_y": to_y, "alt": true}));
    let want = (4000.0 - (to_y - from.y - AXIS_LOCK) * per_point(lane)).round() as i32;
    assert!(want != 0 && h.bends()[0] == bend(240, want), "Alt-dragged into the band: {:?} want {want}", h.bends());
    let (a, b) = (pos2(h.bend_pos(1920, 0).x, y), pos2(h.bend_pos(2880, 0).x, y));
    h.input("ui.drag", json!({"x": a.x, "y": a.y, "to_x": b.x, "to_y": b.y, "shift": true, "alt": true}));
    let ramp: Vec<CtrlEvent> = h.bends().into_iter().filter(|c| c.tick >= 1920).collect();
    assert!(ramp.len() >= 2 && ramp.iter().all(|c| c.value == small), "{ramp:?}");
    let (a, b) = (pos2(h.bend_pos(3000, 0).x, y), pos2(h.bend_pos(3600, 0).x, y));
    h.input("ui.drag", json!({"x": a.x, "y": a.y, "to_x": b.x, "to_y": b.y, "shift": true}));
    let ramp: Vec<CtrlEvent> = h.bends().into_iter().filter(|c| c.tick >= 3000).collect();
    assert!(ramp.len() >= 2 && ramp.iter().all(|c| c.value == 0), "without Alt the ramp's ends snap: {:?}", h.bends());
}

/// Fails on the base: no `bend_range` or `bend_text`. Negative control: in `bend_text`, drop
/// `/ 8192.0 * r` for `/ 8192.0 * 2.0` (a 12-semitone range then reads as 2).
#[test]
fn the_bend_readout_prints_semitones_from_the_instruments_bend_range_or_a_percentage() {
    assert_eq!(bend_text(4096, Some(2.0)), "+1.00 st · 4096");
    assert_eq!(bend_text(-8192, Some(12.0)), "−12.00 st · −8192");
    assert_eq!(bend_text(0, Some(2.0)), "0.00 st · 0");
    assert_eq!(bend_text(8191, None), "+100.0% · 8191");
    assert_eq!(bend_text(-4096, None), "−50.0% · −4096");
    assert_eq!(bend_text(0, None), "0.0% · 0");
    let mut h = Harness::new();
    let track = h.app.engine.session().find_clip(h.clip).unwrap().0;
    h.app.engine.session_mut().track_mut(track).unwrap().instrument = None;
    assert_eq!(bend_range(h.app.engine.session(), track), None);
    h.app.run("mix.instrument", json!({"track": track.0, "plugin": "macro_oscillator"})).unwrap();
    assert_eq!(bend_range(h.app.engine.session(), track), Some(2.0), "the default Bend Range");
    h.app.run("mix.instrument", json!({"track": track.0, "plugin": "macro_oscillator", "params": {"bend_range": 12.0}})).unwrap();
    assert_eq!(bend_range(h.app.engine.session(), track), Some(12.0));
    h.store(&[bend(0, 4096)]);
    h.app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::PitchBend);
    h.frames();
    let p = h.bend_pos(0, 4096);
    h.input("ui.move", json!({"x": p.x, "y": p.y}));
    assert_eq!(h.app.keys.layout.cc.readout.as_deref(), Some("+6.00 st · 4096"));
}

/// Opening the bend lane and pointing at it changes nothing that plays.
/// Negative control: in `choose`, add `let _ = app.run("midi.cc_add", json!({"clip": app.keys.clip.unwrap().0, "kind": "pitch_bend", "tick": 0, "value": 1}));`.
#[test]
fn opening_the_bend_lane_leaves_playback_and_the_undo_history_alone() {
    let mut h = Harness::new();
    let track = h.app.engine.session().find_clip(h.clip).unwrap().0;
    h.app.run("mix.instrument", json!({"track": track.0, "plugin": "macro_oscillator"})).unwrap();
    h.app.run("midi.note_add", json!({"clip": h.clip.0, "pitch": 60, "start_ticks": 0, "length_ticks": 1920})).unwrap();
    let mut c = gesture();
    c.push(CtrlEvent { tick: 0, channel: 1, kind: CtrlKind::PitchBend, value: 77 });
    h.store(&c);
    let render = |h: &Harness| transit_mix::render_range(h.app.engine.session(), transit_time::Range::new(0, 24000), 256);
    let (before, doc, pushes) = (render(&h), h.app.engine.session().clone(), h.app.engine.undo_pushes());
    h.press(h.app.keys.layout.cc.selector);
    let held = h.app.keys.layout.cc.held_choices;
    let choice = h.app.keys.layout.cc.choices[..held].iter().find(|(k, _)| *k == LaneKind::Ctrl(CtrlKind::PitchBend)).unwrap().1;
    h.press(choice);
    let p = h.bend_pos(120, 4096);
    h.input("ui.move", json!({"x": p.x, "y": p.y}));
    assert_eq!(h.app.keys.cc.kind, LaneKind::Ctrl(CtrlKind::PitchBend));
    assert_eq!(h.app.engine.undo_pushes(), pushes);
    assert_eq!(*h.app.engine.session(), doc);
    assert_eq!(render(&h), before);
}

/// The selector lists the kinds the clip holds first, with counts, and choosing one moves to a
/// channel that holds it. Fails on the base: the menu has only the fixed rows.
/// Negative control: in `selector`, drop the `if !holds.is_empty() { ... }` block.
#[test]
fn the_selector_offers_the_kinds_the_clip_holds_first_and_finds_their_channel() {
    let mut h = Harness::new();
    h.store(&[
        CtrlEvent { tick: 0, channel: 2, kind: CtrlKind::PitchBend, value: -100 },
        CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Cc(7), value: 100 },
        CtrlEvent { tick: 10, channel: 0, kind: CtrlKind::Cc(7), value: 90 },
        CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::ChannelPressure, value: 9 },
    ]);
    h.press(h.app.keys.layout.cc.selector);
    let l = &h.app.keys.layout.cc;
    assert_eq!(l.held_choices, 2);
    let first: Vec<LaneKind> = l.choices.iter().map(|(k, _)| *k).collect();
    assert_eq!(first[..2], [LaneKind::Ctrl(CtrlKind::PitchBend), LaneKind::Ctrl(CtrlKind::Cc(7))]);
    assert_eq!(first.iter().filter(|k| **k == LaneKind::Ctrl(CtrlKind::PitchBend)).count(), 1, "not listed twice");
    let r = l.choices[0].1;
    h.press(r);
    assert_eq!((h.app.keys.cc.kind, h.app.keys.cc.channel), (LaneKind::Ctrl(CtrlKind::PitchBend), 2));
    assert_eq!(h.app.keys.layout.cc.points.len(), 1);
}

// ---- "also in this clip" (#676) ----------------------------------------------------------------

fn performance() -> Vec<CtrlEvent> {
    let e = |tick, kind, value| CtrlEvent { tick, channel: 0, kind, value };
    vec![
        bend(0, 100),
        bend(60, 200),
        CtrlEvent { tick: 90, channel: 3, kind: CtrlKind::PitchBend, value: -5 },
        e(0, CtrlKind::ChannelPressure, 40),
        CtrlEvent { tick: 30, channel: 1, kind: CtrlKind::ChannelPressure, value: 50 },
        e(0, CtrlKind::PolyPressure(60), 10),
        e(0, CtrlKind::PolyPressure(64), 11),
        e(0, CtrlKind::Program, 5),
        e(0, CtrlKind::Cc(1), 64),
    ]
}

/// Fails on the base: there is no chip, and nothing deletes these kinds.
/// Negative control: in `also::unshown`, drop `.filter(|(kind, _)| lane.ctrl() != Some(*kind))`
/// (the bend lane then still lists bends).
#[test]
fn the_chip_names_each_kind_no_lane_shows_with_its_count_at_each_scale() {
    for ppp in [1.0f32, 1.5, 2.0] {
        let mut h = Harness::new();
        h.ctx.set_pixels_per_point(ppp);
        h.store(&performance());
        let a = &h.app.keys.layout.also;
        assert_eq!(a.kinds, [("pitch_bend", 3), ("channel_pressure", 2), ("poly_pressure", 2), ("program", 1)], "ppp {ppp}");
        assert_eq!(a.text, "Also: Bend 3 · Aftertouch 2 · Poly AT 2 · Program 1");
        let chip = a.chip.unwrap();
        let lane = h.lane();
        assert!((chip[2] - (lane.max.x - 4.0)).abs() <= 1.0 / ppp, "ppp {ppp}: right-aligned in the lane");
        assert!((chip[1] - (lane.min.y + 4.0)).abs() <= 1.0 / ppp, "ppp {ppp}: at the lane's top");
        assert!((chip[3] - chip[1] - also::CHIP_H).abs() <= 1.0 / ppp, "ppp {ppp}: chip {chip:?} lane {lane:?}");
        assert!(chip[0] > lane.min.x && chip[3] <= lane.max.y, "ppp {ppp}: inside the lane");
        h.app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::PitchBend);
        h.frames();
        assert_eq!(h.app.keys.layout.also.kinds, [("channel_pressure", 2), ("poly_pressure", 2), ("program", 1)], "ppp {ppp}: the lane shows bends");
    }
    let mut h = Harness::new();
    h.store(&[CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Cc(1), value: 1 }]);
    assert!(h.app.keys.layout.also.chip.is_none(), "control changes are offered by the selector, not the chip");
}

/// Fails on the base: no chip, no `midi.ctrl_clear`. Negative control: in `also::chip`, send
/// `"kind": "cc"` instead of `kind.name()`.
#[test]
fn the_chip_deletes_a_kind_in_one_undo_step_and_shows_bends_in_the_lane() {
    let mut h = Harness::new();
    h.store(&performance());
    let pushes = h.app.engine.undo_pushes();
    h.press(h.app.keys.layout.also.chip.unwrap());
    let r = h.app.keys.layout.also.delete.iter().find(|(k, _)| *k == "channel_pressure").unwrap().1;
    h.press(r);
    assert!(!h.points().iter().any(|c| c.kind == CtrlKind::ChannelPressure), "on every channel");
    assert_eq!(h.points().len(), performance().len() - 2);
    assert_eq!(h.app.engine.undo_pushes(), pushes + 1);
    assert_eq!(h.app.keys.layout.also.kinds, [("pitch_bend", 3), ("poly_pressure", 2), ("program", 1)]);
    for kind in ["poly_pressure", "program"] {
        h.press(h.app.keys.layout.also.chip.unwrap());
        let r = h.app.keys.layout.also.delete.iter().find(|(k, _)| *k == kind).unwrap().1;
        h.press(r);
    }
    assert_eq!(h.app.engine.undo_pushes(), pushes + 3);
    for _ in 0..3 {
        assert!(h.app.engine.undo());
    }
    h.frames();
    let mut want = performance();
    want.sort_by_key(|c| c.tick);
    assert_eq!(h.points(), want, "undo restores every event");
    h.press(h.app.keys.layout.also.chip.unwrap());
    h.press(h.app.keys.layout.also.show.unwrap());
    assert_eq!((h.app.keys.cc.kind, h.app.keys.cc.channel), (LaneKind::Ctrl(CtrlKind::PitchBend), 0));
    assert_eq!(h.app.keys.layout.cc.points.len(), 2);
}

// ---- precision and lane changes (#676, the maintainer's requirements of 2026-12-11) ---------------

impl Harness {
    fn sequence(&self) -> transit_midi::Sequence {
        let transit_model::ClipContent::Midi { sequence } = &self.app.engine.session().find_clip(self.clip).unwrap().1.content else {
            panic!("the harness clip is a MIDI clip")
        };
        sequence.clone()
    }
    fn bend_lane(&mut self) {
        self.app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::PitchBend);
        self.frames();
    }
}

/// "Existing pitch bend values must retain their full 14-bit precision unless explicitly edited":
/// pressing a point, hovering it, moving it in time (grid snap on and off, with a hand's wobble),
/// switching the lane away and back and duplicating the clip keep every value to the bit.
/// Negative control: in `point_drag`, never lock (the time move then takes the wobble's value).
#[test]
fn pressing_hovering_moving_in_time_and_copying_a_bend_keep_its_14_bits() {
    let mut h = Harness::new();
    let held = [bend(240, 4097), bend(1200, -1), bend(2160, 8191)];
    h.store(&held);
    h.bend_lane();
    let pushes = h.app.engine.undo_pushes();
    let p = h.bend_pos(240, 4097);
    h.input("ui.move", json!({"x": p.x, "y": p.y}));
    h.click(p);
    assert_eq!((h.bends(), h.app.engine.undo_pushes()), (held.to_vec(), pushes), "a hover and a press change nothing");
    // In time with the grid's snap: the tick lands on the grid, the value is kept.
    let to = pos2(h.bend_pos(487, 0).x + AXIS_LOCK, p.y + 0.6);
    h.input("ui.drag", json!({"x": p.x, "y": p.y, "to_x": to.x, "to_y": to.y}));
    assert_eq!(h.bends()[0], bend(480, 4097), "snapped in time, wobble ignored");
    // Without it: any tick, the same value.
    h.app.ui.keys.grid.snap_enabled = false;
    h.frames();
    let from = h.bend_pos(1200, -1);
    let to = pos2(h.bend_pos(1333, 0).x + AXIS_LOCK, from.y - 0.6);
    h.input("ui.drag", json!({"x": from.x, "y": from.y, "to_x": to.x, "to_y": to.y}));
    let moved = h.bends()[1];
    assert_eq!(moved.value, -1);
    assert!((moved.tick - 1333).abs() <= 2 && moved.tick != 1200, "{moved:?}");
    let after = h.bends();
    h.app.keys.cc.kind = LaneKind::Velocity;
    h.frames();
    h.bend_lane();
    assert_eq!(h.bends(), after, "switching the lane away and back");
    let track = h.app.engine.session().find_clip(h.clip).unwrap().0;
    h.app.run("edit.duplicate", json!({"tracks": [track.0], "start": 0, "end": 96000})).unwrap();
    let copies: Vec<Vec<CtrlEvent>> = h
        .app
        .engine
        .session()
        .track(track)
        .unwrap()
        .playlist()
        .unwrap()
        .clips
        .iter()
        .filter_map(|c| match &c.content {
            transit_model::ClipContent::Midi { sequence } => Some(sequence.ctrls.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(copies.len(), 2, "the clip and its duplicate");
    assert!(copies.iter().all(|c| *c == after), "{copies:?}");
}

/// "Expanding or collapsing the controller lane does not modify any stored values": opening it
/// on each kind, switching kind and channel and closing it (the lane is not resizable: its height
/// is fixed) leave the clip's sequence bit-identical and record no undo step.
/// Negative control: in `choose`, add a `midi.cc_add` of a bend at tick 0.
#[test]
fn opening_switching_and_closing_the_lane_change_no_stored_value_and_record_nothing() {
    let mut h = Harness::new();
    let mut held = performance();
    held.push(CtrlEvent { tick: 7, channel: 0, kind: CtrlKind::Cc(7), value: 101 });
    h.store(&held);
    let (before, pushes) = (h.sequence(), h.app.engine.undo_pushes());
    for kind in [CtrlKind::PitchBend, CtrlKind::Cc(7)] {
        h.press(h.app.keys.layout.cc.selector);
        let r = h.app.keys.layout.cc.choices.iter().find(|(k, _)| *k == LaneKind::Ctrl(kind)).unwrap().1;
        h.press(r);
        assert_eq!(h.app.keys.cc.kind, LaneKind::Ctrl(kind));
        let lane = h.lane();
        h.input("ui.move", json!({"x": lane.center().x, "y": lane.center().y}));
    }
    for channel in [3, 0] {
        h.app.keys.cc.channel = channel;
        h.frames();
    }
    h.press(h.app.keys.layout.cc.selector);
    let r = h.app.keys.layout.cc.choices.iter().find(|(k, _)| *k == LaneKind::Ctrl(CtrlKind::Cc(64))).unwrap().1;
    h.press(r);
    assert_eq!(h.app.keys.cc.kind, LaneKind::Ctrl(CtrlKind::Cc(64)), "a lane with nothing in it");
    h.app.keys.cc.kind = LaneKind::Velocity;
    h.frames();
    h.app.close_keys();
    h.frames();
    h.app.open_keys(h.clip);
    h.frames();
    h.bend_lane();
    assert_eq!(h.sequence(), before, "the sequence to the bit");
    assert_eq!(h.app.engine.undo_pushes(), pushes, "no undo step");
}

/// "Provide precise numeric entry": a double-click on a point types its value: raw, semitones
/// (nearest 14-bit value) or percent; Enter commits one undo step; the text it opened with writes
/// nothing; a value out of range is refused and the field stays open; Escape gives it up; a CC
/// point takes 0..127 the same way. Fails before: a double-click did nothing.
/// Negative control: in `cc::lane`, drop the `resp.double_clicked()` block.
#[test]
fn a_double_click_types_a_points_exact_value_in_one_undo_step() {
    let mut h = Harness::new();
    let track = h.app.engine.session().find_clip(h.clip).unwrap().0;
    h.app.run("mix.instrument", json!({"track": track.0, "plugin": "macro_oscillator", "params": {"bend_range": 12.0}})).unwrap();
    h.store(&[bend(240, 4097), CtrlEvent { tick: 240, channel: 0, kind: CtrlKind::Cc(1), value: 5 }]);
    h.bend_lane();
    let open = |h: &mut Harness, p: Pos2| h.input("ui.click", json!({"x": p.x, "y": p.y, "count": 2}));
    let pushes = h.app.engine.undo_pushes();
    let p = h.bend_pos(240, 4097);
    open(&mut h, p);
    let entry = h.app.keys.cc.entry.clone().expect("the field opens");
    assert_eq!(entry.text, "4097", "on the stored value, exactly");
    assert!(h.app.keys.layout.cc.entry.field.is_some());
    h.input("ui.key", json!({"key": "enter"}));
    assert!(h.app.keys.cc.entry.is_none());
    assert_eq!((h.bends(), h.app.engine.undo_pushes()), (vec![bend(240, 4097)], pushes), "Enter on the opening text writes nothing");
    let p = h.bend_pos(240, 4097);
    open(&mut h, p);
    h.input("ui.text", json!({"text": "1 st"}));
    assert_eq!(h.app.keys.layout.cc.entry.hint.as_deref(), Some("= 683"), "the value the text stores");
    h.input("ui.key", json!({"key": "enter"}));
    assert_eq!(h.bends(), [bend(240, 683)], "one semitone at a range of 12: the nearest 14-bit value");
    assert_eq!(h.app.engine.undo_pushes(), pushes + 1);
    let p = h.bend_pos(240, 683);
    open(&mut h, p);
    h.input("ui.text", json!({"text": "8192"}));
    h.input("ui.key", json!({"key": "enter"}));
    assert_eq!(h.bends(), [bend(240, 683)]);
    let entry = h.app.keys.cc.entry.clone().expect("a refused value keeps the field open");
    assert_eq!(entry.error.as_deref(), Some("value must be -8192..8191"));
    h.input("ui.key", json!({"key": "escape"}));
    assert!(h.app.keys.cc.entry.is_none());
    let p = h.bend_pos(240, 683);
    open(&mut h, p);
    h.input("ui.text", json!({"text": "-25%"}));
    h.input("ui.key", json!({"key": "enter"}));
    assert_eq!(h.bends(), [bend(240, -2048)]);
    assert_eq!(h.app.engine.undo_pushes(), pushes + 2);
    h.app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::Cc(1));
    h.frames();
    let p = h.pos(240, 5);
    open(&mut h, p);
    h.input("ui.text", json!({"text": "127"}));
    h.input("ui.key", json!({"key": "enter"}));
    assert!(h.points().contains(&CtrlEvent { tick: 240, channel: 0, kind: CtrlKind::Cc(1), value: 127 }));
    assert_eq!(h.app.engine.undo_pushes(), pushes + 3);
}

/// A point at tick 0 lies on the lane's left edge, half its grab over the key column's fields; a
/// point under the "also in this clip" chip lies under the chip. Both take their own presses
/// (#676 review B4). Fails before: the channel field and the chip took those presses.
/// Negative control: in `cc::lane`, `continue` for every point in the `over` loop.
#[test]
fn a_point_at_tick_0_and_a_point_under_the_chip_can_be_dragged() {
    let mut h = Harness::new();
    let held = [bend(0, 3000), CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::ChannelPressure, value: 9 }];
    h.store(&held);
    h.bend_lane();
    let lane = h.lane();
    let p = h.bend_pos(0, 3000);
    assert!((p.x - lane.min.x).abs() < 0.5, "tick 0 sits on the lane's edge");
    let from = pos2(lane.min.x - 3.0, p.y);
    h.input("ui.move", json!({"x": from.x, "y": from.y}));
    let to = pos2(h.bend_pos(480, 0).x, from.y);
    h.input("ui.drag", json!({"x": from.x, "y": from.y, "to_x": to.x, "to_y": to.y}));
    assert_eq!(h.bends(), [bend(480, 3000)], "taken from over the key column");
    // A point under the chip, at the lane's top right.
    let chip = h.app.keys.layout.also.chip.expect("the chip names the aftertouch");
    let x = (chip[0] + chip[2]) / 2.0;
    let l = &h.app.keys.layout;
    let tick = (f64::from(x - l.velocity[0]) / l.px_per_tick + l.scroll_ticks).round() as i64;
    h.app.run("midi.cc_edit", json!({"clip": h.clip.0, "kind": "pitch_bend", "index": 1, "tick": tick, "value": 8191})).unwrap();
    h.frames();
    let p = h.bend_pos(tick, 8191);
    assert!(Rect::from_min_max(pos2(chip[0], chip[1]), pos2(chip[2], chip[3])).expand(GRAB).contains(p));
    h.input("ui.move", json!({"x": p.x, "y": p.y}));
    h.input("ui.drag", json!({"x": p.x, "y": p.y, "to_x": p.x, "to_y": p.y + 10.0 + AXIS_LOCK}));
    let want = (8191.0 - 10.0 * per_point(lane)).round() as i32;
    // A drag straight down keeps the point's tick (here past the clip's end) to the bit.
    assert_eq!(h.bends(), [bend(tick, want)], "taken from under the chip");
    // The chip itself still opens away from the point (now at its middle height).
    h.click(pos2(chip[2] - 4.0, (chip[1] + chip[3]) / 2.0));
    assert!(!h.app.keys.layout.also.delete.is_empty(), "the chip's list opened");
}

// ---- Shift-drag ramps in every lane kind (#676: "keep it consistent across applicable lanes") -----

/// A control change lane ramps as the bend lane does: exact ends, one point per grid step, one
/// undo step, the kind's other points outside the span kept. Fails before the ramp gesture existed.
/// Negative control: in `cc::lane`, drop the `Drag::Ramp` arm of `drag_started`.
#[test]
fn shift_drag_draws_a_ramp_in_a_control_change_lane() {
    let mut h = Harness::new();
    h.store(&[CtrlEvent { tick: 3000, channel: 0, kind: CtrlKind::Cc(1), value: 9 }]);
    h.app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::Cc(1));
    h.frames();
    let pushes = h.app.engine.undo_pushes();
    let (a, b) = (h.pos(480, 0), h.pos(1440, 127));
    h.input("ui.drag", json!({"x": a.x, "y": a.y, "to_x": b.x, "to_y": b.y, "shift": true}));
    assert_eq!(h.app.engine.undo_pushes(), pushes + 1);
    let ramp: Vec<(i64, i32)> = h.points().iter().filter(|c| c.kind == CtrlKind::Cc(1)).map(|c| (c.tick, c.value)).collect();
    assert_eq!(ramp.first(), Some(&(480, 0)));
    assert!(ramp.contains(&(1440, 127)) && ramp.contains(&(3000, 9)), "{ramp:?}");
    assert!(ramp.len() >= 4 && ramp.windows(2).all(|w| w[0].0 < w[1].0), "{ramp:?}");
}

/// The velocity lane's ramp: every note whose stem lies between the line's ends takes the line's
/// velocity at its stem, in one undo step; a note outside it keeps its velocity; a Shift-press on a
/// stem still drags that note. Fails before: Shift-drag on empty space did nothing there.
/// Negative control: in `lane_input`, drop the `cc::velocity_ramp` call.
#[test]
fn shift_drag_draws_a_velocity_ramp_over_the_notes_it_spans() {
    let mut h = Harness::new();
    for start in [480, 960, 1440, 1920, 3360] {
        h.app.run("midi.note_add", json!({"clip": h.clip.0, "pitch": 60, "start_ticks": start, "length_ticks": 240, "velocity": 100})).unwrap();
    }
    h.frames();
    assert_eq!(h.app.keys.cc.kind, LaneKind::Velocity);
    let lane = h.lane();
    let stems: Vec<(i64, f32)> = h.app.keys.layout.notes.iter().map(|n| (n.start, n.vel_rect[0] + 1.5)).collect();
    let x = |tick: i64| h.bend_pos(tick, 0).x;
    let (a, b) = (pos2(x(240), lane.max.y - 6.0), pos2(x(2160), lane.min.y + 6.0));
    h.input("ui.drag", json!({"x": a.x, "y": a.y, "to_x": b.x, "to_y": b.y, "shift": true}));
    let at =
        |sx: f32| (((lane.max.y - (a.y + (b.y - a.y) * (sx - a.x) / (b.x - a.x))) / (lane.height() - 6.0)) * 127.0).round().clamp(1.0, 127.0) as u8;
    let mut notes = h.sequence().notes;
    notes.sort_by_key(|n| n.start);
    for (n, (start, sx)) in notes.iter().zip(&stems) {
        assert_eq!(n.start, *start);
        let want = if *start <= 1920 { at(*sx) } else { 100 };
        assert_eq!(n.velocity, want, "the note at {start}");
    }
    assert!(notes[0].velocity < notes[3].velocity, "a rising line: {notes:?}");
    // The note edits merge into one undo step: one undo gives every velocity back.
    assert!(h.app.engine.undo());
    h.frames();
    assert!(h.sequence().notes.iter().all(|n| n.velocity == 100), "{:?}", h.sequence().notes);
}

// ---- the drag axis, the field's commit, the press areas (#676) -------------------------------------

impl Harness {
    /// Presses at `at` with `mods`, then moves the pointer to each of `moves` (relative to `at`) in
    /// turn, one frame each, without letting go. Returns where the pointer ended.
    fn press_and_move(&mut self, at: Pos2, mods: egui::Modifiers, moves: &[egui::Vec2]) -> Pos2 {
        self.app.synthetic.push(egui::Event::PointerMoved(at));
        self.app.synthetic.push(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: mods });
        let mut end = at;
        for d in moves {
            end = at + *d;
            self.app.synthetic.push(egui::Event::PointerMoved(end));
        }
        self.frames();
        end
    }
}

/// The point-drag rule (#676; decided by the maintainer 2026-12-12): the first `AXIS_LOCK` of
/// travel picks the axis and it stays locked. A long drag in time keeps the value to the bit at
/// every scale whatever the vertical wobble after the lock (1200, outside the center band, is the
/// case a looser rule snapped to no bend). Negative control: in `point_drag`, never lock (move
/// both axes freely past the dead zone).
#[test]
fn a_drag_locked_to_time_keeps_a_bends_value_whatever_the_wobble_after_the_lock() {
    for ppp in [1.0f32, 1.5, 2.0] {
        for value in [4097, 1200, -1489] {
            for wobble in [0.6f32, 1.0, 1.333, 2.0, 5.0, -5.0] {
                let mut h = Harness::new();
                h.ctx.set_pixels_per_point(ppp);
                h.store(&[bend(240, value)]);
                h.bend_lane();
                let from = h.bend_pos(240, value);
                let end = h.press_and_move(from, Default::default(), &[vec2(4.0, 0.0), vec2(30.0, wobble), vec2(60.0, wobble)]);
                assert_eq!(h.app.keys.layout.cc.axis, Some(DragAxis::Time), "ppp {ppp} wobble {wobble}");
                assert!(h.app.keys.layout.cc.readout.clone().unwrap_or_default().contains("· time"), "the readout names the axis");
                h.release(end);
                let got = h.bends();
                assert_eq!(got.len(), 1, "ppp {ppp} value {value} wobble {wobble}");
                assert_eq!(got[0].value, value, "ppp {ppp} wobble {wobble}: the value is kept to the bit");
                assert!(got[0].tick > 240, "ppp {ppp} wobble {wobble}: it moved in time: {got:?}");
            }
        }
    }
}

/// A drag locked to the value keeps the point's tick to the bit, even off the grid and with a
/// sideways wobble. Negative control: in `point_drag`, never lock (the tick then follows the wobble).
#[test]
fn a_drag_locked_to_the_value_keeps_an_off_grid_tick_at_every_scale_and_wobble() {
    for ppp in [1.0f32, 1.5, 2.0] {
        for wobble in [0.6f32, 1.0, 1.333, 2.0, 5.0, -5.0] {
            let mut h = Harness::new();
            h.ctx.set_pixels_per_point(ppp);
            h.store(&[bend(1333, 2000)]);
            h.bend_lane();
            let per = per_point(h.lane());
            let from = h.bend_pos(1333, 2000);
            let end = h.press_and_move(from, Default::default(), &[vec2(0.0, -4.0), vec2(wobble, -8.0), vec2(wobble, -12.0 - AXIS_LOCK)]);
            h.release(end);
            let want = (2000.0 + 12.0 * per).round() as i32;
            assert_eq!(h.bends(), [bend(1333, want)], "ppp {ppp} wobble {wobble}");
        }
    }
}

/// The stated cost: a wobble in the first `AXIS_LOCK` that makes the vertical travel the larger
/// picks the VALUE axis, and the readout says so; Escape before the release, or undo after it,
/// restores the point exactly. A tie picks time.
#[test]
fn an_early_vertical_wobble_picks_the_value_axis_and_escape_or_undo_restores_it() {
    let mut h = Harness::new();
    h.store(&[bend(1333, 2000)]);
    h.bend_lane();
    let per = per_point(h.lane());
    let from = h.bend_pos(1333, 2000);
    let end = h.press_and_move(from, Default::default(), &[vec2(1.0, 3.0), vec2(60.0, 3.0)]);
    assert_eq!(h.app.keys.layout.cc.axis, Some(DragAxis::Value));
    assert!(h.app.keys.layout.cc.readout.clone().unwrap_or_default().contains("· value"));
    h.input("ui.key", json!({"key": "escape"}));
    h.release(end);
    assert_eq!(h.bends(), [bend(1333, 2000)], "Escape cancels the drag: nothing committed");
    assert!(h.app.keys.clip.is_some(), "Escape cancelled the drag, it did not close the piano roll");
    let pushes = h.app.engine.undo_pushes();
    let end = h.press_and_move(from, Default::default(), &[vec2(1.0, 3.0), vec2(60.0, 3.0)]);
    h.release(end);
    assert_eq!(h.bends(), [bend(1333, (2000.0 - per).round() as i32)], "the value moved by the travel past the dead zone, the tick held");
    assert_eq!(h.app.engine.undo_pushes(), pushes + 1);
    assert!(h.app.engine.undo());
    h.frames();
    assert_eq!(h.bends(), [bend(1333, 2000)], "undo restores it exactly");
    // A tie goes to time, the safe axis: a later vertical move changes nothing.
    let end = h.press_and_move(from, Default::default(), &[vec2(1.5, -1.5), vec2(1.5, -20.0)]);
    assert_eq!(h.app.keys.layout.cc.axis, Some(DragAxis::Time));
    h.release(end);
    assert_eq!(h.bends()[0].value, 2000);
}

/// Ctrl (Command on macOS) held at pointer-down frees both axes, each with its own dead zone;
/// pressing it mid-drag changes nothing. Negative control: read the modifier on every frame of the
/// drag instead of at the press (the mid-drag case then frees the value).
#[test]
fn ctrl_at_the_press_moves_time_and_value_together_and_mid_drag_changes_nothing() {
    let mut h = Harness::new();
    h.app.ui.keys.grid.snap_enabled = false;
    h.store(&[bend(1333, 2000)]);
    h.bend_lane();
    let per = per_point(h.lane());
    let ctrl = egui::Modifiers::COMMAND;
    let from = h.bend_pos(1333, 2000);
    // Inside both dead zones: nothing moves.
    let end = h.press_and_move(from, ctrl, &[vec2(1.5, -1.5)]);
    assert_eq!(h.app.keys.layout.cc.axis, Some(DragAxis::Both));
    h.release(end);
    assert_eq!(h.bends(), [bend(1333, 2000)]);
    // A diagonal: both move, each by its travel past the dead zone.
    let end = h.press_and_move(from, ctrl, &[vec2(20.0, -5.0), vec2(40.0, -10.0)]);
    h.release(end);
    let got = h.bends()[0];
    assert_eq!(got.value, (2000.0 + 8.0 * per).round() as i32);
    let want_x = h.bend_pos(1333, 0).x + 38.0;
    assert!((h.bend_pos(got.tick, 0).x - want_x).abs() < 0.5, "{got:?}");
    // Ctrl only in the value's dead zone: the tick moves, the value holds.
    h.store(&[bend(1333, 2000)]);
    let end = h.press_and_move(from, ctrl, &[vec2(40.0, -1.5)]);
    h.release(end);
    assert_eq!(h.bends()[0].value, 2000);
    // Ctrl pressed mid-drag: the gesture stays locked to time.
    h.store(&[bend(1333, 2000)]);
    h.app.synthetic.push(egui::Event::PointerMoved(from));
    h.app.synthetic.push(egui::Event::PointerButton {
        pos: from,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Default::default(),
    });
    h.app.synthetic.push(egui::Event::PointerMoved(from + vec2(6.0, 0.0)));
    h.app.synthetic.push(egui::Event::ModifiersChanged(ctrl));
    h.app.synthetic.push(egui::Event::PointerMoved(from + vec2(40.0, -10.0)));
    h.frames();
    assert_eq!(h.app.keys.layout.cc.axis, Some(DragAxis::Time));
    h.release(from + vec2(40.0, -10.0));
    assert_eq!(h.bends()[0].value, 2000, "Ctrl pressed after the press frees nothing");
}

/// A drag whose lane moves under it (here the roll scrolls) is cancelled without committing.
/// Negative control: drop the geometry check (the drag then commits at the release).
#[test]
fn a_point_drag_is_cancelled_when_the_lane_moves_under_it() {
    let mut h = Harness::new();
    h.store(&[bend(1333, 2000)]);
    h.bend_lane();
    let pushes = h.app.engine.undo_pushes();
    let from = h.bend_pos(1333, 2000);
    let end = h.press_and_move(from, Default::default(), &[vec2(10.0, 0.0), vec2(30.0, 0.0)]);
    h.app.keys.scroll += 240.0;
    h.frames();
    h.release(end);
    assert_eq!((h.bends(), h.app.engine.undo_pushes()), (vec![bend(1333, 2000)], pushes));
}

/// The value field commits before the lane acts on the press that ends it, against the point it
/// was opened on, never another one the same frame's press added or removed. A click on empty lane
/// space while typing only commits: no new point is drawn under it (the click was to leave the
/// field). A right-click on another point only commits too. Fails before: the click drew a point at 480, the typed value went to it, and
/// the point at 960 kept 4097. Negative control: in `cc::lane`, ignore the field's result (do not
/// return) and call `field` after the click handling, as before.
#[test]
fn a_click_away_commits_the_typed_value_to_its_own_point_and_only_commits() {
    let mut h = Harness::new();
    let track = h.app.engine.session().find_clip(h.clip).unwrap().0;
    h.app.run("mix.instrument", json!({"track": track.0, "plugin": "macro_oscillator", "params": {"bend_range": 12.0}})).unwrap();
    h.store(&[bend(0, 0), bend(960, 4097)]);
    h.bend_lane();
    let pushes = h.app.engine.undo_pushes();
    let p = h.bend_pos(960, 4097);
    h.input("ui.click", json!({"x": p.x, "y": p.y, "count": 2}));
    h.input("ui.text", json!({"text": "1 st"}));
    let away = h.bend_pos(480, -3000);
    h.click(away);
    assert!(h.app.keys.cc.entry.is_none());
    assert_eq!(h.bends(), [bend(0, 0), bend(960, 683)], "the typed point took the value; the click drew nothing");
    assert_eq!(h.app.engine.undo_pushes(), pushes + 1);
    // A right-click on the earlier point while typing: it commits and deletes nothing. (A second
    // double-click a second after the first is a fresh double-click for egui.)
    h.frames();
    h.frames();
    let p = h.bend_pos(960, 683);
    h.input("ui.click", json!({"x": p.x, "y": p.y, "count": 2}));
    h.input("ui.text", json!({"text": "-2 st"}));
    assert_eq!(h.app.keys.cc.entry.as_ref().map(|e| e.text.as_str()), Some("-2 st"), "the field is open on the typed text");
    let first = h.bend_pos(0, 0);
    h.input("ui.click", json!({"x": first.x + 2.0, "y": first.y, "button": "secondary"}));
    assert!(h.app.keys.cc.entry.is_none());
    assert_eq!(h.bends(), [bend(0, 0), bend(960, -1365)]);
}

/// The field finds its point in the live session: another edit that moves the point in the list
/// does not send the value elsewhere, and a point that is gone discards the entry and says so.
/// Negative control: in `locate`, return `Some(e.index)` unchecked.
#[test]
fn the_value_field_finds_its_point_after_other_edits_and_drops_a_point_that_is_gone() {
    let mut h = Harness::new();
    h.store(&[bend(960, 4097)]);
    h.bend_lane();
    let p = h.bend_pos(960, 4097);
    h.input("ui.click", json!({"x": p.x, "y": p.y, "count": 2}));
    h.input("ui.text", json!({"text": "100"}));
    // Another view adds an earlier point: the typed point moves from index 0 to 1.
    h.app.run("midi.cc_add", json!({"clip": h.clip.0, "kind": "pitch_bend", "tick": 100, "value": -5})).unwrap();
    h.frames();
    h.input("ui.key", json!({"key": "enter"}));
    assert_eq!(h.bends(), [bend(100, -5), bend(960, 100)]);
    let p = h.bend_pos(960, 100);
    h.input("ui.click", json!({"x": p.x, "y": p.y, "count": 2}));
    h.input("ui.text", json!({"text": "200"}));
    h.app.run("midi.cc_delete", json!({"clip": h.clip.0, "kind": "pitch_bend", "index": 1})).unwrap();
    h.frames();
    assert!(h.app.keys.cc.entry.is_none(), "the entry is dropped");
    assert_eq!(h.bends(), [bend(100, -5)], "nothing else was edited");
    assert!(h.app.status.last_text().contains("gone"), "{}", h.app.status.last_text());
}

/// A point at the lane's left edge, or under the chip, takes presses on its dot only: the lane
/// selector, the channel field and the chip keep the rest of their own press areas (a point's
/// 14-point grab square used to take them). Fails before: a press 6 points from the point's center on
/// the selector or the chip grabbed the point. Negative control: size the point's press area by
/// `GRAB` instead of `DOT` (each half fails).
#[test]
fn the_selector_and_the_chip_keep_their_presses_beside_a_point() {
    let mut h = Harness::new();
    h.bend_lane();
    let lane = h.lane();
    let sel = h.app.keys.layout.cc.selector;
    let y = (sel[1] + sel[3]) / 2.0;
    let value = value_at(lane, CtrlKind::PitchBend, y);
    h.store(&[bend(0, value), CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::ChannelPressure, value: 9 }]);
    let before = h.bends();
    assert!((h.bend_pos(0, value).x - lane.min.x).abs() < 0.5 && (h.bend_pos(0, value).y - y).abs() < 0.5);
    h.click(pos2(lane.min.x - 6.0, y));
    assert!(!h.app.keys.layout.cc.choices.is_empty(), "the selector opened");
    h.input("ui.key", json!({"key": "escape"}));
    assert_eq!(h.bends(), before);
    // The chip: a point under its top half; a press 6 points below the point's center opens it.
    let chip = h.app.keys.layout.also.chip.expect("the chip names the aftertouch");
    let x = chip[0] + 10.0;
    let l = &h.app.keys.layout;
    let tick = (f64::from(x - l.velocity[0]) / l.px_per_tick + l.scroll_ticks).round() as i64;
    let top = value_at(lane, CtrlKind::PitchBend, chip[1] + 5.0);
    h.app.run("midi.cc_add", json!({"clip": h.clip.0, "kind": "pitch_bend", "tick": tick, "value": top})).unwrap();
    h.frames();
    let p = h.bend_pos(tick, top);
    let press = pos2(p.x, p.y + 6.0);
    assert!(press.y < chip[3] && press.y > chip[1]);
    h.input("ui.move", json!({"x": press.x, "y": press.y}));
    h.click(press);
    assert!(!h.app.keys.layout.also.delete.is_empty(), "the chip opened");
}

/// A release egui calls a click (a short, quick press) never moves a point, whatever little travel
/// the hand made, and draws nothing new under it; a real drag commits exactly what its preview
/// showed. Both lanes are driven by a real press, move and release. Negative control: commit on
/// `resp.clicked()` as well (the 3- and 5-point clicks then move the bend and the CC point).
#[test]
fn a_click_on_a_point_never_moves_it_and_a_drag_commits_its_preview() {
    for ppp in [1.0f32, 1.5, 2.0] {
        for travel in [0.0f32, 1.0, 3.0, 5.0] {
            let mut h = Harness::new();
            h.ctx.set_pixels_per_point(ppp);
            let held = [bend(240, 1200), CtrlEvent { tick: 960, channel: 0, kind: CtrlKind::Cc(64), value: 64 }];
            h.store(&held);
            h.bend_lane();
            let pushes = h.app.engine.undo_pushes();
            let p = h.bend_pos(240, 1200);
            h.quick(p, p - vec2(0.0, travel));
            assert_eq!((h.points(), h.app.engine.undo_pushes()), (held.to_vec(), pushes), "ppp {ppp} travel {travel}: a click changes nothing");
            // The same on the control change lane.
            h.app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::Cc(64));
            h.frames();
            let q = h.pos(960, 64);
            h.quick(q, q - vec2(0.0, travel));
            assert_eq!((h.points(), h.app.engine.undo_pushes()), (held.to_vec(), pushes), "ppp {ppp} travel {travel}: CC click");
        }
    }
    // A real drag (held past egui's click time) commits what the preview showed.
    let mut h = Harness::new();
    h.store(&[bend(240, 1200)]);
    h.bend_lane();
    let p = h.bend_pos(240, 1200);
    h.hold(p);
    h.app.synthetic.push(egui::Event::PointerMoved(p - vec2(0.0, 20.0)));
    h.frames();
    let shown = h.app.keys.layout.cc.landing.expect("the preview is drawn");
    h.release(p - vec2(0.0, 20.0));
    assert_eq!(h.bends(), [shown], "the drag committed what its preview showed");
    assert_ne!(shown.value, 1200);
}

/// A point dragged in time past its neighbor or onto it: both points stay, none is lost or
/// duplicated, and the list is in time order (here the point comes from the left, so on the
/// neighbor's tick it sorts before it: the sort is stable and the moved point keeps its place). Negative control: in `cc::lane`, commit the old tick on the release
/// (the move in time is lost).
#[test]
fn a_point_dragged_past_or_onto_its_neighbor_keeps_both_points_in_order() {
    let mut h = Harness::new();
    h.store(&[bend(480, 1000), bend(960, 2000)]);
    h.bend_lane();
    let from = h.bend_pos(480, 1000);
    let to = pos2(h.bend_pos(1440, 0).x + AXIS_LOCK, from.y);
    h.input("ui.drag", json!({"x": from.x, "y": from.y, "to_x": to.x, "to_y": to.y}));
    assert_eq!(h.bends(), [bend(960, 2000), bend(1440, 1000)], "past its neighbor");
    h.store(&[bend(480, 1000), bend(960, 2000)]);
    let to = pos2(h.bend_pos(960, 0).x + AXIS_LOCK, from.y);
    h.input("ui.drag", json!({"x": from.x, "y": from.y, "to_x": to.x, "to_y": to.y}));
    assert_eq!(h.bends(), [bend(960, 1000), bend(960, 2000)], "onto its neighbor: both kept");
}

/// The preview ring and readout show only once egui has decided the gesture is a drag, so what is
/// previewed is always what a release commits: a 4-point nudge held under egui's click time shows
/// nothing and commits nothing; the same nudge held past it shows the ring and commits what it
/// showed. On the bend and CC lanes at 1.0, 1.5 and 2.0 points per pixel. Negative control: drop
/// the `could_any_button_be_click` term from `previewing` in `cc::lane` (the ring shows under the
/// click time).
#[test]
fn a_point_preview_shows_only_once_the_press_can_no_longer_be_a_click() {
    let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    for ppp in [1.0f32, 1.5, 2.0] {
        for cc in [false, true] {
            for held_past in [false, true] {
                let mut h = Harness::new();
                h.ctx.set_pixels_per_point(ppp);
                let stored = if cc { CtrlEvent { tick: 960, channel: 0, kind: CtrlKind::Cc(64), value: 64 } } else { bend(240, 1200) };
                h.store(&[stored]);
                h.bend_lane();
                if cc {
                    h.app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::Cc(64));
                    h.frames();
                }
                let pushes = h.app.engine.undo_pushes();
                let p = if cc { h.pos(960, 64) } else { h.bend_pos(240, 1200) };
                let to = p - vec2(0.0, 4.0);
                h.app.synthetic.extend([egui::Event::PointerMoved(p), button(p, true), egui::Event::PointerMoved(to)]);
                h.frames();
                let what = format!("ppp {ppp}, {} lane, held past the click time: {held_past}", if cc { "CC" } else { "bend" });
                if held_past {
                    h.frames();
                }
                let shown = h.app.keys.layout.cc.landing;
                let readout = h.app.keys.layout.cc.readout.clone().unwrap_or_default();
                h.app.synthetic.push(button(to, false));
                h.frames();
                if held_past {
                    let shown = shown.unwrap_or_else(|| panic!("{what}: the ring shows"));
                    assert!(readout.contains("· value"), "{what}: the readout names the axis: {readout}");
                    assert_ne!(shown.value, stored.value, "{what}");
                    assert_eq!(h.points(), [shown], "{what}: the release commits what the ring showed");
                } else {
                    assert_eq!(shown, None, "{what}: no ring under the click time");
                    assert!(!readout.contains("· value"), "{what}: no drag readout: {readout}");
                    assert_eq!((h.points(), h.app.engine.undo_pushes()), (vec![stored], pushes), "{what}: nothing committed");
                }
            }
        }
    }
}

/// In the part of a trimmed loop's cycle before the clip's start (#988) a click draws under the
/// pointer, a drag up changes a point's value and not its time, and a sideways drag moves it as far
/// as dragged.
#[test]
fn controller_points_before_the_clip_start_are_edited_where_they_are() {
    const Q: i64 = transit_time::TICKS_PER_QUARTER;
    let mut h = Harness::new();
    let clip = h.clip.0;
    // A one-bar loop trimmed three quarters into bar 2: its cycle runs from -3 to 1 quarters.
    h.app.run("clip.set_loop", json!({"clip": clip, "start": 0, "end": 96_000})).unwrap();
    h.app.run("clip.loop_to", json!({"clip": clip, "to": 384_000})).unwrap();
    h.app.run("edit.trim_clip", json!({"clip": clip, "start": 168_000})).unwrap();
    assert!(h.app.open_keys(h.clip));
    h.app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::Cc(1));
    h.frames();
    let only = |h: &Harness| {
        let points = h.points();
        assert_eq!(points.len(), 1, "{points:?}");
        (points[0].tick, points[0].value)
    };
    h.click(h.pos(-2 * Q, 40));
    let (tick, value) = only(&h);
    assert_eq!(tick, -2 * Q, "drawn under the pointer");
    let (from, to) = (h.pos(-2 * Q, value), h.pos(-2 * Q, 90));
    h.input("ui.drag", json!({"x": from.x, "y": from.y, "to_x": to.x, "to_y": to.y}));
    let (tick, raised) = only(&h);
    assert_eq!(tick, -2 * Q, "the value alone");
    assert!(raised > value, "{raised}");
    let (from, to) = (h.pos(-2 * Q, raised), h.pos(-Q, raised));
    h.input("ui.drag", json!({"x": from.x, "y": from.y, "to_x": to.x, "to_y": to.y}));
    assert_eq!(only(&h), (-Q, raised), "a quarter later");
    assert!(h.app.engine.undo());
    h.frames();
    assert_eq!(only(&h), (-2 * Q, raised));
}
