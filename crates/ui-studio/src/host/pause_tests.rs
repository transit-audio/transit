//! Pause while stopped has no effect (ADR 0062 D6, slice S2g). Attempts are observed, not only the
//! phase: Stop submissions are counted at the Player port before any check or Player call.
//! Commands, the device-free Player and its seams only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::player_port::stop_attempts_for_test;
use crate::host::lifecycle::{AfterStop, ParkEnd, TransportPhase};
use crate::{Services, StudioApp};
use serde_json::json;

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

/// Stopped after a Locate to 48 000 (the retained position, the cursor): Pause attempts no Stop,
/// answers `no_effect`, and over the following steps nothing changes: no Stop, the line, the
/// retained position and the cursor stay. Before S2g it parked at the cursor: a Stop submitted,
/// "Stop pending" then "Stopped", and the retained position set to where the Player stood.
#[test]
fn a_stopped_pause_attempts_no_stop_and_answers_no_effect() {
    let mut app = app();
    app.run("transport.locate", json!({"at": 48_000})).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    let seen = |app: &StudioApp| (stop_attempts_for_test(), app.status.to_string(), app.retained(), app.cursor(), app.lifecycle.phase);
    let before = seen(&app);
    assert_eq!(before.4, TransportPhase::Stopped);
    assert_eq!(app.run("transport.pause", json!({})).unwrap()["transport"], "no_effect");
    assert_eq!(seen(&app), before, "at the admission");
    for _ in 0..5 {
        step(&mut app);
    }
    assert_eq!(seen(&app), before, "after it");
}

/// The Stop the host requires (before a session replacement or a quit while a pass is under way,
/// when the autosave closes, before a Player replacement while playing) is admitted as the Pause
/// row, so while stopped it attempts no Stop either.
#[test]
fn a_host_stop_while_stopped_attempts_no_stop() {
    let mut app = app();
    let stops = stop_attempts_for_test();
    assert_eq!(app.admit(crate::host::Cause::Stop), Ok(crate::host::lifecycle::Disposition::NoEffect));
    assert_eq!((stop_attempts_for_test(), app.lifecycle.phase), (stops, TransportPhase::Stopped));
}

/// Pause outside Stopped is unchanged: while playing it parks at the cursor with its Stop.
#[test]
fn pause_while_playing_still_parks_with_its_stop() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    for _ in 0..40 {
        if app.lifecycle.phase == TransportPhase::Playing {
            break;
        }
        step(&mut app);
    }
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing);
    let stops = stop_attempts_for_test();
    assert_eq!(app.run("transport.pause", json!({})).unwrap()["transport"], "submitted");
    assert_eq!(stop_attempts_for_test(), stops + 1);
    assert_eq!(app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } });
}
