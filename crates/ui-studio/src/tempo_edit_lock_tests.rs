//! ADR 0066 rule 1.10 through the interface (installment T1): the transport's tempo field and the
//! control channel during a real count-in and a real recording on the device-free Player, and
//! during a real-time render. The engine refuses; the interface shows its text, once per gesture.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::host::lifecycle::TransportPhase;
use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::tempo_lock::{TEMPO_LOCKED_RECORDING, TEMPO_LOCKED_RENDERING};
use transit_model::TrackId;

fn app() -> StudioApp {
    let engine = transit_engine::Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    for _ in 0..3 {
        step(&mut app);
    }
    app.status.clear();
    app
}

/// One audio block, then the host step.
fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

fn until(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            break;
        }
        step(app);
    }
    assert!(done(app), "not reached in {limit} steps: {}", app.status);
}

/// An armed MIDI track and a one-bar count-in: Record from stopped counts in for 2 s.
fn armed(dir: &transit_test_support::TestDir) -> StudioApp {
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    app.ui.count_in = true;
    app.ui.count_in_bars = 1;
    for _ in 0..3 {
        step(&mut app);
    }
    app.status.clear();
    app
}

fn in_count_in(app: &StudioApp) -> bool {
    matches!(app.lifecycle.phase, TransportPhase::CountIn { .. })
}

fn in_recording(app: &StudioApp) -> bool {
    matches!(app.lifecycle.phase, TransportPhase::Recording { .. })
}

fn bpm(app: &StudioApp) -> f64 {
    app.engine.session().tempo.tempos()[0].bpm
}

/// The message ages out: the line's aging clock, its span passed.
fn age_out(app: &mut StudioApp) {
    let mut age = crate::status::StatusAge::default();
    age.tick(&mut app.status, 0.0, 1);
    age.tick(&mut app.status, crate::status::STATUS_SECS + 1.0, 2);
}

fn rect() -> egui::Rect {
    egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(92.0, 26.0))
}

/// The control channel's `engine.execute`, as an agent sends it.
fn control(app: &mut StudioApp, command: &str, params: serde_json::Value) -> serde_json::Value {
    let (req, _rx) = crate::control::ControlRequest::new("engine.execute", json!({"command": command, "params": params}));
    crate::control::handle_for_test(app, &egui::Context::default(), &req).unwrap()
}

#[test]
fn a_tempo_edit_during_a_count_in_is_refused_and_says_why() {
    let dir = transit_test_support::TestDir::new("tempo-lock-count-in");
    let mut app = armed(&dir);
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 50, in_count_in);
    let doc = app.engine.session_arc();
    assert!(!app.set_tempo_at(0, 60.0, None), "the typed tempo is refused");
    assert_eq!(app.status.to_string(), TEMPO_LOCKED_RECORDING);
    let reply = control(&mut app, "event.tempo", json!({"bpm": 90, "at": 0}));
    assert_eq!(reply, json!({"ok": false, "error": TEMPO_LOCKED_RECORDING}));
    assert!(std::sync::Arc::ptr_eq(&doc, &app.engine.session_arc()), "the document is untouched");
    assert_eq!(bpm(&app), 120.0);
    assert!(in_count_in(&app), "the count-in runs on");
}

#[test]
fn a_tempo_wheel_or_drag_while_recording_says_the_refusal_once_per_gesture() {
    let dir = transit_test_support::TestDir::new("tempo-lock-wheel");
    let mut app = armed(&dir);
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, in_recording);
    app.status.clear();
    // A wheel scroll of five notches, longer than the line's aging span: said at the first notch,
    // not again when it has aged out under a gesture still going.
    for n in 0..5 {
        app.wheel_tempo(1.0, false, false, rect(), f64::from(n) * 0.1);
        if n == 0 {
            assert_eq!(app.status.to_string(), TEMPO_LOCKED_RECORDING, "the first notch says it");
        } else {
            assert_eq!(app.status.message(), None, "notch {n} of the same scroll says nothing");
        }
        age_out(&mut app);
        step(&mut app);
    }
    assert_eq!(bpm(&app), 120.0);
    assert!(app.engine.undo_history().iter().all(|l| l != "Tempo Change"));
    // The scroll ends; a drag is the next gesture and says it once more, once.
    app.tempo_ui.wheel = None;
    app.engine.end_merge();
    for (i, v) in [121.0, 122.0, 123.0].into_iter().enumerate() {
        assert!(!app.set_tempo_at(0, v, Some("tempo:drag:0")));
        if i == 0 {
            assert_eq!(app.status.to_string(), TEMPO_LOCKED_RECORDING, "the drag's first step says it");
        } else {
            assert_eq!(app.status.message(), None, "step {i} of the same drag says nothing");
        }
        age_out(&mut app);
    }
    app.engine.end_merge();
    assert!(in_recording(&app));
}

/// While a take is engaged the interface refuses every Undo and Redo on its own (its history
/// rule, before the engine runs); during a real-time render the engine's tempo rule speaks.
#[test]
fn undo_of_a_tempo_edit_during_a_real_time_render_says_why() {
    let mut app = app();
    assert!(app.set_tempo_at(0, 100.0, None), "stopped: the edit applies");
    crate::host::testing::set_rendering(&mut app);
    assert_eq!(app.run("edit.undo", json!({})), Err(TEMPO_LOCKED_RENDERING.to_string()));
    assert_eq!(app.status.to_string(), TEMPO_LOCKED_RENDERING);
    assert_eq!(bpm(&app), 100.0);
    assert_eq!(app.engine.undo_label(), Some("Tempo Change"), "the step stays undoable");
}

#[test]
fn a_tempo_edit_during_a_real_time_render_says_the_render_text() {
    let mut app = app();
    crate::host::testing::set_rendering(&mut app);
    assert!(app.engine.capabilities().rendering);
    assert!(!app.set_tempo_at(0, 60.0, None));
    assert_eq!(app.status.to_string(), TEMPO_LOCKED_RENDERING);
    let reply = control(&mut app, "event.tempo_scale", json!({"factor": 2.0}));
    assert_eq!(reply, json!({"ok": false, "error": TEMPO_LOCKED_RENDERING}));
    assert_eq!(bpm(&app), 120.0);
}

/// While nothing records or renders the field edits the tempo as before T1 (T2 changes what the
/// transport does with it): stopped and playing alike.
#[test]
fn a_tempo_edit_while_playing_applies_as_before() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 40, StudioApp::is_playing);
    assert!(app.set_tempo_at(0, 90.0, None));
    app.wheel_tempo(2.0, false, false, rect(), 0.0);
    assert_eq!(bpm(&app), 92.0);
    assert!(!app.status.to_string().starts_with("Tempo"), "nothing refused, nothing said: {}", app.status);
}
