//! The not-monitored badge and hover, driven one frame at a time in the full and compact track
//! headers and the mixer strip. The capture's state comes through the test seam: no loopback is
//! opened here.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use egui::{Pos2, vec2};
use serde_json::json;
use transit_model::TrackId;

struct Rig {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    /// Every text the last frame painted, tooltips included.
    texts: Vec<String>,
}

fn texts_of(shape: &egui::Shape, out: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(text) => out.push(text.galley.job.text.clone()),
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| texts_of(s, out)),
        _ => {}
    }
}

impl Rig {
    fn new() -> Rig {
        let mut app = crate::tests::app();
        app.ui.show_mixer = true;
        app.ui.show_devices = false;
        Rig { app, ctx: egui::Context::default(), time: 0.0, texts: Vec::new() }
    }

    fn track(&mut self, name: &str) -> TrackId {
        TrackId(self.app.run("track.new", json!({"kind": "audio", "name": name, "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap())
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        self.texts.clear();
        out.shapes.iter().for_each(|s| texts_of(&s.shape, &mut self.texts));
    }

    /// How many tooltips holding `sentence` are up once the pointer has rested at `at`: the
    /// pointer first leaves for an empty place until any tooltip has closed.
    fn tooltips(&mut self, at: Pos2, sentence: &str) -> usize {
        self.frame(vec![egui::Event::PointerMoved(Pos2::new(700.0, 10.0))]);
        (0..30).for_each(|_| self.frame(Vec::new()));
        assert_eq!(self.texts.iter().filter(|t| t.contains(sentence)).count(), 0, "no tooltip while the pointer is elsewhere");
        self.frame(vec![egui::Event::PointerMoved(at)]);
        (0..90).for_each(|_| self.frame(Vec::new()));
        self.texts.iter().filter(|t| t.contains(sentence)).count()
    }

    fn strip(&self, id: TrackId) -> crate::mixer::StripLayout {
        self.app.mixer.layout.strips.iter().find(|s| s.track == id.0).unwrap().clone()
    }

    fn capture(&mut self, monitoring: Option<Monitoring>) {
        self.app.audio_devices.test_system_monitoring = Some(monitoring);
        self.frame(Vec::new());
    }

    fn row(&self, id: TrackId) -> crate::arrange::TrackRow {
        self.app.arrange.layout.tracks.iter().find(|r| r.id == id.0).cloned().unwrap()
    }

    /// The badge's hover in the track header and on the mixer strip.
    fn badges(&self, id: TrackId) -> (Option<&'static str>, Option<&'static str>) {
        let strip = self.app.mixer.layout.strips.iter().find(|s| s.track == id.0).unwrap();
        (self.row(id).not_monitored.map(|b| b.hover), strip.not_monitored.clone().map(|b| b.hover))
    }
}

#[test]
fn a_track_listening_to_a_capture_that_is_not_monitored_carries_the_badge_and_says_why() {
    let mut r = Rig::new();
    let sampled = r.track("Sampled");
    let mic = r.track("Mic");
    r.app.engine.execute("track.input", &json!({"tracks": [sampled.0], "input": "system audio"})).unwrap();
    // The control track records an ordinary hardware input.
    r.app.engine.session_mut().track_mut(mic).unwrap().mixer.input = transit_model::Route::Hardware("In 1-2".into());
    r.app.run("mix.record_arm", json!({"tracks": [sampled.0, mic.0], "value": true})).unwrap();
    // The capture records the session's own output.
    r.capture(Some(Monitoring::OwnOutput));
    assert_eq!(r.badges(sampled), (Some(OWN_OUTPUT_HOVER), Some(OWN_OUTPUT_HOVER)));
    assert_eq!(r.badges(mic), (None, None), "a track on another input is monitored as ever");
    let (badge, monitor) = (r.row(sampled).not_monitored.unwrap().rect, r.row(sampled).monitor);
    assert_eq!(
        (badge[0], badge[1], badge[2] - badge[0], badge[3] - badge[1]),
        (monitor[0] - 3.0, monitor[1] - 3.0, 10.0, 10.0),
        "rides I's top-left corner"
    );
    let strip = r.app.mixer.layout.strips.iter().find(|s| s.track == sampled.0).unwrap().clone();
    let badge = strip.not_monitored.unwrap().rect;
    assert_eq!((badge[0], badge[1]), (strip.monitor[0] - 3.0, strip.monitor[1] - 3.0), "the strip's, on its I");
    // The control's own hover is given the same sentence (the three I controls ask `tip`).
    let session = r.app.engine.session_arc();
    assert_eq!(tip(&r.app, session.track(sampled).unwrap()), Some(OWN_OUTPUT_HOVER));
    assert_eq!(tip(&r.app, session.track(mic).unwrap()), None);
    // It cannot be told which output the capture records.
    r.capture(Some(Monitoring::Unknown));
    assert_eq!(r.badges(sampled), (Some(UNKNOWN_HOVER), Some(UNKNOWN_HOVER)));
    // Heard, or no running capture: nothing is shown.
    r.capture(Some(Monitoring::Heard));
    assert_eq!(r.badges(sampled), (None, None), "a capture of another output is monitored: no badge");
    r.capture(None);
    assert_eq!(r.badges(sampled), (None, None), "no running capture: no badge");
    // Input monitoring alone asks to hear it too; neither asks for nothing.
    r.app.run("mix.record_arm", json!({"tracks": [sampled.0], "value": false})).unwrap();
    r.capture(Some(Monitoring::OwnOutput));
    assert_eq!(r.badges(sampled), (None, None), "neither armed nor monitoring: nothing would be heard anyway");
    r.app.run("mix.input_monitor", json!({"tracks": [sampled.0], "value": true})).unwrap();
    r.frame(Vec::new());
    // A track that only listens records nothing: its sentence does not say "recorded".
    assert_eq!(r.badges(sampled), (Some(OWN_OUTPUT_LISTENING), Some(OWN_OUTPUT_LISTENING)));
    assert_eq!(OWN_OUTPUT_LISTENING, "System Audio is not monitored: it captures the output this session plays to.");
    // The compact header.
    r.app.engine.session_mut().track_mut(sampled).unwrap().height = transit_model::TrackHeight::Mini;
    r.frame(Vec::new());
    assert_eq!(r.badges(sampled).0, Some(OWN_OUTPUT_LISTENING), "the compact header");
    // Nothing the user set was changed.
    let m = &r.app.engine.session().track(sampled).unwrap().mixer;
    assert!(m.input_monitor && !m.record_arm && r.app.engine.session().track(mic).unwrap().mixer.record_arm);
}

/// What a track armed on System Audio shows while the capture is in `state`: the badge's hover in
/// the header and on the strip, and what the three input-monitor controls are given.
fn shown(state: Monitoring) -> [Option<&'static str>; 3] {
    let mut r = Rig::new();
    let sampled = r.track("Sampled");
    r.app.engine.execute("track.input", &json!({"tracks": [sampled.0], "input": "system audio"})).unwrap();
    r.app.run("mix.record_arm", json!({"tracks": [sampled.0], "value": true})).unwrap();
    r.capture(Some(state));
    let (header, strip) = r.badges(sampled);
    let session = r.app.engine.session_arc();
    [header, strip, tip(&r.app, session.track(sampled).unwrap())]
}

/// The badge marks a track that would otherwise be heard. An armed track is heard only while
/// Monitor Armed Tracks is on or its own input monitoring is: with both off no input of it is
/// played, so there is nothing to mark.
#[test]
fn an_armed_track_that_would_not_be_heard_anyway_carries_no_badge() {
    let mut r = Rig::new();
    let sampled = r.track("Sampled");
    r.app.engine.execute("track.input", &json!({"tracks": [sampled.0], "input": "system audio"})).unwrap();
    r.app.run("mix.record_arm", json!({"tracks": [sampled.0], "value": true})).unwrap();
    r.capture(Some(Monitoring::OwnOutput));
    assert!(r.app.ui.monitor_armed, "Monitor Armed Tracks is on by default");
    assert_eq!(r.badges(sampled), (Some(OWN_OUTPUT_HOVER), Some(OWN_OUTPUT_HOVER)));
    r.app.ui.monitor_armed = false;
    r.frame(Vec::new());
    assert_eq!(r.badges(sampled), (None, None), "armed, Monitor Armed Tracks off, I off: not heard from any input");
    let session = r.app.engine.session_arc();
    assert_eq!(tip(&r.app, session.track(sampled).unwrap()), None);
    // Its own input monitoring asks to hear it again; armed, so the input is recorded.
    r.app.run("mix.input_monitor", json!({"tracks": [sampled.0], "value": true})).unwrap();
    r.frame(Vec::new());
    assert_eq!(r.badges(sampled), (Some(OWN_OUTPUT_HOVER), Some(OWN_OUTPUT_HOVER)));
    let m = &r.app.engine.session().track(sampled).unwrap().mixer;
    assert!(m.record_arm && m.input_monitor && !r.app.ui.monitor_armed, "nothing the user set was changed");
}

/// Each reason, said to a track that only listens: the armed track's sentence without "recorded".
#[test]
fn a_track_that_only_listens_is_not_told_its_input_is_recorded() {
    for state in [Monitoring::OwnOutput, Monitoring::Unknown, Monitoring::AsioSession, Monitoring::NoOutput, Monitoring::NotChecked] {
        let (armed, listening) = (hover(state).unwrap(), hover_listening(state).unwrap());
        assert_eq!(listening, armed.replace("is recorded but not monitored", "is not monitored"), "{state:?}");
        assert!(!listening.contains("recorded"), "{state:?}: {listening}");
    }
    assert_eq!(hover_listening(Monitoring::Heard), None);
}

/// The reason is on the input-monitor control's own hover in the header, the compact header and
/// the mixer strip, and wherever the pointer rests it shows once: on the control, on the part of
/// the badge that lies over the control, and on the part of the badge outside it.
#[test]
fn the_reason_shows_once_on_the_control_and_on_the_badge() {
    for scale in [1.0f32, 1.5] {
        let mut r = Rig::new();
        r.ctx.set_pixels_per_point(scale);
        let sampled = r.track("Sampled");
        r.app.engine.execute("track.input", &json!({"tracks": [sampled.0], "input": "system audio"})).unwrap();
        r.app.run("mix.record_arm", json!({"tracks": [sampled.0], "value": true})).unwrap();
        r.capture(Some(Monitoring::OwnOutput));
        r.frame(Vec::new());
        let sentence = "System Audio is recorded but not monitored: it captures the output this session plays to.";
        let inside = |m: [f32; 4]| Pos2::new(m[2] - 3.0, m[3] - 3.0);
        let over = |b: [f32; 4]| Pos2::new(b[2] - 1.0, b[3] - 1.0);
        let outside = |b: [f32; 4]| Pos2::new(b[0] + 1.0, b[1] + 1.0);
        let (m, b) = (r.row(sampled).monitor, r.row(sampled).not_monitored.unwrap().rect);
        assert!(over(b).x > m[0] && over(b).y > m[1] && outside(b).x < m[0] && outside(b).y < m[1], "the badge straddles I's corner");
        assert_eq!(r.tooltips(inside(m), sentence), 1, "scale {scale}: the header's I");
        assert_eq!(r.tooltips(over(b), sentence), 1, "scale {scale}: the header's badge where it lies over I");
        assert_eq!(r.tooltips(outside(b), sentence), 1, "scale {scale}: the header's badge outside I");
        let strip = r.strip(sampled);
        assert_eq!(r.tooltips(inside(strip.monitor), sentence), 1, "scale {scale}: the strip's I");
        let strip = r.strip(sampled);
        assert_eq!(r.tooltips(over(strip.not_monitored.unwrap().rect), sentence), 1, "scale {scale}: the strip's badge where it lies over I");
        // The compact header.
        r.app.engine.session_mut().track_mut(sampled).unwrap().height = transit_model::TrackHeight::Mini;
        r.frame(Vec::new());
        let (m, b) = (r.row(sampled).monitor, r.row(sampled).not_monitored.unwrap().rect);
        assert_eq!(r.tooltips(inside(m), sentence), 1, "scale {scale}: the compact header's I");
        assert_eq!(r.tooltips(over(b), sentence), 1, "scale {scale}: the compact header's badge where it lies over I");
        // A track on an ordinary input says nothing of it.
        r.app.engine.session_mut().track_mut(sampled).unwrap().mixer.input = transit_model::Route::Hardware("In 1-2".into());
        r.frame(Vec::new());
        let m = r.row(sampled).monitor;
        assert_eq!(r.tooltips(inside(m), "not monitored"), 0, "scale {scale}: an ordinary input");
    }
}

#[test]
fn a_session_on_an_asio_driver_says_the_driver_is_why() {
    let text =
        "System Audio is recorded but not monitored: this session plays through an ASIO driver, which does not say which Windows output it reaches.";
    assert_eq!(shown(Monitoring::AsioSession), [Some(text); 3]);
    assert_eq!(
        note(Monitoring::AsioSession),
        Some(
            "Recorded but not monitored: this session plays through an ASIO driver, which does not say which Windows output it reaches, so monitoring could play the output back into itself."
        )
    );
}

#[test]
fn no_open_output_says_that_no_output_is_open() {
    let text = "System Audio is recorded but not monitored: no audio output is open.";
    assert_eq!(shown(Monitoring::NoOutput), [Some(text); 3]);
    assert_eq!(note(Monitoring::NoOutput), Some(text));
}

#[test]
fn an_endpoint_that_cannot_be_identified_says_the_two_cannot_be_told_apart() {
    let text = "System Audio is recorded but not monitored: transit cannot tell it apart from the output this session plays to.";
    assert_eq!(shown(Monitoring::Unknown), [Some(text); 3]);
    assert_eq!(
        note(Monitoring::Unknown),
        Some(
            "Recorded but not monitored: transit cannot tell this output from the one the session plays to, and monitoring it could play the output back into itself."
        )
    );
}

#[test]
fn an_input_no_output_has_judged_says_it_has_not_been_checked() {
    let text = "System Audio is recorded but not monitored: its output has not been checked yet.";
    assert_eq!(shown(Monitoring::NotChecked), [Some(text); 3]);
    assert_eq!(note(Monitoring::NotChecked), Some(text));
    assert_eq!(Monitoring::default(), Monitoring::NotChecked, "the state of a capture before any answer");
}

#[test]
fn no_two_reasons_share_a_sentence() {
    let states = [Monitoring::OwnOutput, Monitoring::Unknown, Monitoring::AsioSession, Monitoring::NoOutput, Monitoring::NotChecked];
    for (i, a) in states.iter().enumerate() {
        for b in &states[i + 1..] {
            assert_ne!(hover(*a), hover(*b), "{a:?} and {b:?}: the hover");
            assert_ne!(note(*a), note(*b), "{a:?} and {b:?}: the Audio Devices line");
        }
        assert!(hover(*a).is_some() && note(*a).is_some(), "{a:?} is told");
    }
}

#[test]
fn the_words_are_the_documented_ones() {
    assert_eq!(hover(Monitoring::OwnOutput), Some("System Audio is recorded but not monitored: it captures the output this session plays to."));
    assert_eq!(
        hover(Monitoring::Unknown),
        Some("System Audio is recorded but not monitored: transit cannot tell it apart from the output this session plays to.")
    );
    assert_eq!((hover(Monitoring::Heard), note(Monitoring::Heard)), (None, None));
    assert!(note(Monitoring::OwnOutput).unwrap().starts_with("Recorded but not monitored: this is the output the session plays to"));
    assert!(note(Monitoring::Unknown).unwrap().starts_with("Recorded but not monitored: transit cannot tell this output from"));
}
