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
    until(&mut app, 400, |a| a.engine.transport.recording && a.is_playing() && !crate::host::testing::record_tracked(a));
    app.player.as_ref().unwrap().hold_notices(true);
    app.run("transport.locate", json!({"at": 96_000})).unwrap();
    until(&mut app, 40, |a| !crate::host::testing::stop_tracked(a) && !a.is_playing());
    assert!(crate::host::testing::record_tracked(&app), "the record-off is still tracked: its receipt is held");
    for _ in 0..5 {
        step(&mut app);
        assert_eq!(app.transport_phase(), TransportPhase::StopPending { then: AfterStop::Resume(96_000) });
        assert_eq!(crate::host::testing::resume_target(&app), Some(96_000), "no resume while the record-off is outstanding");
    }
    app.player.as_ref().unwrap().hold_notices(false);
    until(&mut app, 40, |a| crate::host::testing::resume_target(a).is_none());
    assert_eq!(app.take_plan.as_ref().map(|plan| plan.start), Some(96_000), "the pass resumed at the target");
    assert_eq!(app.record_start, 96_000);
}

/// Several distinguishable receipts held back reach the host in the order the Player produced
/// them once released, read straight from the device-free Player's drain.
#[test]
fn several_held_receipts_are_released_in_their_order() {
    use transit_playback::PlayerNotice;
    let engine = Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    player.step_device_free();
    player.hold_notices(true);
    let submitted = [player.play(0, None, None).unwrap(), player.locate(48_000).unwrap(), player.locate(96_000).unwrap()];
    let mut buffer = [None; 64];
    for _ in 0..10 {
        player.step_device_free();
        assert_eq!(player.poll_notices(&mut buffer).unwrap(), 0, "held");
    }
    player.hold_notices(false);
    let count = player.poll_notices(&mut buffer).unwrap();
    let delivered: Vec<_> = buffer
        .iter()
        .take(count)
        .filter_map(|n| match n {
            Some(PlayerNotice::Action(r)) => Some(r.sequence),
            _ => None,
        })
        .collect();
    assert_eq!(delivered, submitted, "in the order the Player produced them");
}

/// Staging (b): what the host drained from a Player carries that Player's runtime and is checked
/// again where it is delivered. A Stop's completion drained from the old Player and delivered
/// after the Player was replaced parks nothing; the same delivery without a replacement parks.
#[test]
fn an_old_players_drained_completion_delivered_after_the_replacement_is_dropped() {
    for replaced in [false, true] {
        let mut app = app();
        app.run("transport.play", json!({})).unwrap();
        until(&mut app, 40, |a| a.is_playing() && !a.play_pending());
        // The Stop's frontier is held so the drain below is the one that sees it.
        app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
        app.run("transport.stop", json!({})).unwrap();
        for _ in 0..10 {
            app.player.as_ref().unwrap().step_device_free();
        }
        app.player.as_ref().unwrap().hold_frontiers(false).unwrap();
        let drained = app.drain_tagged();
        let frontier = drained.iter().copied().find(|t| t.event() == crate::host::lifecycle::Event::StopFrontier);
        let frontier = frontier.expect("the drain saw the Stop complete");
        let stopped_at = app.player.as_ref().unwrap().position();
        assert!(stopped_at > 0, "the transport played before the Stop");
        if replaced {
            let new = transit_playback::Player::prepare_device_free(app.engine.session_arc()).unwrap();
            app.player = Some(new);
            let _ = app.admit(crate::host::Cause::OldPlayerRetired);
        }
        app.midi_transport.retained = 0;
        let delivered = app.lifecycle_deliver(frontier).is_some();
        assert_eq!(delivered, !replaced, "replaced: {replaced}");
        // Parked: the completion keeps the applied stop position as the retained one (R6).
        let parked = app.midi_transport.retained == stopped_at;
        assert_eq!(parked, !replaced, "replaced: {replaced}");
    }
}
