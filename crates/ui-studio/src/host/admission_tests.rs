//! The admission boundary (ADR 0062 section 7, slice S2c) on the device-free Player: a command's
//! transport requests are admitted before it returns, with today's meanings, and it answers with
//! what happened (B13).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;
use transit_model::TrackId;
use transit_time::Range;

/// The device-free host over the default session, a few blocks in.
fn app() -> StudioApp {
    let engine = Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    for _ in 0..3 {
        step(&mut app);
    }
    app
}

/// The device-free host with one armed MIDI track; its scratch folder stays alive with it.
fn armed() -> (StudioApp, transit_test_support::TestDir) {
    let dir = transit_test_support::TestDir::new("admission");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    (app, dir)
}

/// One audio block, then the host step.
fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

/// Steps until `done`, at most `limit`.
fn until(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            return;
        }
        step(app);
    }
    assert!(done(app), "not reached in {limit} steps: {}", app.status);
}

/// The attempts to reopen the device ran out: every start is refused until the user reconnects.
fn reopen_gave_up(app: &mut StudioApp) {
    use transit_playback::reopen::ReopenCause;
    for _ in 0..10 {
        if app.reopen.gave_up() {
            return;
        }
        if !app.reopen.pending() {
            app.reopen.trouble(ReopenCause::DriverReset, 0.0);
        }
        app.reopen.attempted(false, 0.0);
    }
    assert!(app.reopen.gave_up());
}

#[test]
fn admission_is_synchronous_with_todays_meanings() {
    let mut app = app();
    // Play: the Player's start is submitted and tracked when the command returns.
    let reply = app.run("transport.play", json!({})).unwrap();
    assert_eq!(reply["transport"], "submitted");
    assert!(app.play_pending(), "the Play is tracked at once");
    assert_eq!(app.status, "Play pending");
    assert!(app.engine.transport_requests.is_empty(), "nothing waits for a frame");
    until(&mut app, 20, StudioApp::is_playing);
    // Play while playing changes nothing, as before.
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "no_effect");
    // Stop: pending when the command returns.
    assert_eq!(app.run("transport.stop", json!({})).unwrap()["transport"], "submitted");
    assert!(app.midi_stop_pending());
    assert_eq!(app.status, "Stop pending");
    until(&mut app, 20, |a| !a.is_playing() && !a.midi_stop_pending());
    // A command that moves no transport answers as before, with no transport field.
    let reply = app.run("track.new", json!({"kind": "midi"})).unwrap();
    assert!(reply.get("transport").is_none(), "{reply}");
}

/// B13: a refused transport command fails at once with the reason (it used to answer `Ok` and
/// say the reason on the status line a frame later).
#[test]
fn a_refused_transport_command_fails_at_once_with_its_reason() {
    let mut app = app();
    app.run("track.new", json!({"kind": "midi"})).unwrap();
    let refused = app.run("transport.record", json!({})).unwrap_err();
    assert_eq!(refused, "No track is record-enabled: click the R button on the track to record.");
    assert_eq!(app.status, refused, "the status line still says it");
    assert!(app.take_plan.is_none() && !app.recording_active());
    // A start refused while the device waits to be reconnected.
    reopen_gave_up(&mut app);
    let refused = app.run("transport.play", json!({})).unwrap_err();
    assert_eq!(refused, "The audio device did not reopen after the driver reset. Use Audio › Reconnect Device.");
    assert!(!app.play_pending());
}

#[test]
fn locate_then_play_keeps_the_locate_when_play_is_refused() {
    let mut app = app();
    app.engine.session_mut().edit.selection = Range::new(48_000, 96_000);
    reopen_gave_up(&mut app);
    // `edit.play_timeline` queues a Locate, then a Play: the Play is refused, the Locate stays.
    let refused = app.run("edit.play_timeline", json!({})).unwrap_err();
    assert!(refused.starts_with("The audio device did not reopen"), "{refused}");
    assert_eq!(app.cursor(), 48_000, "the Locate stays applied");
    assert_eq!(app.midi_transport.retained, 48_000);
    assert!(!app.play_pending() && !app.is_playing());
}

/// B13: a transport command made while a take-safe locate waits to resume the pass is deferred,
/// and says so.
#[test]
fn a_command_during_a_take_safe_locate_is_deferred() {
    let (mut app, _dir) = armed();
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| a.engine.transport.recording && a.is_playing());
    assert_eq!(app.run("transport.locate", json!({"at": 96_000})).unwrap()["transport"], "submitted");
    assert_eq!(app.midi_transport.take_locate, Some(96_000));
    let reply = app.run("transport.locate", json!({"at": 144_000})).unwrap();
    assert_eq!(reply["transport"], "deferred");
    assert_eq!(app.midi_transport.deferred, [transit_engine::TransportRequest::Locate(144_000)]);
}

#[test]
fn recovery_admits_its_reset() {
    let dir = transit_test_support::TestDir::new("admission-recovery");
    let root = dir.join("Autosave");
    let mut first = StudioApp::new(Engine::default(), None, Services::default());
    first.autosave_dir = Some(root.clone());
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    drop(first);
    let mut app = app();
    app.autosave_dir = Some(root.clone());
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 20, StudioApp::is_playing);
    let left = transit_engine::autosave::leftovers(&root);
    assert_eq!(left.len(), 1);
    let generation = app.admission.reset_generation;
    app.recover(&left[0]);
    // The recovered session's reset is admitted before `recover` returns: nothing waits for a
    // frame, and the old playback's Stop is pending as a reset's.
    assert!(app.engine.session().track_by_name("Vocal").is_some());
    assert!(app.engine.transport_requests.is_empty());
    assert_eq!(app.admission.reset_generation, generation + 1);
    assert!(app.midi_stop_pending());
    assert!(matches!(app.transport_phase(), crate::host::lifecycle::TransportPhase::StopPending { then: crate::host::lifecycle::AfterStop::Reset }));
}
