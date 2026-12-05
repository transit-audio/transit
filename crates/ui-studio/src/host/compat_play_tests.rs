//! D2 (ADR 0062 slice S2e) with the device-free Player: Play from a position and Play Edit are
//! ignored while a recording pass is pending, latched or recording (no start submitted, no pending
//! Play, the pass records on until the Stop), and a Play from a position during a count-in cancels
//! it as Play Edit already did. The base (S2d) submitted these starts under its compatibility rule
//! (`pass_guards=false`), showed "Play pending" then "Playing", and ended the pass on the newest
//! start's refusal, so each script here fails there; its refusal routes now meet an ignored start.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use transit_model::TrackId;

fn app() -> StudioApp {
    let engine = transit_engine::Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    for _ in 0..3 {
        step(&mut app);
    }
    app
}

/// One audio block, then the host step.
fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

/// An armed MIDI track, the session reaching the Player; `count_in` one bar.
fn armed(dir: &transit_test_support::TestDir, count_in: bool) -> StudioApp {
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    if count_in {
        app.ui.count_in = true;
        app.ui.count_in_bars = 1;
    }
    for _ in 0..3 {
        step(&mut app);
    }
    // What the setup said (this Player has no audio input) would stay above the pass's state text
    // for its span (record section 12, rule 1); the texts compared here are the transport's.
    app.status.clear();
    app
}

/// Recording from stopped, latched, its Record's receipt in.
fn recording(app: &mut StudioApp) {
    app.run("transport.record", json!({})).unwrap();
    for _ in 0..400 {
        if app.engine.transport.recording && app.status == "Recording" {
            break;
        }
        step(app);
    }
    for _ in 0..5 {
        step(app);
    }
    assert!(app.engine.transport.recording, "{}", app.status);
}

/// What a user sees of the start: the status line, a pending Play, playback.
type Seen = (String, bool, bool);

/// The trace, consecutive repeats dropped.
struct Trace(Vec<Seen>);

impl Trace {
    fn see(&mut self, app: &StudioApp) {
        let seen = (app.status.to_string(), app.play_pending(), app.is_playing());
        if self.0.last() != Some(&seen) {
            self.0.push(seen);
        }
    }
}

fn s(status: &str, pending: bool, playing: bool) -> Seen {
    (status.to_string(), pending, playing)
}

/// The script: `setup` puts the pass where it is wanted, the start command (answered `reply`),
/// eight steps, then a Stop and four steps.
fn trace(count_in: bool, setup: impl Fn(&mut StudioApp), start: (&str, serde_json::Value), reply: &str) -> Vec<Seen> {
    let dir = transit_test_support::TestDir::new("compat-play");
    let mut app = armed(&dir, count_in);
    setup(&mut app);
    let mut t = Trace(Vec::new());
    t.see(&app);
    assert_eq!(app.run(start.0, start.1).unwrap()["transport"], reply);
    t.see(&app);
    for _ in 0..8 {
        step(&mut app);
        t.see(&app);
    }
    app.run("transport.stop", json!({})).unwrap();
    t.see(&app);
    for _ in 0..4 {
        step(&mut app);
        t.see(&app);
    }
    t.0
}

/// A Play from a position (C2) while recording is ignored (D2): no pending Play, the pass records
/// on, and the Stop then ends it.
#[test]
fn a_play_from_a_position_while_recording_is_ignored() {
    let seen = trace(false, recording, ("transport.play", json!({"from": 96_000})), "no_effect");
    assert_eq!(seen, [s("Recording", false, true), s("Recorded no MIDI notes", false, true), s("Recorded no MIDI notes", false, false)]);
}

/// Play Edit (C3) while recording, over the edit selection 48,000 to 50,048, is ignored (D2): the
/// pass records on from where it was, never inside the selection.
#[test]
fn play_edit_while_recording_is_ignored() {
    let dir = transit_test_support::TestDir::new("compat-play-edit");
    let mut app = armed(&dir, false);
    recording(&mut app);
    app.run("edit.select", json!({"start": 48_000, "end": 50_048})).unwrap();
    let before = app.engine.transport.position;
    assert_eq!(app.run("transport.play_selection", json!({})).unwrap()["transport"], "no_effect");
    for _ in 0..8 {
        step(&mut app);
        assert!(app.engine.transport.recording && app.is_playing() && !app.play_pending(), "{}", app.status);
    }
    assert!(app.engine.transport.position > before && app.engine.transport.position < 48_000, "it plays on: {}", app.engine.transport.position);
}

/// A Play from a position during a count-in cancels the count-in (D2: PlayExact in CountIn
/// cancels), as Play Edit does: the pass ends at once, nothing plays.
#[test]
fn a_play_from_a_position_during_a_count_in_cancels_it() {
    let seen = trace(
        true,
        |app| {
            app.run("transport.record", json!({})).unwrap();
            for _ in 0..3 {
                step(app);
            }
        },
        ("transport.play", json!({"from": 96_000})),
        "submitted",
    );
    // The pass ends at the command; the script's Stop then returns to zero from Stopped.
    let stop = [s("Stop pending", false, false), s("Stopped", false, false)];
    assert_eq!(seen, [&[s("Count-in", false, false)][..], &stop, &stop].concat());
}

/// A Play from a position right after Record, before the audio side took the Record, is ignored
/// (D2 in RecordPending): the stopped Record is not a pending Play (B6), the pass records, and the
/// Stop ends it.
#[test]
fn a_play_from_a_position_before_the_record_is_taken_is_ignored() {
    let seen = trace(
        false,
        |app| {
            app.run("transport.record", json!({})).unwrap();
        },
        ("transport.play", json!({"from": 96_000})),
        "no_effect",
    );
    assert_eq!(
        seen,
        [
            s("Record pending", false, false),
            s("Recording", false, true),
            s("Recorded no MIDI notes", false, true),
            s("Recorded no MIDI notes", false, false),
        ]
    );
}
