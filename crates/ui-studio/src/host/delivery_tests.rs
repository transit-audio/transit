//! The device-free Player's delivery seam (ADR 0062 S2d staging, test hooks only): receipts and
//! acknowledgment frontiers held back and released deterministically, through the host's own
//! drain. Behavior-neutral: it moves no request, only when the host sees its acknowledgment.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::host::lifecycle::{AfterStop, TransportPhase};
use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;
use transit_model::TrackId;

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

fn until(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            return;
        }
        step(app);
    }
    assert!(done(app), "not reached in {limit} steps: {}", app.status);
}

#[test]
fn held_receipts_reach_the_host_in_order_once_released() {
    let mut app = app();
    app.player.as_ref().unwrap().hold_notices(true);
    app.run("transport.play", json!({})).unwrap();
    for _ in 0..20 {
        step(&mut app);
    }
    assert!(app.play_pending(), "the Play's receipt is held");
    app.player.as_ref().unwrap().hold_notices(false);
    step(&mut app);
    assert!(!app.play_pending(), "released: the receipt retires the Play");
}

#[test]
fn held_frontiers_keep_a_stop_tracked_until_released() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 40, |a| a.is_playing() && !a.play_pending());
    app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
    app.run("transport.stop", json!({})).unwrap();
    for _ in 0..20 {
        step(&mut app);
    }
    assert!(app.midi_stop_pending(), "the Stop's frontier is held");
    app.player.as_ref().unwrap().hold_frontiers(false).unwrap();
    step(&mut app);
    assert!(!app.midi_stop_pending(), "released: the frontier retires the Stop");
}

/// Owed by S1 (#739), at host level: a take-safe locate whose Stop frontier reaches the host while
/// its record-off's receipt is held still reads as stopping to resume, through `step_host`; once
/// the receipt is released the pass resumes at the target.
#[test]
fn a_resume_step_with_the_stop_retired_and_the_record_off_held_reads_as_stopping_to_resume() {
    let dir = transit_test_support::TestDir::new("delivery");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| a.engine.transport.recording && a.is_playing() && a.player_requests.recording.is_none());
    app.player.as_ref().unwrap().hold_notices(true);
    app.run("transport.locate", json!({"at": 96_000})).unwrap();
    until(&mut app, 40, |a| !a.midi_stop_pending() && !a.is_playing());
    assert!(app.player_requests.recording.is_some(), "the record-off is still tracked: its receipt is held");
    for _ in 0..5 {
        step(&mut app);
        assert_eq!(app.transport_phase(), TransportPhase::StopPending { then: AfterStop::Resume(96_000) });
        assert_eq!(app.midi_transport.take_locate, Some(96_000), "no resume while the record-off is outstanding");
    }
    app.player.as_ref().unwrap().hold_notices(false);
    until(&mut app, 40, |a| a.midi_transport.take_locate.is_none());
    assert!(app.take_plan.is_some(), "the pass resumed at the target");
}
