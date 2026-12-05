//! Play-family starts submitted during a recording pass under the compatibility rule of S2d
//! (`pass_guards=false`: the start is submitted while the pass phase is kept, until S2e), as the
//! base presents them: "Play pending" and a pending Play (the pending and loading look, the Play
//! button's click guard) from the submission until the start's receipt, then "Playing" for an
//! applied receipt; a Stop submitted meanwhile empties the pending Play. Commands, the delivery seam
//! and the device-free Player only, so the same file builds on the base the slice changes: every
//! sequence pinned here is what that base shows for the same script (run there on a `git archive`
//! copy in a fresh target). The clock-wait cases (Play and Play/Stop toggle) are in
//! `audio_devices/s2d_rig_tests.rs`, since only an audio pass waits for the device clock.
//!
//! Such a start can also be refused without a fault (the audio thread refuses Play Edit over an
//! empty selection at the timeline's last position; a Low Latency change publishes a session at
//! once and supersedes the plan a pending start waits for): those refusals, which end the pass as
//! the base's take collection did, are `compat_play_refusal_tests.rs`.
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
        let seen = (app.status.clone(), app.play_pending(), app.is_playing());
        if self.0.last() != Some(&seen) {
            self.0.push(seen);
        }
    }
}

fn s(status: &str, pending: bool, playing: bool) -> Seen {
    (status.to_string(), pending, playing)
}

/// The script: `setup` puts the pass where it is wanted, the start command (answered
/// `submitted`), eight steps, then a Stop and four steps; with `hold`, the receipts are held from
/// the start command, and after three steps a Stop is submitted before they are released.
fn trace(count_in: bool, setup: impl Fn(&mut StudioApp), start: (&str, serde_json::Value), hold: bool) -> Vec<Seen> {
    let dir = transit_test_support::TestDir::new("compat-play");
    let mut app = armed(&dir, count_in);
    setup(&mut app);
    let mut t = Trace(Vec::new());
    t.see(&app);
    if hold {
        app.player.as_ref().unwrap().hold_notices(true);
    }
    assert_eq!(app.run(start.0, start.1).unwrap()["transport"], "submitted");
    t.see(&app);
    if hold {
        for _ in 0..3 {
            step(&mut app);
            t.see(&app);
        }
        assert_eq!(app.run("transport.stop", json!({})).unwrap()["transport"], "submitted");
        t.see(&app);
        app.player.as_ref().unwrap().hold_notices(false);
    }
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

/// A Play from a position (C2) while recording: pending until its receipt, then "Playing"; the
/// pass records on, and the Stop then ends it.
#[test]
fn a_play_from_a_position_while_recording_is_pending_until_its_receipt_then_playing() {
    let seen = trace(false, recording, ("transport.play", json!({"from": 96_000})), false);
    assert_eq!(
        seen,
        [
            s("Recording", false, true),
            s("Play pending", true, true),
            s("Playing", false, true),
            s("Recorded no MIDI notes", false, true),
            s("Recorded no MIDI notes", false, false),
        ]
    );
}

/// The same with the start's receipt held for three blocks: pending (and "Play pending") all the
/// while; a Stop submitted before the receipt empties the pending Play, and the late receipt
/// changes nothing.
#[test]
fn a_stop_before_the_receipt_ends_the_pending_play() {
    let seen = trace(false, recording, ("transport.play", json!({"from": 96_000})), true);
    assert_eq!(
        seen,
        [
            s("Recording", false, true),
            s("Play pending", true, true),
            s("Recorded no MIDI notes", false, true),
            s("Recorded no MIDI notes", false, false),
            s("Stop pending", false, false),
            s("Stopped", false, false),
        ]
    );
}

/// Play Edit (C3) while recording, over the edit selection 48,000 to 50,048 (the range Play Edit
/// reads): pending until its receipt, then "Playing" from the selection's start; playback stops by
/// itself at the selection's end, which ends the pass. Every position published while playing is
/// inside the selection after the receipt, and the transport rests at its end.
#[test]
fn play_edit_while_recording_is_pending_until_it_plays_out() {
    let dir = transit_test_support::TestDir::new("compat-play-edit");
    let mut app = armed(&dir, false);
    recording(&mut app);
    app.run("edit.select", json!({"start": 48_000, "end": 50_048})).unwrap();
    let mut t = Trace(Vec::new());
    t.see(&app);
    assert_eq!(app.run("transport.play_selection", json!({})).unwrap()["transport"], "submitted");
    t.see(&app);
    let mut played = Vec::new();
    for _ in 0..8 {
        step(&mut app);
        t.see(&app);
        if app.is_playing() && !app.play_pending() {
            played.push(app.engine.transport.position);
        }
    }
    let rest = app.engine.transport.position;
    app.run("transport.stop", json!({})).unwrap();
    t.see(&app);
    for _ in 0..4 {
        step(&mut app);
        t.see(&app);
    }
    assert_eq!(
        t.0,
        [
            s("Recording", false, true),
            s("Play pending", true, true),
            s("Playing", false, true),
            s("Recorded no MIDI notes", false, false),
            s("Stop pending", false, false),
            s("Stopped", false, false),
        ]
    );
    assert_eq!((played, rest), (vec![48_512, 49_024, 49_536], 50_048), "the selection's boundary, as the base");
}

/// A Play from a position during a count-in: pending until its receipt, then "Playing".
#[test]
fn a_play_from_a_position_during_a_count_in_is_pending_then_playing() {
    let seen = trace(
        true,
        |app| {
            app.run("transport.record", json!({})).unwrap();
            for _ in 0..3 {
                step(app);
            }
        },
        ("transport.play", json!({"from": 96_000})),
        false,
    );
    assert_eq!(
        seen,
        [
            s("Count-in", false, false),
            s("Play pending", true, false),
            s("Playing", false, true),
            s("Stop pending", false, true),
            s("Stopped", false, false),
        ]
    );
}

/// A Play from a position right after Record, before the audio side took the Record: the stopped
/// Record shows as a pending Play, then the newer Play does, until its receipt.
#[test]
fn a_play_from_a_position_before_the_record_is_taken_is_pending_then_playing() {
    let seen = trace(
        false,
        |app| {
            app.run("transport.record", json!({})).unwrap();
        },
        ("transport.play", json!({"from": 96_000})),
        false,
    );
    assert_eq!(
        seen,
        [
            s("Record pending", true, false),
            s("Play pending", true, false),
            s("Playing", false, true),
            s("Recorded no MIDI notes", false, true),
            s("Recorded no MIDI notes", false, false),
        ]
    );
}
