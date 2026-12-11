//! The speed invariant (ADR 0062 B7, slice S2g): half speed only in StartPending or Playing; every
//! other transition sets normal speed, on the Player too; the simulated transport honors speed.
//! The half-speed Record refusal stays (`live_cycle_tests`: Record refused while playing at half
//! speed, HalfSpeed refused while a recording is pending or under way). Commands, the device-free
//! Player and its seams only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::host::lifecycle::{Speed, TransportPhase};
use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;

const STILL_UPDATING: &str = "The audio session is still updating; try again after it applies";

fn app() -> StudioApp {
    let engine = Engine::default();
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

/// Steps until `done` (at most `limit`).
fn until(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            return;
        }
        step(app);
    }
    assert!(done(app), "not reached in {limit} steps: {:?} {}", app.lifecycle.phase, app.status);
}

/// The lifecycle's speed and the Player's.
fn speeds(app: &StudioApp) -> (Speed, f32) {
    (app.lifecycle.speed, app.player.as_ref().unwrap().speed())
}

/// HalfSpeed from Stopped whose start its preconditions refuse (the audio side has not taken the
/// session): the half speed set before the submission goes back to normal with the phase, on the
/// Player too, so a later Play plays at normal speed. Before S2g the half speed stayed.
#[test]
fn a_half_speed_start_refused_before_submission_leaves_normal_speed() {
    let mut app = app();
    app.admission.reset_preparation_pending = true;
    assert_eq!(app.run("transport.half_speed", json!({})).unwrap_err(), STILL_UPDATING);
    assert_eq!((app.lifecycle.phase, speeds(&app)), (TransportPhase::Stopped, (Speed::Normal, 1.0)));
    app.admission.reset_preparation_pending = false;
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "submitted");
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Playing);
    assert_eq!(speeds(&app), (Speed::Normal, 1.0), "Play plays at normal speed");
}

/// R2: HalfSpeed from Stopped is submitted, then its Play is refused by the audio side (a newer
/// session published under it; the test publishes it itself, since a Low Latency change now waits
/// for `sync_allowed()`, ADR 0062's ruling of 2026-12-11): the group ends in Stopped with normal
/// speed, on the Player too. Before S2g the half speed stayed.
#[test]
fn a_refused_half_speed_play_returns_to_normal_speed() {
    let mut app = app();
    app.run("track.new", json!({"kind": "audio"})).unwrap();
    assert_eq!(app.run("transport.half_speed", json!({})).unwrap()["transport"], "submitted");
    app.run("track.new", json!({"kind": "audio"})).unwrap();
    assert!(app.sync_player_session(), "the newer session is published");
    assert_eq!((app.lifecycle.phase, speeds(&app)), (TransportPhase::StartPending, (Speed::Half, 0.5)));
    until(&mut app, 20, |a| a.lifecycle.phase != TransportPhase::StartPending);
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped, "{}", app.status);
    assert!(!app.player.as_ref().unwrap().is_playing());
    assert_eq!(speeds(&app), (Speed::Normal, 1.0));
}

/// R13 while playing at half speed, met by a Locate without a Stop: the lifecycle becomes Stopped
/// and both speeds become Normal. The assertions before reconnect discriminate S2g from main. The
/// subsequent reconnect, Play and Record are preservation checks; main also passes that later
/// sequence.
#[test]
fn a_fault_at_half_speed_returns_to_normal_speed() {
    let dir = transit_test_support::TestDir::new("s2g-speed-fault");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    app.run("transport.half_speed", json!({})).unwrap();
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Playing);
    assert_eq!(speeds(&app), (Speed::Half, 0.5));
    app.player.as_ref().unwrap().fault_runtime();
    assert!(app.run("transport.locate", json!({"at": 48_000})).is_err(), "the Locate meets the fault");
    assert!(app.lifecycle.faulted && app.lifecycle.phase == TransportPhase::Stopped, "R13: {:?}", app.lifecycle.phase);
    assert_eq!(speeds(&app), (Speed::Normal, 1.0));
    app.reopen_with = Some(Box::new(|session, _cfg| transit_playback::Player::prepare_device_free(session).unwrap()));
    app.reconnect_with_player(false).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    assert!(!app.lifecycle.faulted);
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Playing);
    assert_eq!(speeds(&app), (Speed::Normal, 1.0));
    assert_eq!(app.run("transport.record", json!({})).unwrap()["transport"], "submitted", "{}", app.status);
}

/// Tables B: the simulated transport (no Player) advances by `dt` times the rate times its speed:
/// half after HalfSpeed, normal again after Stop and Play. Before S2g HalfSpeed played at normal
/// speed.
#[test]
fn the_simulated_transport_honors_half_speed() {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let sr = app.engine.session().sample_rate.as_f64();
    app.run("transport.half_speed", json!({})).unwrap();
    assert!(app.is_playing());
    let from = app.engine.transport.position;
    app.handle_transport(0.5);
    assert_eq!(app.engine.transport.position - from, (0.5 * sr * 0.5) as i64, "half speed");
    app.run("transport.stop", json!({})).unwrap();
    assert!(!app.is_playing());
    app.run("transport.play", json!({})).unwrap();
    let from = app.engine.transport.position;
    app.handle_transport(0.5);
    assert_eq!(app.engine.transport.position - from, (0.5 * sr) as i64, "normal speed after Stop and Play");
}
