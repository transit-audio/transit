//! The External Instrument card as accepted (ADR 0020; design language: Device chain › Settings
//! rows in a card, Card status row, Figure in force): its rows on the redline at 100 and 150
//! percent, each state of the mockup (not measured as a warning, measured, measuring with the return
//! level, manual with Use <figure>, nothing chosen, a missing return), and its dropdowns opening
//! upward from the bottom pane and taking the keyboard as the menu button does. Measure is faked.

use crate::external_card::ExternalView;
use crate::external_measure::FakeMeasure;
use crate::tests::*;
use egui::epaint::ClippedShape;
use egui::{Event, Key, Pos2, Rect, Shape, pos2, vec2};
use transit_playback::external_probe::{MeasureError, Measured, Progress};

/// A desktop window at 100 percent, and the maintainer's 1920 × 1080 display at 150 percent.
const CASES: [(f32, [f32; 2]); 2] = [(1.0, [1366.0, 768.0]), (1.5, [1280.0, 720.0])];

struct Rig {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    t: TrackId,
    window: [f32; 2],
    shapes: Vec<ClippedShape>,
    /// The platform output's events of every frame since the last [`Rig::take_events`].
    events: Vec<egui::output::OutputEvent>,
}

impl Rig {
    /// A Model D track: External Instrument returning on In 1 of a duplex two-in, two-out device,
    /// MIDI to "MODEL D" channel 1, the Devices pane showing its card, a fake Measure on a device
    /// running 64 frames; drawn at `ppp` in `window` points.
    fn new((ppp, window): (f32, [f32; 2])) -> Self {
        let mut app = app();
        app.engine.set_io_map(transit_model::IoMap::for_device("ASIO", "Focusrite USB ASIO", 2, 2));
        let t = new_track(&mut app, json!({"kind": "instrument", "name": "Model D"}));
        app.run("instrument.external", json!({"track": t.0, "port": {"backend": "winmm", "name": "MODEL D"}, "channel": 1, "return": "In 1"}))
            .unwrap();
        app.external_measure.fake = Some(FakeMeasure { buffer: Some(64), ..FakeMeasure::default() });
        app.ui.show_devices = true;
        app.focus(t);
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::bundled_for_tests());
        let mut rig = Rig { app, ctx, time: 0.0, t, window, shapes: Vec::new(), events: Vec::new() };
        rig.frames(3);
        rig.ctx.set_pixels_per_point(ppp);
        rig.frames(4);
        assert_eq!(rig.ctx.pixels_per_point(), ppp);
        rig
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.window[0], self.window[1]))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        self.app.raw_input_hook(&mut raw);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        self.shapes = out.shapes;
        self.events.extend(out.platform_output.events);
    }

    /// Frames over `secs` of the stepped clock, a second a frame: nothing on a timer may act.
    fn wait(&mut self, secs: usize) {
        for _ in 0..secs {
            self.time += 1.0;
            self.frame(Vec::new());
        }
    }

    /// Measure, and the run fails with `e`.
    fn fail(&mut self, e: MeasureError) {
        self.click(self.card().external_measure);
        self.app.external_measure.fake.as_mut().unwrap().result = Some(Err(e));
        self.frames(3);
    }

    /// The device's buffer is now `b` (Audio Devices).
    fn buffer(&mut self, b: u32) {
        self.app.external_measure.fake.as_mut().unwrap().buffer = Some(b);
        self.frames(3);
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(Vec::new());
        }
    }

    fn key(&mut self, key: Key) {
        let m = egui::Modifiers::NONE;
        self.frame(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: m }]);
        self.frame(vec![Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: m }]);
        self.frames(2);
    }

    /// A key held down: one press, `repeats` OS key-repeat presses (one per frame), the release.
    fn held(&mut self, key: Key, repeats: usize) {
        let m = egui::Modifiers::NONE;
        let ev = |pressed, repeat| Event::Key { key, physical_key: None, pressed, repeat, modifiers: m };
        self.frame(vec![ev(true, false)]);
        for _ in 0..repeats {
            self.frame(vec![ev(true, true)]);
        }
        self.frame(vec![ev(false, false)]);
        self.frames(2);
    }

    fn card(&self) -> crate::mixer::DeviceCard {
        self.app.mixer.devices.cards.iter().find(|c| c.slot.is_none()).cloned().expect("the instrument card")
    }

    fn view(&self) -> ExternalView {
        self.card().external.expect("the External Instrument's view")
    }

    fn click(&mut self, r: [f32; 4]) {
        assert_ne!(r, [0.0; 4], "nothing to click");
        click(&mut self.app, mid(r));
        self.frames(6);
    }

    fn focus(&mut self, id: Option<egui::Id>) {
        let id = id.expect("the control's widget");
        self.ctx.memory_mut(|m| m.request_focus(id));
        self.frames(2);
        assert!(self.ctx.memory(|m| m.has_focus(id)), "the control has the keyboard");
    }

    fn measure(&mut self, frames: u32, spread: f64) {
        self.click(self.card().external_measure);
        self.app.external_measure.fake.as_mut().unwrap().result =
            Some(Ok(Measured { frames, spread, found: 8, sent: 8, latencies: vec![u64::from(frames); 8], backlog: None, term: false }));
        self.frames(3);
    }

    /// The text shapes painted with exactly `text`: (rect, elided).
    fn texts(&self, text: &str) -> Vec<(Rect, bool)> {
        let mut out = Vec::new();
        fn walk(s: &Shape, text: &str, out: &mut Vec<(Rect, bool)>) {
            match s {
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, text, out)),
                Shape::Text(t) if t.galley.text() == text => out.push((t.galley.rect.translate(t.pos.to_vec2()), t.galley.elided)),
                _ => {}
            }
        }
        self.shapes.iter().for_each(|c| walk(&c.shape, text, &mut out));
        out
    }

    fn manual(&self) -> Option<f32> {
        self.app.engine.session().track(self.t).and_then(|t| t.external_instrument()).and_then(transit_model::ExternalInstrument::manual_ms)
    }

    fn ret(&self) -> String {
        self.app.engine.session().track(self.t).and_then(|t| t.external_instrument()).map(|e| e.ret.clone()).unwrap_or_default()
    }
}

fn rect(r: [f32; 4]) -> Rect {
    Rect::from_min_max(pos2(r[0], r[1]), pos2(r[2], r[3]))
}

fn at(c: Rect, x: f32, y: f32, w: f32) -> Rect {
    Rect::from_min_size(c.min + vec2(x, y), vec2(w, 22.0))
}

/// The list's edge facing its control sits on the first whole pixel at least 4 from it.
fn gap_ok(gap: f32, ppp: f32) -> bool {
    (4.0 - 1e-3..4.0 + 1.0 / ppp).contains(&gap)
}

#[test]
fn the_card_follows_the_redline_at_100_and_150_percent() {
    for case in CASES {
        let r = Rig::new(case);
        let card = r.card();
        let c = rect(card.rect);
        assert_eq!(c.size(), vec2(304.0, 200.0), "at {}", case.0);
        assert_eq!(rect(card.external_out), at(c, 70.0, 28.0, 224.0), "MIDI Out at {}", case.0);
        assert_eq!(rect(card.external_return), at(c, 70.0, 56.0, 224.0), "Return at {}", case.0);
        assert_eq!(rect(card.external_latency), at(c, 70.0, 84.0, 104.0), "Latency at {}", case.0);
        assert_eq!(rect(card.external_measure), at(c, 182.0, 84.0, 112.0), "Measure at {}", case.0);
        assert_eq!(rect(card.external_result), at(c, 70.0, 112.0, 224.0), "the status row at {}", case.0);
        assert_eq!(rect(card.external_gain), at(c, 70.0, 140.0, 104.0), "Gain at {}", case.0);
        assert_eq!(rect(card.external_status), at(c, 70.0, 168.0, 224.0), "the device line at {}", case.0);
        assert!(rect(r.app.mixer.devices.area).contains_rect(c), "the card is inside the Devices pane at {}", case.0);
        for label in ["MIDI Out", "Return", "Latency", "Gain"] {
            let drawn = r.texts(label);
            assert_eq!(drawn.len(), 1, "{label} drawn once at {}", case.0);
            let (t, elided) = drawn[0];
            assert!(!elided && t.min.x >= c.min.x + 10.0 - 0.5 && t.max.x <= c.min.x + 62.0 + 0.5, "{label} {t:?} in the label column at {}", case.0);
        }
        assert_eq!(r.view().out_text, "MODEL D \u{b7} Ch 1", "the header chip's text without the echo note at {}", case.0);
        assert_eq!(r.view().ret_text, "In 1");
        // The widest Measure label and the longest current status line fit whole.
        let s = r.texts("Not measured: the synth sounds late");
        assert!(s.len() == 1 && !s[0].1, "the status line whole at {}: {s:?}", case.0);
    }
}

#[test]
fn not_measured_is_a_warning_and_the_field_shows_a_faint_zero() {
    let r = Rig::new(CASES[1]);
    let (v, card) = (r.view(), r.card());
    assert_eq!((v.status.as_str(), card.external_severity), ("Not measured: the synth sounds late", Some(crate::chrome::Severity::Warning)));
    assert!(v.status_hover.contains("recordings and prints of it land late"));
    assert_eq!((v.figure.as_str(), v.in_force), ("0.0", false));
    assert_eq!((card.external_measure_text.as_str(), v.level), ("Measure", None));
    assert!(r.app.status.contains("Not measured: notes sound late against the mix"), "the warning reached the status bar: {}", r.app.status);
}

#[test]
fn a_stored_measurement_reads_in_samples_and_its_figure_is_in_force() {
    let mut r = Rig::new(CASES[1]);
    r.measure(955, 19.0);
    let v = r.view();
    assert_eq!(v.status, "Measured \u{b7} 955 samples \u{b7} 48 kHz / 64");
    assert_eq!((v.figure.as_str(), v.in_force, v.level), ("19.9", true, None));
    assert_eq!((r.card().external_measure_text.as_str(), r.card().external_severity), ("Measure again", None));
}

/// Open question 5, answered: the return level shows only while measuring; MIDI Out, Return and
/// Latency are unavailable meanwhile.
#[test]
fn measuring_holds_the_settings_and_shows_the_return_level() {
    let mut r = Rig::new(CASES[1]);
    r.click(r.card().external_measure);
    r.app.external_measure.fake.as_mut().unwrap().progress = Some(Progress { note: 3, of: 8, level: 0.5 });
    r.frames(2);
    let v = r.view();
    assert_eq!((v.status.as_str(), v.held), ("Measuring\u{2026} 3 / 8", true));
    assert!(v.level.is_some_and(|l| l > 0.0 && l <= 1.0), "the level bar: {:?}", v.level);
    assert_eq!(r.card().external_measure_text, "Measuring\u{2026} 3/8");
    r.click(r.card().external_return);
    assert_eq!(r.view().ret_list, [0.0; 4], "Return does not open while measuring");
    r.app.external_measure.fake.as_mut().unwrap().result = Some(Err(MeasureError::Clipped { peak: 1.0 }));
    r.frames(3);
    let v = r.view();
    assert_eq!((v.status.as_str(), v.held, v.level), ("The return clipped", false, None), "no meter once it ends");
    assert_eq!(r.card().external_severity, Some(crate::chrome::Severity::Error));
}

/// Open question 1, answered: a manual value stays in force and the measured figure is one click
/// away, Use 19.9 ms, which clears the manual value in one undo step.
#[test]
fn a_manual_value_offers_the_measured_figure_and_use_clears_it() {
    let mut r = Rig::new(CASES[1]);
    r.measure(955, 19.0);
    r.app.run("instrument.external", json!({"track": r.t.0, "manual_ms": 20.0})).unwrap();
    r.frames(3);
    let v = r.view();
    assert_eq!((v.status.as_str(), v.status_action.as_str()), ("Manual \u{b7} 960 samples", "Use 19.9 ms"));
    assert_eq!((v.figure.as_str(), v.in_force), ("20.0", true));
    r.click(v.status_action_rect);
    assert_eq!(r.manual(), None, "Use cleared the manual value");
    assert_eq!(r.view().status, "Measured \u{b7} 955 samples \u{b7} 48 kHz / 64");
    r.app.run("edit.undo", json!({})).unwrap();
    r.frames(2);
    assert_eq!(r.manual(), Some(20.0), "one undo step brings it back");
}

#[test]
fn nothing_chosen_reads_what_to_choose_and_a_missing_return_is_an_error() {
    let mut r = Rig::new(CASES[0]);
    r.app.run("midi.output", json!({"track": r.t.0, "port": "internal"})).unwrap();
    r.frames(3);
    let v = r.view();
    assert_eq!((v.out_text.as_str(), v.status.as_str()), ("Choose a MIDI port", "Not playing: no MIDI port"));
    assert_eq!(r.card().external_measure_blocked, crate::external_card::CHOOSE_FIRST);
    r.app.run("midi.output", json!({"track": r.t.0, "port": {"backend": "winmm", "name": "MODEL D"}})).unwrap();
    r.app.run("instrument.external", json!({"track": r.t.0, "return": ""})).unwrap();
    r.frames(3);
    assert_eq!((r.view().ret_text.as_str(), r.view().status.as_str()), ("Choose the return input", "Silent: no return input"));
    r.app.run("instrument.external", json!({"track": r.t.0, "return": "In 9"})).unwrap();
    r.frames(3);
    let v = r.view();
    assert!(v.ret_error, "the missing return's face carries the error look");
    assert_eq!((v.status.as_str(), r.card().external_severity), ("Return In 9 is not on this interface", Some(crate::chrome::Severity::Error)));
}

#[test]
fn the_return_list_opens_upward_and_takes_the_keyboard() {
    for case in CASES {
        let mut r = Rig::new(case);
        let inputs: Vec<String> = r.app.engine.io_map().paths_of(transit_model::IoDirection::Input).map(|p| p.name.clone()).collect();
        assert!(inputs.len() >= 2, "{inputs:?}");
        r.focus(r.view().ret_id);
        // A held Enter opens it once: the repeats neither close nor reopen it.
        r.held(Key::Enter, 8);
        let v = r.view();
        assert_ne!(v.ret_list, [0.0; 4], "Enter opened the list at {}", case.0);
        assert!(v.ret_list_above, "upward at {}", case.0);
        assert!(gap_ok(r.card().external_return[1] - v.ret_list[3], case.0), "4 above the face at {}", case.0);
        assert_eq!(v.ret_key_row, Some(0), "the chosen row is marked at {}", case.0);
        r.key(Key::ArrowDown);
        assert_eq!(r.view().ret_key_row, Some(1));
        r.key(Key::ArrowUp);
        r.key(Key::ArrowUp);
        assert_eq!(r.view().ret_key_row, Some(0), "stops at the top");
        r.key(Key::Escape);
        assert_eq!(r.view().ret_list, [0.0; 4], "Escape closed it");
        assert_eq!(r.ret(), "In 1", "opening, moving and closing pick nothing");
        assert!(r.ctx.memory(|m| m.has_focus(r.view().ret_id.unwrap())), "Escape leaves the focus on the face");
        r.key(Key::Space);
        r.key(Key::ArrowDown);
        let undo = undo_len(&mut r.app);
        // Enter held in the open list picks once and leaves it closed: the repeats neither reopen
        // it nor pick again.
        r.held(Key::Enter, 8);
        assert_eq!(r.ret(), inputs[1], "Enter picked the marked row at {}", case.0);
        assert_eq!(r.view().ret_list, [0.0; 4], "the pick closed the list and the repeats did not reopen it at {}", case.0);
        assert_eq!(undo_len(&mut r.app), undo + 1, "one pick, one undo step at {}", case.0);
    }
}

#[test]
fn the_midi_out_list_opens_upward_and_takes_the_keyboard() {
    for case in CASES {
        let mut r = Rig::new(case);
        r.focus(r.view().out_id);
        r.key(Key::Enter);
        let v = r.view();
        assert_ne!(v.out_list, [0.0; 4], "Enter opened the list at {}", case.0);
        assert!(v.out_list_above, "upward at {}", case.0);
        assert!(gap_ok(r.card().external_out[1] - v.out_list[3], case.0), "4 above the face at {}", case.0);
        // Without an open device no port is listed: the one destination is the instrument.
        assert_eq!(v.out_key_row, Some(0));
        r.key(Key::ArrowDown);
        assert_eq!(r.view().out_key_row, Some(0), "stops at the end");
        r.key(Key::Enter);
        assert!(r.app.engine.session().track(r.t).unwrap().midi_output.is_internal(), "Enter picked the instrument at {}", case.0);
    }
}

// ---- A past Measure's outcome (the maintainer's preview test, 2026-12-16: "there is no way to get
// rid of 'return clipped'"; "that clipped message might be suppressing the buffer latency measure
// again message"). ----

const CLIPPED: &str = "The return clipped";

fn clipped() -> MeasureError {
    MeasureError::Clipped { peak: 1.0 }
}

/// What the musician's data is: the manual value, the return, the MIDI output, the stored
/// measurements and the undo history's length.
fn data(r: &mut Rig) -> (Option<f32>, String, transit_model::MidiOutput, Vec<transit_model::ExternalLatency>, usize) {
    let out = r.app.engine.session().track(r.t).unwrap().midi_output.clone();
    let table = r.app.engine.io_map().external_latency.clone();
    (r.manual(), r.ret(), out, table, undo_len(&mut r.app))
}

/// A failed Measure is about one attempt: it stays until the musician acts. Not on a timer, not
/// on a focus change, not when the Devices pane closes and opens again; Measure again stays
/// available, and the card says what to do (the hover, and the status bar when it appears).
#[test]
fn a_failed_measure_stays_until_the_musician_acts() {
    let mut r = Rig::new(CASES[1]);
    r.fail(clipped());
    assert_eq!((r.view().status.as_str(), r.card().external_severity), (CLIPPED, Some(crate::chrome::Severity::Error)));
    assert!(r.app.status.contains("lower the synth or the input gain and measure again"), "the status bar says what to do: {}", r.app.status);
    assert!(r.view().status_hover.contains("lower the synth or the input gain"), "{}", r.view().status_hover);
    r.wait(120);
    assert_eq!(r.view().status, CLIPPED, "two minutes of frames");
    r.focus(r.view().out_id);
    r.focus(r.view().ret_id);
    r.ctx.memory_mut(|m| m.stop_text_input());
    r.ctx.memory_mut(|m| m.surrender_focus(r.view().ret_id.unwrap()));
    r.frames(3);
    assert_eq!(r.view().status, CLIPPED, "a focus change");
    r.app.ui.show_devices = false;
    r.frames(3);
    r.app.ui.show_devices = true;
    r.frames(3);
    assert_eq!(r.view().status, CLIPPED, "the pane closed and opened again");
    assert_eq!((r.card().external_measure_text.as_str(), r.card().external_measure_blocked.as_str()), ("Measure again", ""));
}

/// A second failed attempt replaces the first: one message on the row, one in the status bar.
#[test]
fn a_second_failed_measure_shows_one_message() {
    let mut r = Rig::new(CASES[0]);
    r.fail(clipped());
    r.fail(clipped());
    assert_eq!(r.view().status, CLIPPED);
    assert_eq!(r.texts(CLIPPED).len(), 1, "drawn once");
    r.fail(MeasureError::NoSound { found: 0, sent: 8 });
    assert_eq!(r.view().status, "No sound came back on In 1");
    assert!(r.texts(CLIPPED).is_empty(), "the first attempt's message is gone");
}

/// Each act of the musician clears a failed (or cancelled) attempt's message, and the row shows
/// the state the card is really in.
#[test]
fn each_act_clears_a_failed_measure_to_the_true_state() {
    let not_measured = "Not measured: the synth sounds late";
    type Act = fn(&mut Rig);
    let acts: [(&str, Act, &str); 8] = [
        ("dismiss by mouse", |r| r.click(r.view().status_action_rect), not_measured),
        (
            "dismiss by keyboard",
            |r| {
                r.focus(r.view().status_action_id);
                r.key(Key::Enter);
            },
            not_measured,
        ),
        (
            "typing a latency",
            |r| {
                r.click(r.card().external_latency);
                r.frame(vec![Event::Text("20".into())]);
                r.key(Key::Enter);
            },
            "Manual \u{b7} 960 samples",
        ),
        (
            "committing a latency by command",
            |r| {
                r.app.run("instrument.external", json!({"track": r.t.0, "manual_ms": 20.0})).unwrap();
                r.frames(3);
            },
            "Manual \u{b7} 960 samples",
        ),
        (
            "changing the Return",
            |r| {
                r.app.run("instrument.external", json!({"track": r.t.0, "return": "In 2"})).unwrap();
                r.frames(3);
            },
            not_measured,
        ),
        (
            "changing MIDI Out",
            |r| {
                r.app.run("midi.output", json!({"track": r.t.0, "port": "internal"})).unwrap();
                r.frames(3);
            },
            "Not playing: no MIDI port",
        ),
        ("the buffer size", |r| r.buffer(128), not_measured),
        (
            "measuring again",
            |r| {
                r.click(r.card().external_measure);
                r.app.external_measure.fake.as_mut().unwrap().result =
                    Some(Ok(Measured { frames: 955, spread: 19.0, found: 8, sent: 8, latencies: vec![955; 8], backlog: None, term: false }));
                r.frames(3);
            },
            "Measured \u{b7} 955 samples \u{b7} 48 kHz / 64",
        ),
    ];
    for (what, act, then) in acts {
        for e in [clipped(), MeasureError::NoSound { found: 0, sent: 8 }, MeasureError::DeviceLost] {
            let mut r = Rig::new(CASES[1]);
            r.fail(e);
            assert_ne!(r.view().status, then, "{what}: the failure shows first");
            act(&mut r);
            assert_eq!(r.view().status, then, "{what} after {e:?}");
        }
    }
    // A cancelled run's neutral message goes the same ways.
    let mut r = Rig::new(CASES[1]);
    r.click(r.card().external_measure);
    r.click(r.card().external_measure);
    assert_eq!((r.view().status.as_str(), r.view().status_action.as_str()), ("Measurement cancelled", "Dismiss"));
    r.click(r.view().status_action_rect);
    assert_eq!(r.view().status, not_measured);
}

/// Dismiss clears the row only: the latency, the selections, the stored measurements and the undo
/// history are as they were. It is a focusable button named "Dismiss".
#[test]
fn dismiss_changes_nothing_but_the_row() {
    let mut r = Rig::new(CASES[1]);
    r.measure(955, 19.0);
    r.app.run("instrument.external", json!({"track": r.t.0, "manual_ms": 20.0})).unwrap();
    r.frames(3);
    r.fail(clipped());
    let v = r.view();
    assert_eq!((v.status.as_str(), v.status_action.as_str()), (CLIPPED, "Dismiss"));
    let before = data(&mut r);
    // Tab from MIDI Out reaches it, and it is announced by its name.
    r.focus(v.out_id);
    r.events.clear();
    let dismiss = v.status_action_id.expect("the dismiss widget");
    for _ in 0..12 {
        if r.ctx.memory(|m| m.has_focus(dismiss)) {
            break;
        }
        r.key(Key::Tab);
    }
    assert!(r.ctx.memory(|m| m.has_focus(dismiss)), "Tab reaches Dismiss");
    let named = r.events.iter().any(|e| matches!(e, egui::output::OutputEvent::FocusGained(w) if w.label.as_deref() == Some("Dismiss")));
    assert!(named, "it is named Dismiss: {:?}", r.events);
    r.key(Key::Space);
    assert_eq!(r.view().status, "Manual \u{b7} 960 samples", "the row shows the true state");
    assert_eq!(r.view().status_action, "Use 19.9 ms");
    assert_eq!(data(&mut r), before, "nothing else changed");
}

/// The dismiss control fits the row at 100 and 150 percent and moves nothing: every part of the card
/// is where it was before the failure, the control sits at the row's trailing edge, and the short
/// form ends before it.
#[test]
fn the_dismiss_control_fits_the_row_without_moving_anything() {
    for case in CASES {
        let mut r = Rig::new(case);
        let parts = |c: &crate::mixer::DeviceCard| {
            [c.rect, c.external_out, c.external_return, c.external_latency, c.external_measure, c.external_result, c.external_gain, c.external_status]
        };
        let before = parts(&r.card());
        r.fail(clipped());
        let after = parts(&r.card());
        assert_eq!(before, after, "nothing moved at {}", case.0);
        let row = rect(r.card().external_result);
        let x = rect(r.view().status_action_rect);
        assert_eq!(x, Rect::from_min_max(pos2(row.max.x - 22.0, row.min.y), row.max), "a 22 square at the row's end at {}", case.0);
        let text = r.texts(CLIPPED);
        assert!(text.len() == 1 && !text[0].1, "the short form whole at {}: {text:?}", case.0);
        assert!(text[0].0.max.x <= x.min.x, "the short form ends before the control at {}", case.0);
        // The other failures' short forms fit whole beside it; the longest, "Input alignment
        // changed: measure again", is ellipsized after its meaning (its whole sentence is the hover
        // and the status bar's).
        for e in [MeasureError::NotQuiet { peak: 0.5 }, MeasureError::DeviceLost, MeasureError::NoSound { found: 0, sent: 8 }] {
            r.fail(e);
            let short = crate::external_card_model::error_short(&e, "In 1");
            let text = r.texts(&short);
            assert!(text.len() == 1 && !text[0].1 && text[0].0.max.x <= x.min.x, "{short} whole at {}: {text:?}", case.0);
        }
        r.fail(MeasureError::InputAlignmentChanged { first: 1, last: 2 });
        assert_eq!(r.view().status, "Input alignment changed: measure again");
        assert_eq!(rect(r.view().status_action_rect), x, "the control stays put at {}", case.0);
    }
}

/// A message about one past attempt never hides a warning about the present: a buffer change
/// after a failure clears the failure, and a failure made while the figure is already stale shows
/// the stale warning on the row (the failure's sentence stays in the status bar).
#[test]
fn a_failed_measure_never_hides_the_buffer_warning() {
    let mut r = Rig::new(CASES[1]);
    r.measure(955, 19.0);
    r.fail(clipped());
    assert_eq!(r.view().status, CLIPPED);
    r.buffer(128);
    assert_eq!((r.view().status.as_str(), r.card().external_severity), ("Buffer now 128, measured at 64", Some(crate::chrome::Severity::Warning)));
    r.fail(clipped());
    assert_eq!(r.view().status, "Buffer now 128, measured at 64", "the warning outranks the new failure");
    assert!(r.app.status.contains("The return clipped: lower the synth"), "the failure's sentence is in the status bar: {}", r.app.status);
}

/// What the card shows in one frame: its parts' rectangles, the view (Measure's label and
/// blocker, the status row, the figure) and the shapes painted over the card, as text.
fn still(r: &Rig) -> (String, String) {
    let card = r.card();
    let c = rect(card.rect);
    let shapes: Vec<String> =
        r.shapes.iter().filter(|s| s.shape.visual_bounding_rect().intersects(c)).map(|s| format!("{:?} {:?}", s.clip_rect, s.shape)).collect();
    (format!("{card:?}"), shapes.join("\n"))
}

/// The maintainer's preview: "Measure again" flickered by itself. With the card held in each state
/// and no input at all, every frame draws the same card: Measure's label, availability and
/// rectangle, the status row and every shape over the card.
#[test]
fn the_card_is_still_without_input_in_every_state() {
    type Set = fn(&mut Rig);
    let states: [(&str, Set); 7] = [
        ("not measured", |_| {}),
        ("measured", |r| r.measure(955, 19.0)),
        ("stale by buffer", |r| {
            r.measure(955, 19.0);
            r.buffer(128);
        }),
        ("stale by rate", |r| {
            r.measure(955, 19.0);
            let mut io = r.app.engine.io_map().clone();
            io.external_latency.iter_mut().for_each(|m| m.rate = 44_100);
            r.app.engine.set_io_map(io);
            r.frames(3);
        }),
        ("a failed outcome over a stale figure", |r| {
            r.measure(955, 19.0);
            r.fail(clipped());
            r.buffer(128);
            r.fail(clipped());
        }),
        ("a failed outcome", |r| r.fail(clipped())),
        ("measuring", |r| {
            r.click(r.card().external_measure);
            r.app.external_measure.fake.as_mut().unwrap().progress = Some(Progress { note: 3, of: 8, level: 0.5 });
            r.frames(2);
        }),
    ];
    for case in CASES {
        for (what, set) in states {
            let mut r = Rig::new(case);
            set(&mut r);
            r.frames(2);
            let first = still(&r);
            assert!(!first.1.is_empty(), "{what}: something is drawn");
            for n in 0..30 {
                r.frame(Vec::new());
                assert_eq!(still(&r), first, "{what} at {}: frame {n} differs from the first", case.0);
            }
        }
    }
}

/// The Measure again flicker on the maintainer's rig (Focusrite USB ASIO, 64 frames at 48 kHz): the
/// real clock service's reports of a steady device whose driver services its buffers about every
/// 3 ms, read at 60 Hz. Its map comes and goes with single fits; the card must not.
#[test]
fn the_card_is_still_on_a_steady_device_whose_clock_fits_come_and_go() {
    use transit_playback::device_clock::service::testing::{steady_asio_stream, ui_reports};
    let reports = ui_reports(&steady_asio_stream(3_000_000, 100_000, 0x5eed, 5), 60, 0);
    let map_flips = reports.windows(2).filter(|w| w[0].map.is_some() != w[1].map.is_some()).count();
    assert!(map_flips > 10, "the stream must exercise maps that come and go ({map_flips} flips)");
    type Set = fn(&mut Rig);
    let states: [(&str, Set); 2] = [("not measured", |_| {}), ("measured", |r| r.measure(955, 19.0))];
    for case in CASES {
        for (what, set) in states {
            let mut r = Rig::new(case);
            set(&mut r);
            r.app.external_measure.fake.as_mut().unwrap().clock = Some(reports[0]);
            r.frames(2);
            let first = still(&r);
            assert_eq!(r.card().external_measure_blocked, "", "{what}: Measure is available on a settled clock");
            for (n, report) in reports.iter().enumerate().skip(1) {
                r.app.external_measure.fake.as_mut().unwrap().clock = Some(*report);
                r.frame(Vec::new());
                assert_eq!(still(&r), first, "{what} at {}: frame {n} differs from the first (map {})", case.0, report.map.is_some());
            }
        }
    }
}

/// Measure's availability is logged when its reason changes, at most once a second: a reason that
/// flips every frame logs once a second with the count, never once a frame.
#[test]
fn measure_availability_is_logged_on_change_at_most_once_a_second() {
    use crate::external_measure::{BLOCKER_LOG_GAP, BlockerLog};
    let t = transit_model::TrackId(3);
    let start = std::time::Instant::now();
    let at = |ms: u64| start + std::time::Duration::from_millis(ms);
    let mut log = BlockerLog::default();
    assert_eq!(log.note(t, None, at(0)).as_deref(), Some("External Instrument card: Measure on track 3 available"));
    assert_eq!(log.note(t, None, at(16)), None, "no change, no line");
    let why = "Timing approximate: device clock not settled";
    let mut lines = Vec::new();
    for frame in 1..=120u64 {
        let reason = (frame % 2 == 1).then_some(why);
        lines.extend(log.note(t, reason, at(frame * 16)));
    }
    assert_eq!(lines.len(), 1, "two seconds of per-frame flips log once a second: {lines:?}");
    assert!(lines[0].contains("changes since the last line"), "{lines:?}");
    assert!(BLOCKER_LOG_GAP.as_millis() == 1000);
    // After the gap the latest state is said, once.
    let line = log.note(t, None, at(5000)).unwrap();
    assert!(line.starts_with("External Instrument card: Measure on track 3 available"), "{line}");
    assert_eq!(log.note(t, None, at(7000)), None);
    assert_eq!(
        log.note(t, Some(why), at(7016)).as_deref(),
        Some("External Instrument card: Measure on track 3 unavailable: Timing approximate: device clock not settled")
    );
}
