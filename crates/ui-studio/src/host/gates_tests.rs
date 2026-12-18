//! The S2d integration gates of ADR 0062 (section 13's gates paragraph and the activation
//! checklist) through the attached host on the device-free Player: interleavings of receipts,
//! stages, Stops, faults, resets and held or deferred work, driven by commands and the delivery
//! seams. Section 3's invariants are checked after every complete admission and step, the speed
//! invariant included (slice S2g).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::host::lifecycle::{AfterStop, ParkEnd, TransportPhase};
use crate::{Services, StudioApp};
use serde_json::{Value, json};
use std::time::Duration;
use transit_engine::Engine;

#[path = "gates_audit_tests.rs"]
mod audit_tests;
#[path = "gates_heard_punch_tests.rs"]
mod heard_punch_tests;
#[path = "gates_journal_tests.rs"]
mod journal_tests;
#[path = "gates_low_latency_tests.rs"]
mod low_latency_tests;
#[path = "gates_pass_number_tests.rs"]
mod pass_number_tests;
#[path = "gates_press_interrupted_tests.rs"]
mod press_interrupted_tests;
#[path = "gates_press_midi_tests.rs"]
mod press_midi_tests;
#[path = "gates_punch_out_tests.rs"]
mod punch_out_tests;
#[path = "gates_punch_state_tests.rs"]
mod punch_state_tests;
#[path = "gates_recording_tests.rs"]
mod recording_tests;
#[path = "gates_replace_tests.rs"]
mod replace_tests;

/// Section 3, unless faulted: Stopped holds no owed Stop, held start or deferred command, no
/// executable outstanding request and no observed playback; Playing holds no outstanding
/// current-group start (D-5). An executable start is one of the current group (every Stop closes
/// the group, so a start a later Stop neutralized is a closed-group member and may still await its
/// receipt), or the render's Play; an executable Record is one submitted after the newest Stop the
/// runtime was sent (an earlier one was cancelled by that Stop and may still await its receipt).
/// The speed invariant (B7, slice S2g): half speed only in StartPending or Playing; in every other
/// phase the lifecycle's speed is normal and so is the Player's.
fn invariants(app: &StudioApp, at: &str) {
    let l = &app.lifecycle;
    let playing = app.player.as_ref().is_some_and(transit_playback::Player::is_playing);
    if !matches!(l.phase, TransportPhase::StartPending | TransportPhase::Playing) {
        assert_eq!(l.speed, crate::host::lifecycle::Speed::Normal, "{at}: half speed in {:?}", l.phase);
        if let Some(p) = &app.player {
            assert_eq!(p.speed(), 1.0, "{at}: the Player at half speed in {:?}", l.phase);
        }
    }
    if l.phase == TransportPhase::Stopped && !l.faulted {
        assert!(l.requests.owed_since().is_none(), "{at}: Stopped with a Stop owed");
        assert!(l.held.get().is_none() && l.deferred.is_empty(), "{at}: Stopped with held or deferred work");
        assert_eq!(l.requests.group().members, 0, "{at}: Stopped with an executable start tracked");
        assert!(!l.requests.tracked().render_play, "{at}: Stopped with the render's Play tracked");
        assert!(!l.requests.executable_record(), "{at}: Stopped with an executable Record tracked");
        assert!(!playing, "{at}: Stopped with playback observed");
    }
    if l.phase == TransportPhase::Playing {
        assert_eq!(l.requests.group().members, 0, "{at}: Playing with an outstanding start (D-5)");
    }
}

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

fn armed() -> (StudioApp, transit_test_support::TestDir) {
    let dir = transit_test_support::TestDir::new("s2d-gates");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    (app, dir)
}

/// One audio block, then the host step at monotonic time `at`; the invariants after it.
fn step_at(app: &mut StudioApp, at: Duration) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, at);
    invariants(app, "after a step");
}

fn step(app: &mut StudioApp) {
    let at = app.host_now;
    step_at(app, at);
}

fn steps(app: &mut StudioApp, n: usize) {
    for _ in 0..n {
        step(app);
    }
}

/// A host step with no audio block before it.
fn host_only(app: &mut StudioApp) {
    let at = app.host_now;
    app.step_host(0.0, 0.0, at);
    invariants(app, "after a host step");
}

/// A command, the invariants after its admission.
fn cmd(app: &mut StudioApp, id: &str, params: Value) -> Result<Value, String> {
    let r = app.run(id, params);
    invariants(app, id);
    r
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
    assert!(done(app), "not reached in {limit} steps: {:?} {}", app.lifecycle.phase, app.status);
}

fn playing() -> StudioApp {
    let mut app = app();
    cmd(&mut app, "transport.play", json!({})).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
    steps(&mut app, 5);
    app
}

fn recording() -> (StudioApp, transit_test_support::TestDir) {
    let (mut app, dir) = armed();
    cmd(&mut app, "transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    steps(&mut app, 5);
    (app, dir)
}

fn player(app: &StudioApp) -> &transit_playback::Player {
    app.player.as_ref().unwrap()
}

fn park() -> TransportPhase {
    TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } }
}

// ---- request and stage interleavings ----

/// Play A, then Record before A's receipt: Record is admitted with A in the group; the stage moves
/// the phase before any receipt (Started does not retire Record); the late receipts retire A and
/// the Record with no phase change and never regress it.
#[test]
fn play_a_then_record_stage_before_receipts_and_late_receipts_never_regress() {
    let (mut app, _dir) = armed();
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.play", json!({})).unwrap();
    assert_eq!(app.lifecycle.phase, TransportPhase::StartPending);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    assert!(matches!(app.lifecycle.phase, TransportPhase::RecordPending { .. }), "{:?}", app.lifecycle.phase);
    assert_eq!(app.lifecycle.requests.tracked().starts, 1, "A stays tracked beside the Record");
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    let t = app.lifecycle.requests.tracked();
    assert!(t.record && t.starts == 1, "Started moved the phase; the Record and A are still tracked: {t:?}");
    player(&app).hold_notices(false);
    step(&mut app);
    let t = app.lifecycle.requests.tracked();
    assert!(!t.record && t.starts == 0, "the late receipts retired both: {t:?}");
    assert!(matches!(app.lifecycle.phase, TransportPhase::Recording { .. }), "never regressed: {:?}", app.lifecycle.phase);
}

/// A failed start while the current group still has an outstanding member goes to StartPending
/// (D-4); the member's receipt then makes it Playing.
#[test]
fn a_failed_start_with_an_outstanding_start_goes_to_start_pending() {
    let (mut app, _dir) = armed();
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.play", json!({})).unwrap();
    cmd(&mut app, "transport.record", json!({})).unwrap();
    assert!(player(&app).fail_record_start_for_test(transit_playback::StartFailure::Clock));
    host_only(&mut app);
    assert_eq!(app.lifecycle.phase, TransportPhase::StartPending, "{}", app.status);
    player(&app).hold_notices(false);
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
}

/// A failed punch with no outstanding start goes to Playing when playback is observed; a failed
/// start from stopped goes to Stopped.
#[test]
fn a_failed_start_goes_where_the_transport_is() {
    let (mut app, _dir) = armed();
    cmd(&mut app, "transport.play", json!({})).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    assert!(matches!(app.lifecycle.phase, TransportPhase::RecordPending { from: None, .. }), "a punch: {:?}", app.lifecycle.phase);
    assert!(player(&app).fail_record_start_for_test(transit_playback::StartFailure::Clock));
    host_only(&mut app);
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing);
    player(&app).hold_notices(false);
    steps(&mut app, 3);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Stopped);
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    assert!(player(&app).fail_record_start_for_test(transit_playback::StartFailure::Clock));
    host_only(&mut app);
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    assert!(app.take_plan.is_none() && !app.record_engaged());
    player(&app).hold_notices(false);
    steps(&mut app, 3);
}

/// A closed group lends the next nothing: a stopped Play's late applied receipt does not make a
/// newer, unapplied start's group Playing.
#[test]
fn a_stopped_group_does_not_lend_its_applied_bit() {
    let mut app = app();
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.play", json!({})).unwrap();
    step(&mut app);
    assert!(player(&app).is_playing(), "A applied; its receipt held");
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(app.lifecycle.requests.tracked().starts, 1, "A is still tracked, neutralized by the Stop");
    cmd(&mut app, "transport.play", json!({})).unwrap();
    assert_eq!(app.lifecycle.phase, TransportPhase::StartPending);
    // A's applied receipt arrives before B is applied.
    player(&app).hold_notices(false);
    host_only(&mut app);
    assert_eq!(app.lifecycle.phase, TransportPhase::StartPending, "B has not applied");
    assert_eq!(app.lifecycle.requests.tracked().starts, 1, "only B is left");
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
}

// ---- Stops and faults ----

/// A Stop the Player refuses without faulting is owed from the first refusal; a repeated Stop keeps
/// the earliest stamp; the retry on a later tick submits it and the stop completes.
#[test]
fn an_owed_stop_coalesces_keeps_the_earliest_deadline_and_is_retried() {
    let mut app = playing();
    let t0 = Duration::from_secs(10);
    step_at(&mut app, t0);
    player(&app).refuse_stops_for_test(true);
    let _ = cmd(&mut app, "transport.stop", json!({}));
    assert_eq!(app.lifecycle.phase, park(), "the phase that requires the Stop is kept");
    assert_eq!(app.lifecycle.requests.owed_since(), Some(t0));
    let caps = app.engine.capabilities();
    assert!(!caps.exclusive_ok && caps.work_outstanding);
    step_at(&mut app, t0 + Duration::from_millis(500));
    let _ = cmd(&mut app, "transport.pause", json!({}));
    assert_eq!(app.lifecycle.requests.owed_since(), Some(t0), "the earliest stamp is kept");
    step_at(&mut app, t0 + Duration::from_millis(1_000));
    assert!(app.lifecycle.requests.owed_since().is_some() && !app.lifecycle.faulted);
    player(&app).refuse_stops_for_test(false);
    step_at(&mut app, t0 + Duration::from_millis(1_500));
    assert!(app.lifecycle.requests.owed_since().is_none(), "the retry submitted it");
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert!(!player(&app).is_playing() && !app.lifecycle.faulted);
}

/// Still unsent two seconds after it was first owed: the runtime is faulted (`fault_runtime`) and
/// R13 retires everything; nothing is owed or tracked afterwards and starts refuse.
#[test]
fn an_owed_stop_faults_after_two_seconds() {
    let mut app = playing();
    let t0 = Duration::from_secs(10);
    step_at(&mut app, t0);
    player(&app).refuse_stops_for_test(true);
    let _ = cmd(&mut app, "transport.stop", json!({}));
    step_at(&mut app, t0 + Duration::from_millis(1_999));
    assert!(!app.lifecycle.faulted && app.lifecycle.requests.owed_since() == Some(t0), "not before the deadline");
    step_at(&mut app, t0 + Duration::from_secs(2));
    assert!(app.lifecycle.faulted, "{:?}", app.lifecycle.phase);
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    assert!(app.lifecycle.requests.idle(), "no fact and no owed Stop survives the fault");
    player(&app).refuse_stops_for_test(false);
    assert_eq!(player(&app).locate(0), Err(transit_playback::PlayerError::Faulted), "the runtime was faulted");
    assert!(cmd(&mut app, "transport.play", json!({})).is_err(), "every start refuses while faulted");
    assert!(!app.engine.capabilities().exclusive_ok);
}

/// A Stop refused with `Faulted` is not owed (E-4) and makes no fact: R13 from it.
#[test]
fn a_faulted_stop_is_not_owed_and_makes_no_fact() {
    let mut app = playing();
    player(&app).fault_runtime();
    assert!(cmd(&mut app, "transport.stop", json!({})).is_err());
    assert!(app.lifecycle.faulted);
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    assert!(app.lifecycle.requests.idle());
    steps(&mut app, 3);
    assert!(app.lifecycle.requests.idle());
}

/// A pass ended while the runtime is faulted is still finalized (its cleanup calls' errors
/// ignored), and nothing is tracked afterwards.
#[test]
fn retirement_completes_despite_faulted_cleanup_calls() {
    let (mut app, _dir) = recording();
    player(&app).fault_runtime();
    let _ = cmd(&mut app, "transport.stop", json!({}));
    assert!(app.lifecycle.faulted);
    assert!(app.take_plan.is_none() && !app.take_resources(), "the pass is finalized");
    assert!(app.lifecycle.requests.idle() && !app.record_engaged());
}

// ---- capabilities ----

/// A tracked record-off keeps `finalizing` and blocks `exclusive_ok` after the Stop completed; the
/// finalization never submits a second record-off.
#[test]
fn a_tracked_record_off_blocks_exclusivity_and_is_never_resubmitted() {
    let (mut app, _dir) = recording();
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert!(app.lifecycle.requests.tracked().record_off);
    let caps = app.engine.capabilities();
    assert!(caps.finalizing && !caps.exclusive_ok && !caps.record_engaged, "{caps:?}");
    // More admissions and steps while it is tracked.
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Stopped);
    cmd(&mut app, "transport.locate", json!({"at": 48_000})).unwrap();
    steps(&mut app, 3);
    // Count the record-offs the Player received, from its held receipts.
    player(&app).hold_notices(false);
    let mut buffer = [None; 64];
    let n = player(&app).poll_notices(&mut buffer).unwrap();
    let offs = buffer[..n]
        .iter()
        .flatten()
        .filter(|notice| {
            matches!(notice, transit_playback::PlayerNotice::Action(r) if matches!(r.payload, transit_playback::PlayerCommand::Recording(false)))
        })
        .count();
    assert_eq!(offs, 1, "one record-off, never resubmitted");
}

// ---- reset, replacement, shutdown ----

/// A reset discards the held start before any receipt can release it.
#[test]
fn reset_discards_held_work_before_receipts_release_it() {
    let mut app = playing();
    player(&app).hold_frontiers(true).unwrap();
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    assert_eq!(cmd(&mut app, "transport.play", json!({})).unwrap()["transport"], "held");
    cmd(&mut app, "session.new", json!({})).unwrap();
    assert_eq!(app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Reset });
    assert!(app.lifecycle.held.get().is_none(), "discarded at admission");
    player(&app).hold_frontiers(false).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Stopped);
    steps(&mut app, 10);
    assert!(!player(&app).is_playing(), "the held Play never ran on the new document");
}

/// A replacement refused during a pass keeps the phase and every fact.
#[test]
fn a_replacement_refusal_keeps_every_fact() {
    let (mut app, _dir) = recording();
    let phase = app.lifecycle.phase;
    app.reopen_with = Some(Box::new(|session, _| transit_playback::Player::prepare_device_free(session).unwrap()));
    assert!(app.reconnect_with_player(false).is_err());
    assert_eq!(app.lifecycle.phase, phase);
    assert!(app.take_plan.is_some() && app.record_engaged());
}

/// The old Player's actual retirement discharges every request and owed Stop and installs Stopped
/// with a new runtime.
#[test]
fn actual_retirement_discharges_everything() {
    let mut app = playing();
    player(&app).refuse_stops_for_test(true);
    let _ = cmd(&mut app, "transport.stop", json!({}));
    assert!(app.lifecycle.requests.owed_since().is_some());
    let runtime = app.lifecycle.requests.runtime();
    app.reopen_with = Some(Box::new(|session, _| transit_playback::Player::prepare_device_free(session).unwrap()));
    app.reconnect_with_player(false).unwrap();
    invariants(&app, "after the replacement");
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    assert!(app.lifecycle.requests.idle() && !app.lifecycle.faulted);
    assert_ne!(app.lifecycle.requests.runtime(), runtime, "a new runtime");
    steps(&mut app, 3);
    cmd(&mut app, "transport.play", json!({})).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
}

/// Shutdown discharges every request and owed Stop without further steps.
#[test]
fn shutdown_discharges_every_request() {
    let mut app = playing();
    player(&app).hold_notices(true);
    player(&app).hold_frontiers(true).unwrap();
    cmd(&mut app, "transport.locate", json!({"at": 96_000})).unwrap();
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    assert!(!app.lifecycle.requests.idle());
    let _ = app.admit(crate::host::Cause::Shutdown);
    assert!(app.player.is_none());
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    assert!(app.lifecycle.requests.idle());
}

// ---- Park and Resume ----

/// One held start: a newer one replaces it; Pause drops it; nothing starts at completion.
#[test]
fn a_newer_start_replaces_the_held_one_and_pause_drops_it() {
    let mut app = playing();
    player(&app).hold_frontiers(true).unwrap();
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    assert_eq!(cmd(&mut app, "transport.play", json!({})).unwrap()["transport"], "held");
    assert_eq!(cmd(&mut app, "transport.toggle", json!({})).unwrap()["transport"], "held");
    assert!(matches!(app.lifecycle.held.get(), Some(h) if h.start == crate::host::lifecycle::StartCommand::TogglePlay));
    cmd(&mut app, "transport.pause", json!({})).unwrap();
    assert!(app.lifecycle.held.get().is_none());
    player(&app).hold_frontiers(false).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Stopped);
    steps(&mut app, 5);
    assert!(!player(&app).is_playing());
}

/// The last command wins at Park completion: Locate after a second Stop parks at the target; a
/// second Stop after a Locate returns to zero.
#[test]
fn the_last_command_wins_at_park_completion() {
    for (second_stop_first, cursor) in [(true, 96_000), (false, 0)] {
        let mut app = app();
        cmd(&mut app, "transport.locate", json!({"at": 48_000})).unwrap();
        cmd(&mut app, "transport.play", json!({})).unwrap();
        until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
        player(&app).hold_frontiers(true).unwrap();
        cmd(&mut app, "transport.stop", json!({})).unwrap();
        if second_stop_first {
            cmd(&mut app, "transport.stop", json!({})).unwrap();
            cmd(&mut app, "transport.locate", json!({"at": 96_000})).unwrap();
        } else {
            cmd(&mut app, "transport.locate", json!({"at": 96_000})).unwrap();
            cmd(&mut app, "transport.stop", json!({})).unwrap();
        }
        player(&app).hold_frontiers(false).unwrap();
        until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Stopped);
        steps(&mut app, 3);
        assert_eq!(app.cursor(), cursor, "second Stop first: {second_stop_first}");
    }
}

/// The Resume check waits for the record-off as well as the Stop: with the Stop acknowledged and the
/// record-off not, nothing is restarted; once it is, the pass resumes at the target.
#[test]
fn the_resume_waits_for_the_record_off_after_the_stop_retired() {
    let (mut app, _dir) = recording();
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.locate", json!({"at": 96_000})).unwrap();
    steps(&mut app, 5);
    let t = app.lifecycle.requests.tracked();
    assert!(t.stops == 0 && t.record_off, "the Stop retired by its frontier, the record-off not: {t:?}");
    assert_eq!(app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Resume(96_000) });
    assert!(!t.record, "no Record restarted");
    player(&app).hold_notices(false);
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    assert!(player(&app).position() >= 96_000);
}

/// At most 32 deferred commands; the 33rd is refused with the record's text; a Record during the
/// Resume discards them and is neither held nor started.
#[test]
fn the_thirty_third_deferred_command_is_refused_and_record_discards_them() {
    let (mut app, _dir) = recording();
    player(&app).hold_frontiers(true).unwrap();
    cmd(&mut app, "transport.locate", json!({"at": 96_000})).unwrap();
    for _ in 0..32 {
        assert_eq!(cmd(&mut app, "transport.play", json!({})).unwrap()["transport"], "deferred");
    }
    assert_eq!(cmd(&mut app, "transport.play", json!({})), Err(crate::host::drive::DEFERRED_FULL.to_string()));
    assert_eq!(app.lifecycle.deferred.len(), 32);
    let _ = cmd(&mut app, "transport.record", json!({}));
    assert!(app.lifecycle.deferred.is_empty() && app.lifecycle.held.get().is_none());
    assert!(matches!(app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Park { .. } }), "{:?}", app.lifecycle.phase);
    assert!(!app.lifecycle.requests.tracked().record);
    player(&app).hold_frontiers(false).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Stopped);
    steps(&mut app, 5);
    assert!(!player(&app).is_playing() && !app.engine.transport.recording);
}

/// Resume with deferred commands and an intervening edit: the edit stays, the deferred command is
/// released once after the resumed pass is admitted.
#[test]
fn resume_releases_its_deferred_commands_once_and_keeps_an_intervening_edit() {
    let (mut app, _dir) = recording();
    player(&app).hold_frontiers(true).unwrap();
    cmd(&mut app, "transport.locate", json!({"at": 96_000})).unwrap();
    assert_eq!(cmd(&mut app, "options.click", json!({"value": true})).map(|_| ()), Ok(()));
    assert_eq!(cmd(&mut app, "transport.half_speed", json!({})).map_err(|e| e.contains("speed")), Err(true), "HalfSpeed refused");
    assert_eq!(cmd(&mut app, "transport.locate", json!({"at": 144_000})).unwrap()["transport"], "no_effect", "retargets");
    assert_eq!(cmd(&mut app, "transport.play", json!({})).unwrap()["transport"], "deferred");
    player(&app).hold_frontiers(false).unwrap();
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    steps(&mut app, 3);
    assert!(app.lifecycle.deferred.is_empty(), "released");
    assert!(app.engine.session().edit.click, "the edit made meanwhile stays");
    assert!(matches!(app.lifecycle.phase, TransportPhase::Recording { .. }), "the released Play changed nothing");
    assert!(player(&app).position() >= 144_000);
}

// ---- recording integration ----

/// Host steps that miss a whole count-in: the audio thread counts in and latches with no host step
/// between; the next step finds the stage Started and the phase is Recording at the latch.
#[test]
fn host_steps_that_miss_a_whole_count_in_still_record() {
    let (mut app, _dir) = armed();
    app.ui.count_in = true;
    app.ui.count_in_bars = 1;
    steps(&mut app, 5);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    // The audio blocks with only the Player's own servicing between them (no host step).
    // timing: a stall bound on device-free blocks; success requires the latch.
    for _ in 0..400 {
        player(&app).step_device_free();
        let _ = player(&app).service();
        if player(&app).midi_recording_latch().is_some() {
            break;
        }
    }
    assert!(player(&app).midi_recording_latch().is_some(), "latched without a host step");
    host_only(&mut app);
    assert!(matches!(app.lifecycle.phase, TransportPhase::Recording { count_in: Some(_), .. }), "{:?}", app.lifecycle.phase);
    assert!(app.engine.transport.recording);
    steps(&mut app, 5);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
}

/// Stopped's invariants hold through a scripted mix of commands and steps (checked after every
/// admission and step by the helpers).
#[test]
fn stopped_implies_nothing_tracked_through_a_session() {
    let (mut app, _dir) = armed();
    let script: &[(&str, Value)] = &[
        ("transport.play", json!({})),
        ("transport.locate", json!({"at": 48_000})),
        ("transport.toggle", json!({})),
        ("transport.toggle", json!({})),
        ("transport.record", json!({})),
        ("transport.locate", json!({"at": 96_000})),
        ("transport.play", json!({})),
        ("transport.stop", json!({})),
        ("transport.stop", json!({})),
        ("transport.half_speed", json!({})),
        ("transport.pause", json!({})),
        ("session.new", json!({})),
        ("transport.play", json!({})),
        ("transport.stop", json!({})),
    ];
    for (id, params) in script {
        let _ = cmd(&mut app, id, params.clone());
        for _ in 0..30 {
            step(&mut app);
        }
    }
    until(&mut app, 50, |a| a.lifecycle.phase == TransportPhase::Stopped);
    steps(&mut app, 5);
    assert!(app.lifecycle.requests.idle(), "{:?}", app.lifecycle.requests.tracked());
    assert!(app.engine.capabilities().exclusive_ok);
}

// ---- refusal accounting and real refusal coverage ----

fn busy() -> String {
    transit_playback::PlayerError::Busy.to_string()
}

fn refuse(app: &StudioApp, call: transit_playback::player::TestRefusal, on: bool) {
    player(app).refuse_for_test(call, on);
}

/// A record-off the Player refuses without faulting: the Stop out of the pass stays submitted, the
/// take is still finalized, and the command answers the record-off's own refusal text.
#[test]
fn a_refused_record_off_answers_the_stop_with_its_text_and_keeps_the_stop() {
    use transit_playback::player::TestRefusal;
    let (mut app, _dir) = recording();
    refuse(&app, TestRefusal::RecordOff, true);
    assert_eq!(cmd(&mut app, "transport.stop", json!({})), Err(busy()));
    assert_eq!(app.lifecycle.phase, park());
    let t = app.lifecycle.requests.tracked();
    assert!(t.stops == 1 && !t.record_off, "the Stop tracked, no record-off: {t:?}");
    assert!(app.take_plan.is_none() && !app.take_resources(), "finalized all the same");
    refuse(&app, TestRefusal::RecordOff, false);
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert!(!app.lifecycle.faulted);
}

/// A refused release (All Notes Off) answers the command with its own text and tracks nothing.
#[test]
fn a_refused_release_answers_with_its_text() {
    use transit_playback::player::TestRefusal;
    let mut app = playing();
    refuse(&app, TestRefusal::Release, true);
    assert_eq!(cmd(&mut app, "event.all_notes_off", json!({})), Err(busy()));
    assert!(!app.lifecycle.requests.tracked().release);
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing, "the phase is unchanged");
    refuse(&app, TestRefusal::Release, false);
    assert_eq!(cmd(&mut app, "event.all_notes_off", json!({})).unwrap()["transport"], "submitted");
}

/// A refused SetLoop (L1 in Playing, a host-step admission) is said on the status line, tracks
/// nothing and answers no command; the Cycle command itself succeeds.
#[test]
fn a_refused_set_loop_is_said_and_answers_no_command() {
    use transit_playback::player::TestRefusal;
    let mut app = playing();
    refuse(&app, TestRefusal::SetLoop, true);
    assert!(cmd(&mut app, "options.loop_playback", json!({"value": true})).is_ok());
    app.step_host_receipts();
    app.handle_transport(0.0);
    assert!(app.status.contains(&busy()), "{}", app.status);
    assert!(!app.lifecycle.requests.tracked().set_loop);
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing);
}

/// A start whose session publication is refused by `set_low_latency` or `set_monitor_armed`
/// (`Busy`) answers that first diagnostic, not the still-updating sentence; a faulted publication
/// is the fault (R13).
#[test]
fn publication_refusals_answer_their_first_diagnostic_and_a_faulted_one_faults() {
    use transit_playback::player::TestRefusal;
    for (call, text) in [(TestRefusal::LowLatency, "Low Latency: Busy"), (TestRefusal::MonitorArmed, "Monitor Armed Tracks: Busy")] {
        let mut app = app();
        cmd(&mut app, "track.new", json!({"kind": "midi"})).unwrap();
        refuse(&app, call, true);
        assert_eq!(cmd(&mut app, "transport.play", json!({})), Err(text.to_string()));
        assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
        assert!(app.lifecycle.requests.idle() && !app.lifecycle.faulted);
        refuse(&app, call, false);
        cmd(&mut app, "transport.play", json!({})).unwrap();
        until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
    }
    let mut app = app();
    cmd(&mut app, "track.new", json!({"kind": "midi"})).unwrap();
    player(&app).fault_runtime();
    assert!(cmd(&mut app, "transport.play", json!({})).is_err());
    assert!(app.lifecycle.faulted, "Faulted through the preconditions is R13");
    assert!(app.lifecycle.requests.idle());
}

/// Reset during a pass whose record-off is refused (Busy), with the old Record's receipt still
/// held, then a Locate: the Locate has no effect in StopPending Reset, the old Record's late
/// receipt changes nothing, nothing resumes, and the new session is published once the reset's
/// Stop is acknowledged.
#[test]
fn reset_with_a_busy_record_off_an_old_record_and_a_locate() {
    use transit_playback::player::TestRefusal;
    let (mut app, _dir) = armed();
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    assert!(app.lifecycle.requests.tracked().record, "the old Record's receipt is held");
    refuse(&app, TestRefusal::RecordOff, true);
    let _ = cmd(&mut app, "session.new", json!({}));
    assert_eq!(app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Reset });
    assert!(!app.lifecycle.requests.tracked().record_off, "the refused record-off is no fact");
    assert_eq!(cmd(&mut app, "transport.locate", json!({"at": 96_000})).unwrap()["transport"], "no_effect");
    assert_eq!(app.lifecycle.requests.tracked().locates, 0);
    refuse(&app, TestRefusal::RecordOff, false);
    player(&app).hold_notices(false);
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped && !a.restore_pending);
    steps(&mut app, 10);
    assert!(app.lifecycle.requests.idle(), "{:?}", app.lifecycle.requests.tracked());
    assert!(!player(&app).is_playing() && !app.engine.transport.recording && !app.record_engaged());
}

/// The closed-group `applied` isolation (one receipt delivered at a time): a group whose first
/// start applied and whose second is still outstanding is closed by a Stop, and its `applied` bit
/// does not carry into what follows.
#[test]
fn a_closed_group_lends_the_next_neither_members_nor_its_applied_bit() {
    let mut app = app();
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.play", json!({})).unwrap();
    cmd(&mut app, "transport.play_selection", json!({})).unwrap();
    step(&mut app);
    // Only the first start's receipt: the group's `applied` bit is set, a member is outstanding.
    player(&app).release_notices_for_test(1);
    host_only(&mut app);
    assert_eq!(app.lifecycle.requests.group().members, 1);
    assert!(app.lifecycle.requests.group().applied);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    assert!(!app.lifecycle.requests.group().applied, "a Stop closes the group and drops its bit");
    player(&app).hold_notices(false);
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Stopped);
}
