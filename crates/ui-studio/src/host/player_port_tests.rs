//! The real Player port (ADR 0062 S2d staging (d)), unattached, on the device-free Player.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::Services;
use crate::host::lifecycle::{RecordStart, Submission, Submitted};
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

fn tracked(s: Submitted<Sequence>) -> Sequence {
    match s {
        Submitted::Tracked(sequence) => sequence,
        other => panic!("not tracked: {other:?}"),
    }
}

/// The Stop-first order through the real Player: the Stop is submitted, an audio block runs in
/// between, then the pass is finalized with its own record-off, which takes a later sequence; the
/// take is finalized and the pass ends as the legacy Stop ends it.
#[test]
fn a_stop_is_submitted_before_the_finalization_and_its_record_off_with_a_block_between() {
    let dir = transit_test_support::TestDir::new("port");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| a.engine.transport.recording && a.is_playing());
    let clips_before = app.engine.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>();
    let mut port = PlayerPort::new(&mut app);
    let stop = tracked(port.submit(Submission::Stop));
    // A callback between the two submissions.
    port.app.player.as_ref().unwrap().step_device_free();
    let record_off = tracked(port.finish_pass(false).unwrap());
    assert!(stop < record_off, "the Stop is submitted first");
    assert!(app.take_plan.is_none(), "the take is finalized");
    let clips_after = app.engine.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>();
    assert!(clips_after >= clips_before);
}

/// Every submission kind is Faulted on a faulted runtime, and Start and Record are refused (not
/// Faulted) where their preconditions or their preparation are missing.
#[test]
fn faulted_and_refused_results_map_faithfully() {
    let mut app = app();
    // Record without a prepared start: NoPreparedRecording, a refusal.
    let start = RecordStart { ticket: ready_ticket(), from: Some(0), count_in: None };
    let mut port = PlayerPort::new(&mut app);
    assert_eq!(port.submit(Submission::Record(start)), Submitted::Refused);
    // A Play-family start refused by its preconditions (the device waits to be reconnected).
    for _ in 0..10 {
        if port.app.reopen.gave_up() {
            break;
        }
        if !port.app.reopen.pending() {
            port.app.reopen.trouble(transit_playback::reopen::ReopenCause::DriverReset, 0.0);
        }
        port.app.reopen.attempted(false, 0.0);
    }
    assert_eq!(port.submit(Submission::Start(crate::host::lifecycle::StartCommand::Play)), Submitted::Refused);
    // A faulted runtime: every kind the port submits is Faulted.
    let mut app = self::app();
    app.player.as_ref().unwrap().fault_runtime();
    app.player.as_ref().unwrap().step_device_free();
    let mut port = PlayerPort::new(&mut app);
    for submission in [Submission::Stop, Submission::Locate(48_000), Submission::Release, Submission::SetLoop, Submission::RecordOff] {
        assert_eq!(port.submit(submission), Submitted::Faulted, "{submission:?}");
    }
    assert_eq!(port.finish_pass(true), Some(Submitted::Faulted));
}

fn ready_ticket() -> transit_playback::record::start::Ticket {
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
    control.prepare().unwrap().ticket()
}

/// With no render running, a cancel and a poll return no Stops; the render's own orchestration is
/// untouched (render ownership is S2e's).
#[test]
fn a_render_cancel_and_poll_without_a_render_return_no_stops() {
    let mut app = app();
    let mut port = PlayerPort::new(&mut app);
    let ledger = Ledger::default();
    assert!(port.host(Effect::CancelRender(crate::host::lifecycle::CancelReason::Dialog), &ledger).is_empty());
    assert!(port.host(Effect::TrackRenderObligations, &ledger).is_empty());
}

/// The held start is admitted nested, through the host's own admission: Play is submitted.
#[test]
fn a_held_start_is_admitted_nested() {
    let mut app = app();
    let mut port = PlayerPort::new(&mut app);
    port.admit_held(Held { start: StartCommand::Play, generation: 0 });
    assert!(app.play_pending(), "the held Play was submitted");
}

/// What is drained carries the current Player's runtime, which moves at the Player's retirement.
#[test]
fn the_port_stamps_with_the_current_players_runtime() {
    let mut app = app();
    let before = PlayerPort::new(&mut app).runtime();
    let new = transit_playback::Player::prepare_device_free(app.engine.session_arc()).unwrap();
    app.player = Some(new);
    let _ = app.admit(crate::host::Cause::OldPlayerRetired);
    assert_eq!(PlayerPort::new(&mut app).runtime(), before + 1);
}
