//! The position the control channel reports while stopped (`transport.status`), pinned to what the
//! host reported before the lifecycle was attached: the Player's position where it stopped (a
//! stopped Locate or Return to Zero does not move the Player), the new session's start after a
//! session reset, and the new Player's after a device reopen. Written with commands only, so the
//! same test runs on the base. And the step between a reset and its publication (record section
//! 7, from S2d): nothing plays, and a Play pressed then has no effect (C1 in StopPending Reset).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;

fn app() -> StudioApp {
    let engine = Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    for _ in 0..3 {
        step(&mut app);
    }
    app
}

fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

fn steps(app: &mut StudioApp, n: usize) {
    for _ in 0..n {
        step(app);
    }
}

fn reported(app: &mut StudioApp) -> i64 {
    app.run("transport.status", json!({})).unwrap()["position"].as_i64().unwrap()
}

/// Play, then Stop, with the transport stopped afterwards.
fn played_and_stopped(app: &mut StudioApp) -> i64 {
    app.run("transport.play", json!({})).unwrap();
    steps(app, 10);
    assert!(app.is_playing(), "{}", app.status);
    app.run("transport.stop", json!({})).unwrap();
    steps(app, 10);
    assert!(!app.is_playing(), "{}", app.status);
    let stopped = app.player.as_ref().unwrap().position();
    assert!(stopped > 0, "the transport played before the Stop");
    stopped
}

#[test]
fn the_reported_position_while_stopped_is_where_the_player_stopped() {
    let mut app = app();
    let stopped = played_and_stopped(&mut app);
    assert_eq!(reported(&mut app), stopped, "right after a Stop");
    app.run("transport.locate", json!({"at": 96_000})).unwrap();
    steps(&mut app, 3);
    assert_eq!(reported(&mut app), stopped, "a stopped Locate moves the cursor, not the Player");
    app.run("transport.rtz", json!({})).unwrap();
    steps(&mut app, 3);
    assert_eq!(reported(&mut app), stopped, "Return to Zero while stopped");
}

#[test]
fn the_reported_position_after_a_session_reset_is_the_new_sessions_start() {
    let mut app = app();
    played_and_stopped(&mut app);
    app.run("session.new", json!({})).unwrap();
    steps(&mut app, 10);
    assert_eq!(reported(&mut app), 0, "after the reset");
    app.run("transport.locate", json!({"at": 96_000})).unwrap();
    steps(&mut app, 3);
    assert_eq!(reported(&mut app), 0, "a stopped Locate after it");
}

#[test]
fn the_reported_position_after_a_device_reopen_is_the_new_players() {
    let mut app = app();
    played_and_stopped(&mut app);
    app.reopen_with = Some(Box::new(|session, _| transit_playback::Player::prepare_device_free(session).unwrap()));
    app.reconnect_with_player(false).unwrap();
    steps(&mut app, 3);
    let now = app.player.as_ref().unwrap().position();
    assert_eq!(reported(&mut app), now, "the new Player's position");
}

/// Record section 7 (from S2d): the replacement session waits for the reset's Stop. In that step
/// nothing plays (the old Player stopped, the new session not yet published), and a Play pressed
/// then has no effect (C1 in StopPending Reset); once the Stop is acknowledged the session is
/// published and Play starts.
#[test]
fn nothing_plays_between_a_reset_and_its_publication_and_play_then_has_no_effect() {
    use crate::host::lifecycle::{AfterStop, TransportPhase};
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    steps(&mut app, 10);
    assert!(app.is_playing());
    app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
    app.run("session.new", json!({})).unwrap();
    for _ in 0..5 {
        step(&mut app);
        assert_eq!(app.transport_phase(), TransportPhase::StopPending { then: AfterStop::Reset });
        assert!(!app.player.as_ref().unwrap().is_playing(), "the old session's playback has stopped");
        assert!(app.restore_pending, "the new session is not published yet");
    }
    let reply = app.run("transport.play", json!({})).unwrap();
    assert_eq!(reply["transport"], "no_effect", "Play during the reset's pending Stop");
    assert!(!crate::host::testing::play_tracked(&app));
    step(&mut app);
    assert!(!app.player.as_ref().unwrap().is_playing(), "nothing started");
    app.player.as_ref().unwrap().hold_frontiers(false).unwrap();
    steps(&mut app, 3);
    assert_eq!(app.transport_phase(), TransportPhase::Stopped);
    assert!(!app.restore_pending, "published once the Stop was acknowledged");
    app.run("transport.play", json!({})).unwrap();
    steps(&mut app, 10);
    assert!(app.is_playing(), "{}", app.status);
}

/// Without a Player the phase is the simulated transport's (tables B): Playing while it plays,
/// Stopped after Stop.
#[test]
fn without_a_player_the_phase_is_the_simulations() {
    use crate::host::lifecycle::TransportPhase;
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    app.run("transport.play", json!({})).unwrap();
    assert!(app.is_playing());
    assert_eq!(app.transport_phase(), TransportPhase::Playing);
    app.run("transport.stop", json!({})).unwrap();
    assert_eq!(app.transport_phase(), TransportPhase::Stopped);
}
