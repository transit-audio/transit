//! The S2d behavior changes of ADR 0062 (section 13: B1, B2, B3 phase, B8, B10 payload, B12, D4,
//! D5, D9, D10), each through commands on the device-free Player, as a user or a script drives
//! the app. Written with commands, the delivery seams and the device-free step only, so the same
//! file builds on the base the slice changes, where every one of these tests fails.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;

/// The history guard's refusal (`actions.rs`), the same text before and after the slice.
const HISTORY_REFUSED: &str = "Stop recording before using Undo or Redo.";

/// The device-free host over the default session, a few blocks in.
fn app() -> StudioApp {
    let engine = Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    steps(&mut app, 3);
    app
}

/// The device-free host with one armed MIDI track; its scratch folder stays alive with it.
fn armed() -> (StudioApp, transit_test_support::TestDir) {
    let dir = transit_test_support::TestDir::new("s2d-behavior");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    (app, dir)
}

/// One audio block, then the host step.
fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

fn steps(app: &mut StudioApp, n: usize) {
    for _ in 0..n {
        step(app);
    }
}

/// One audio block, then the step's receipts and transport blocks only (H1, H4, H5): the frame's
/// later input setup says this device-free Player has no audio input, over the status line a
/// test reads.
fn quiet_step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host_receipts();
    app.handle_transport(0.0);
}

/// Steps until `done`. // timing: a stall bound on device-free blocks that only ends a hung wait;
/// success requires the named state.
fn until(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            return;
        }
        step(app);
    }
    assert!(done(app), "not reached in {limit} steps: {}", app.status);
}

/// A MIDI pass recording from the cursor, latched and playing.
fn recording() -> (StudioApp, transit_test_support::TestDir) {
    let (mut app, dir) = armed();
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| a.engine.transport.recording && a.is_playing());
    steps(&mut app, 5);
    (app, dir)
}

/// What a script reads from the control channel.
fn status(app: &mut StudioApp) -> serde_json::Value {
    app.run("transport.status", json!({})).unwrap()
}

/// B1: during a count-in the transport does not report recording; it does once the take latched.
#[test]
fn b1_the_recording_flag_waits_for_the_latch() {
    let (mut app, _dir) = armed();
    app.ui.count_in = true;
    app.ui.count_in_bars = 1;
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 20, |a| a.count_in_state().is_some());
    // The count-in has begun on the audio thread and its Record has been acknowledged.
    steps(&mut app, 5);
    assert!(app.count_in_state().is_some(), "still counting in");
    assert_eq!(status(&mut app)["recording"], false, "the count-in is not recording");
    assert!(!app.engine.transport.recording);
    until(&mut app, 400, |a| a.count_in_state().is_none() && a.is_playing());
    steps(&mut app, 2);
    assert_eq!(status(&mut app)["recording"], true, "recording from the latch");
}

/// B2: a Stop out of a take is not a record operation: Undo works at once, while the record-off and
/// the Stop are still unconfirmed.
#[test]
fn b2_parking_after_a_take_is_not_a_record_operation() {
    let (mut app, _dir) = recording();
    app.player.as_ref().unwrap().hold_notices(true);
    app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
    app.run("transport.stop", json!({})).unwrap();
    steps(&mut app, 3);
    assert!(!app.player.as_ref().unwrap().is_playing(), "the Player applied the Stop");
    assert_ne!(app.run("edit.undo", json!({})), Err(HISTORY_REFUSED.to_string()), "Undo right after Stop ends a take");
    app.player.as_ref().unwrap().hold_notices(false);
    app.player.as_ref().unwrap().hold_frontiers(false).unwrap();
    steps(&mut app, 5);
}

/// B2: a take-safe locate is a record operation until the pass resumes: Undo stays refused once its
/// record-off is acknowledged and while its Stop is not.
#[test]
fn b2_a_take_safe_locate_is_a_record_operation_until_it_resumes() {
    let (mut app, _dir) = recording();
    // The take-safe locate's Stop stays unacknowledged; its record-off is acknowledged.
    app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
    app.run("transport.locate", json!({"at": 96_000})).unwrap();
    steps(&mut app, 5);
    assert_eq!(app.run("edit.undo", json!({})), Err(HISTORY_REFUSED.to_string()), "the pass resumes at the click: still a record operation");
}

/// B3 (phase): the count-in is left only by the record start's own stage. A frame that runs
/// before the audio thread has begun the count-in does not end it.
#[test]
fn b3_a_frame_before_the_count_in_begins_does_not_end_it() {
    let (mut app, _dir) = armed();
    app.ui.count_in = true;
    app.ui.count_in_bars = 1;
    app.run("transport.record", json!({})).unwrap();
    assert_eq!(app.status, "Count-in");
    // A frame with no audio block before it.
    app.step_host_receipts();
    app.handle_transport(0.0);
    assert_eq!(app.status, "Count-in", "nothing has started");
    assert!(!app.engine.transport.recording);
    for _ in 0..20 {
        if app.count_in_state().is_some() {
            break;
        }
        quiet_step(&mut app);
    }
    assert!(app.count_in_state().is_some(), "the count-in clicks");
    assert_eq!(app.status, "Count-in");
}

/// B8: during a take-safe locate the readback goes on: the transport reports the stopped Player
/// while the resume waits for the Stop's acknowledgment.
#[test]
fn b8_a_take_safe_locate_keeps_the_readback() {
    let (mut app, _dir) = recording();
    app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
    app.run("transport.locate", json!({"at": 96_000})).unwrap();
    steps(&mut app, 5);
    assert!(!app.player.as_ref().unwrap().is_playing(), "the Player applied the Stop");
    assert_eq!(status(&mut app)["playing"], false, "the readback follows the Player");
    app.player.as_ref().unwrap().hold_frontiers(false).unwrap();
    until(&mut app, 400, |a| a.engine.transport.recording && a.is_playing());
}

/// B10 (payload): the count-in plan belongs to the pass. Stop during a count-in ends the pass and
/// its count-in display data with it, before the audio thread has applied the Stop.
#[test]
fn b10_the_count_in_plan_ends_with_its_pass() {
    let (mut app, _dir) = armed();
    app.ui.count_in = true;
    app.ui.count_in_bars = 2;
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 20, |a| a.count_in_label().is_some());
    app.run("transport.stop", json!({})).unwrap();
    assert_eq!(app.count_in_label(), None, "the pass ended with Stop");
    until(&mut app, 20, |a| a.count_in_state().is_none());
    assert_eq!(app.count_in_label(), None);
}

/// B12: the record-guarded actions are refused from the moment Record is admitted, before the
/// audio thread has acknowledged it.
#[test]
fn b12_undo_is_refused_as_soon_as_record_is_admitted() {
    let (mut app, _dir) = armed();
    let tracks = app.engine.session().tracks.len();
    app.run("transport.record", json!({})).unwrap();
    assert_eq!(app.run("edit.undo", json!({})), Err(HISTORY_REFUSED.to_string()));
    assert_eq!(app.engine.session().tracks.len(), tracks, "the armed track is still there");
}

/// B12 (the exclusive half): a measurement needs the transport stopped with nothing outstanding;
/// it is refused from the moment Record is admitted (here Record and Measure in one drain), not
/// only once the audio thread has acknowledged the start.
#[test]
fn b12_a_measurement_is_refused_as_soon_as_record_is_admitted() {
    let (mut app, _dir) = armed();
    let synth = app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("instrument.external", json!({"track": synth, "return": "In 1"})).unwrap();
    let measure = |app: &mut StudioApp| app.run("instrument.measure_external", json!({"track": synth})).unwrap_err();
    let stopped = measure(&mut app);
    assert!(!stopped.contains("Stop the transport"), "stopped, it is refused for another reason: {stopped}");
    app.run("transport.record", json!({})).unwrap();
    let why = measure(&mut app);
    assert!(why.contains("Stop the transport to measure."), "{why}");
}

/// D5 (the loop half): a loop change while the Stop is pending sends the stopping Player nothing;
/// playback starts again once the stop completes.
#[test]
fn d5_a_loop_change_while_stopping_sends_nothing() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 20, StudioApp::is_playing);
    steps(&mut app, 5);
    let player = app.player.as_ref().unwrap();
    player.hold_frontiers(true).unwrap();
    player.hold_notices(true);
    app.run("transport.stop", json!({})).unwrap();
    // Before the audio thread has applied the Stop: Cycle on, and steps that would retarget it.
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    for _ in 0..3 {
        app.step_host(0.0, 0.0, std::time::Duration::ZERO);
    }
    // The audio thread takes whatever was sent (their receipts held), then they are counted.
    let player = app.player.as_ref().unwrap();
    for _ in 0..3 {
        player.step_device_free();
    }
    player.hold_notices(false);
    let mut buffer = [None; 64];
    let n = player.poll_notices(&mut buffer).unwrap();
    let loops = buffer[..n]
        .iter()
        .flatten()
        .filter(
            |notice| matches!(notice, transit_playback::PlayerNotice::Action(r) if matches!(r.payload, transit_playback::PlayerCommand::SetLoop(_))),
        )
        .count();
    assert_eq!(loops, 0, "no loop change reached the stopping Player");
    player.hold_frontiers(false).unwrap();
    steps(&mut app, 10);
    assert!(!app.is_playing());
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 20, StudioApp::is_playing);
}

/// D4: Space twice quickly restarts playback once the stop completes: the second press is a start
/// held for the Stop, never a second Stop.
#[test]
fn d4_space_twice_restarts_playback_once_the_stop_completes() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 20, StudioApp::is_playing);
    steps(&mut app, 5);
    assert_eq!(app.run("transport.toggle", json!({})).unwrap()["transport"], "submitted");
    // Again, before the audio thread has applied the Stop.
    assert_eq!(app.run("transport.toggle", json!({})).unwrap()["transport"], "held");
    for _ in 0..20 {
        step(&mut app);
    }
    assert!(app.is_playing(), "playing again: {}", app.status);
}

/// D5: a Locate while the Stop is pending sends the stopping Player nothing; the playhead lands on
/// the target when the stop completes.
#[test]
fn d5_a_locate_while_stopping_sends_nothing_and_parks_at_the_target() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 20, StudioApp::is_playing);
    steps(&mut app, 5);
    app.run("transport.stop", json!({})).unwrap();
    // Before the audio thread has applied the Stop.
    app.run("transport.locate", json!({"at": 96_000})).unwrap();
    steps(&mut app, 10);
    assert!(!app.is_playing());
    assert_eq!(app.cursor(), 96_000, "parked at the target");
    let player = app.player.as_ref().unwrap().position();
    assert!(player < 96_000, "no Locate reached the stopping Player: it is where it stopped ({player})");
}

/// D9: a second Stop while the first is pending returns to the start when the stop completes,
/// whatever the moment's observations said.
#[test]
fn d9_a_second_stop_while_stopping_returns_to_zero() {
    let mut app = app();
    app.run("transport.locate", json!({"at": 48_000})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 20, StudioApp::is_playing);
    steps(&mut app, 5);
    app.run("transport.stop", json!({})).unwrap();
    // Again, before the audio thread has applied the first.
    app.run("transport.stop", json!({})).unwrap();
    steps(&mut app, 10);
    assert!(!app.is_playing());
    assert_eq!(app.cursor(), 0, "returned to the start");
}

/// D10: a Locate while a take-safe locate waits retargets the pending resume: it is not deferred,
/// and the pass resumes at the last target, never restarting at the first.
#[test]
fn d10_a_locate_during_a_take_safe_locate_retargets_the_resume() {
    let (mut app, _dir) = recording();
    app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
    app.run("transport.locate", json!({"at": 96_000})).unwrap();
    steps(&mut app, 2);
    let reply = app.run("transport.locate", json!({"at": 192_000})).unwrap();
    assert_ne!(reply["transport"], "deferred", "{reply}");
    app.player.as_ref().unwrap().hold_frontiers(false).unwrap();
    let mut at_first = false;
    for _ in 0..400 {
        step(&mut app);
        let position = app.player.as_ref().unwrap().position();
        at_first |= (96_000..192_000).contains(&position);
        if app.engine.transport.recording && app.is_playing() && position >= 192_000 {
            break;
        }
    }
    assert!(!at_first, "no pass restarted at the first target");
    assert!(app.engine.transport.recording && app.is_playing(), "resumed: {}", app.status);
    assert!(app.player.as_ref().unwrap().position() >= 192_000);
    assert_eq!(app.cursor(), 192_000, "the cursor at the resumed pass's start");
}

/// Not a change (B6 is S2f's): a Record from stopped shows as a pending Play until its own receipt,
/// also once its stage has moved on (the count-in began) before that receipt arrived.
#[test]
fn a_stopped_record_stays_a_pending_play_until_its_receipt_across_its_stages() {
    let (mut app, _dir) = armed();
    app.ui.count_in = true;
    app.ui.count_in_bars = 1;
    app.player.as_ref().unwrap().hold_notices(true);
    app.run("transport.record", json!({})).unwrap();
    assert!(app.play_pending(), "admitted");
    until(&mut app, 20, |a| a.count_in_label().is_some());
    assert!(app.play_pending(), "counting in, the Record's receipt still held");
    app.player.as_ref().unwrap().hold_notices(false);
    steps(&mut app, 2);
    assert!(!app.play_pending(), "its receipt arrived");
}
