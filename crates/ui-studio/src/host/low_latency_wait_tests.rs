//! `options.low_latency` waits for `sync_allowed()` (ADR 0062, the ruling of 2026-12-11; #739):
//! while a start, Locate, Record or record-off is tracked, a Stop is owed or a real-time render
//! runs, the command records the preference and shows it pending, publishes nothing, and so never
//! supersedes the plan a pending request awaits; the frame step's session sync publishes it once
//! `sync_allowed()` holds. A capture for a save in that window does not publish it either. While a
//! record operation is under way (`record_engaged`) the option is refused instead (ADR 0073 rule
//! 3.7): the pending-Record case is a refusal test. On the
//! base the command published at once: the pending start and Record were refused ("the session
//! changed under it") and the Player held the new limit while the request was still tracked.
//! Commands, the device-free Player and its seams only, on stepped blocks.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::lifecycle::TransportPhase;
use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;

const SUPERSEDED: &str = "The audio engine rejected that change because the session changed under it.";
const ON: &str = "Low Latency on: 0 inserts bypassed, 0.0 ms saved";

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
    app.step_host(0.0, 0.0, app.host_now);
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

fn player(app: &StudioApp) -> &transit_playback::Player {
    app.player.as_ref().unwrap()
}

/// Low Latency on while `sync_allowed()` does not hold: the reply and the preference are the new
/// value, the control is pending, and the Player has not been handed the limit.
fn turn_on_while_waiting(app: &mut StudioApp) {
    assert!(!app.sync_allowed(), "the case needs a request outstanding: {:?}", app.lifecycle.phase);
    assert_eq!(app.run("options.low_latency", json!({"value": true})).unwrap(), json!({"value": true, "limit_ms": 0.0}));
    assert!(app.ui.low_latency && app.low_latency.pending, "recorded and pending");
    assert_eq!(player(app).requested_low_latency(), None, "not published while sync_allowed() does not hold");
    assert_ne!(app.low_latency.published, app.low_latency.revision);
}

/// Once `sync_allowed()` holds, the frame step publishes it and the notice follows its adoption.
fn applied_once_allowed(app: &mut StudioApp) {
    until(app, 40, |a| a.sync_allowed());
    until(app, 20, |a| !a.low_latency.pending);
    assert_eq!(player(app).requested_low_latency(), Some(0.0));
    assert_eq!(app.low_latency.published, app.low_latency.revision);
    assert_eq!(app.status, ON);
}

/// StartPending: a Play whose precondition published a new track and whose plan is not yet
/// prepared. The Low Latency change does not supersede that plan: the Play plays, then the option
/// applies. (Base: the Play was refused with the superseded sentence and the phase was Stopped.)
#[test]
fn a_low_latency_change_waits_for_a_pending_start() {
    let mut app = app();
    app.run("track.new", json!({"kind": "audio"})).unwrap();
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "submitted");
    assert_eq!(app.lifecycle.phase, TransportPhase::StartPending);
    turn_on_while_waiting(&mut app);
    until(&mut app, 20, |a| a.lifecycle.phase != TransportPhase::StartPending);
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing, "{}", app.status);
    assert_ne!(app.status, SUPERSEDED);
    applied_once_allowed(&mut app);
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing, "the publication does not stop playback");
}

/// A tracked Locate while playing, submitted after the frame step published an edit and before the
/// audio side prepared it: the option waits until the Locate retires, and the Locate lands.
#[test]
fn a_low_latency_change_waits_for_a_tracked_locate() {
    let mut app = app();
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "submitted");
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
    app.run("track.new", json!({"kind": "audio"})).unwrap();
    // The host step with no audio block: the edit is published and not yet prepared.
    app.step_host(0.0, 0.0, app.host_now);
    assert_eq!(app.run("transport.locate", json!({"at": 96_000})).unwrap()["transport"], "submitted");
    assert!(super::testing::locate_tracked(&app));
    turn_on_while_waiting(&mut app);
    until(&mut app, 20, |a| !super::testing::locate_tracked(a));
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing, "{}", app.status);
    assert_ne!(app.status, SUPERSEDED);
    assert!(app.engine.transport.position >= 96_000, "the Locate landed: {}", app.engine.transport.position);
    applied_once_allowed(&mut app);
}

/// RecordPending: a Record of an armed MIDI track whose precondition published the arm and whose
/// plan is not yet prepared. A Record under way is `record_engaged`, where the option does not
/// wait but is refused (ADR 0073 rule 3.7; ADR 0062's ruling: "the wait applies only outside
/// `record_engaged`"): the command errs with the reason, the reason is on the status line, nothing
/// is recorded, nothing is pending or published, and the Record is not superseded. The same while
/// Recording. After the pass the change is accepted and applies. (Before S0 this test expected the
/// change to wait and apply during the take; that expectation is what rule 3.7 forbids.)
#[test]
fn a_low_latency_change_is_refused_for_a_pending_record() {
    let refused = crate::low_latency::REFUSED_RECORDING;
    let dir = transit_test_support::TestDir::new("low-latency-refused-record");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    assert_eq!(app.run("transport.record", json!({})).unwrap()["transport"], "submitted");
    assert!(super::testing::record_tracked(&app));
    assert!(app.record_engaged() && !app.sync_allowed(), "RecordPending: {:?}", app.lifecycle.phase);
    let held = (app.ui.low_latency, app.ui.low_latency_limit_ms, app.low_latency.revision, app.low_latency.published);
    let unchanged = |app: &StudioApp, why: &str| {
        assert_eq!(
            (app.ui.low_latency, app.ui.low_latency_limit_ms, app.low_latency.revision, app.low_latency.published),
            held,
            "{why}: nothing recorded"
        );
        assert_eq!(player(app).requested_low_latency(), None, "{why}: nothing published");
    };
    // `pending` also follows the Record's own plan publication; the refusal leaves it as it was.
    let pending = app.low_latency.pending;
    assert_eq!(app.run("options.low_latency", json!({"value": true})), Err(refused.to_string()), "refused while the Record is pending");
    assert_eq!(app.low_latency.pending, pending, "the refusal changes nothing pending");
    assert_eq!(app.status, refused, "the reason is on the status line");
    unchanged(&app, "RecordPending");
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    assert_ne!(app.status, SUPERSEDED, "the Record was not superseded");
    assert_eq!(app.run("options.low_latency", json!({"value": true})), Err(refused.to_string()), "refused while recording");
    for _ in 0..5 {
        step(&mut app);
        unchanged(&app, "Recording");
    }
    assert!(matches!(app.lifecycle.phase, TransportPhase::Recording { .. }), "still recording: {:?}", app.lifecycle.phase);
    app.run("transport.stop", json!({})).unwrap();
    until(&mut app, 400, |a| !a.record_engaged() && !a.finalizing() && a.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(app.run("options.low_latency", json!({"value": true})).unwrap(), json!({"value": true, "limit_ms": 0.0}), "accepted after the pass");
    applied_once_allowed(&mut app);
}

/// An owed Stop (the Player refused it without faulting): the option waits until the Stop is
/// submitted again and acknowledged.
#[test]
fn a_low_latency_change_waits_for_an_owed_stop() {
    let mut app = app();
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "submitted");
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
    player(&app).refuse_stops_for_test(true);
    let _ = app.run("transport.stop", json!({}));
    assert!(app.lifecycle.requests.owed_since().is_some(), "the Stop is owed");
    turn_on_while_waiting(&mut app);
    for _ in 0..3 {
        step(&mut app);
        assert_eq!(player(&app).requested_low_latency(), None, "still owed: not published");
    }
    player(&app).refuse_stops_for_test(false);
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    applied_once_allowed(&mut app);
}

/// Rendering: the option waits until the render settles and the phase is Stopped.
#[test]
fn a_low_latency_change_waits_for_a_real_time_render() {
    use super::render_phase_tests::{DONE, fake, rig, start};
    let (mut t, dir) = rig();
    start(&mut t, &dir).unwrap();
    assert!(matches!(t.app.lifecycle.phase, TransportPhase::Rendering { .. }));
    turn_on_while_waiting(&mut t.app);
    t.step();
    assert_eq!(player(&t.app).requested_low_latency(), None, "not published during the render");
    fake(&mut t).captured = true;
    fake(&mut t).result = Some(Ok(DONE));
    for _ in 0..40 {
        if t.app.lifecycle.phase == TransportPhase::Stopped {
            break;
        }
        assert_eq!(player(&t.app).requested_low_latency(), None, "not published during the render");
        t.step();
    }
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped, "{}", t.app.status);
    for _ in 0..20 {
        if !t.app.low_latency.pending {
            break;
        }
        t.step();
    }
    assert!(!t.app.low_latency.pending);
    assert_eq!(player(&t.app).requested_low_latency(), Some(0.0));
}

/// A capture for a save while a start is pending and the option is waiting: the document is the
/// one the Player has, so the capture goes ahead without a publication (the option is a preference,
/// not document state; review r1, B-N1), and the option still waits. (At 0fd76e9b the capture was
/// refused as still updating; on the base it published the option.)
#[test]
fn a_capture_saves_without_publishing_a_waiting_low_latency_change() {
    let mut app = app();
    // No edit before the Play: its plan is the applied one, so only the start itself is pending
    // (a Play that published an edit refuses any capture until the audio side applies it).
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "submitted");
    turn_on_while_waiting(&mut app);
    assert_eq!(app.capture_plugin_states(), Ok(()));
    assert_eq!(player(&app).requested_low_latency(), None, "the capture published nothing");
    until(&mut app, 20, |a| a.lifecycle.phase != TransportPhase::StartPending);
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing, "{}", app.status);
    applied_once_allowed(&mut app);
}

/// An edit made during the pending start still refuses the capture (the save would need it
/// published, which would supersede the start).
#[test]
fn a_capture_after_an_edit_during_a_pending_start_is_refused() {
    let mut app = app();
    app.run("track.new", json!({"kind": "audio"})).unwrap();
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "submitted");
    app.run("track.new", json!({"kind": "audio"})).unwrap();
    assert_eq!(app.capture_plugin_states(), Err(super::plugin_state::STILL_UPDATING.to_string()));
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
}

/// An explicit `session.save` (Ctrl+S) during a pending Play right after a Low Latency toggle
/// saves the file, publishes nothing, and the Play plays.
#[test]
fn an_explicit_save_during_a_pending_play_after_a_low_latency_toggle_saves() {
    let dir = transit_test_support::TestDir::new("low-latency-waits-save");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("saved.transit");
    let mut app = app();
    // No edit before the Play: its plan is the applied one, so only the start itself is pending
    // (a Play that published an edit refuses any capture until the audio side applies it).
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "submitted");
    turn_on_while_waiting(&mut app);
    app.run("session.save", json!({"path": path.to_string_lossy()})).unwrap();
    assert!(path.exists(), "saved");
    assert_eq!(player(&app).requested_low_latency(), None, "the save published nothing");
    until(&mut app, 20, |a| a.lifecycle.phase != TransportPhase::StartPending);
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing, "{}", app.status);
    applied_once_allowed(&mut app);
}

/// The route around the wait through Monitor Armed Tracks (review r1, B-N2): Low Latency toggled
/// during a pending Play waits; toggling Monitor Armed Tracks before the Play retires must not
/// publish it (its sync saw the unpublished revision and superseded the Play). (Head before this
/// fix: `requested_low_latency()` is Some(0.0) after the monitor command and the Play is refused.)
#[test]
fn a_monitor_armed_toggle_does_not_publish_a_waiting_low_latency_change() {
    let mut app = app();
    app.run("track.new", json!({"kind": "audio"})).unwrap();
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "submitted");
    turn_on_while_waiting(&mut app);
    assert_eq!(app.run("options.monitor_armed", json!({"value": false})).unwrap(), json!({"value": false}));
    assert_eq!(player(&app).requested_low_latency(), None, "the monitor command published the waiting option");
    assert!(!player(&app).requested_monitor_armed(), "the monitor setting itself reaches the Player at once");
    until(&mut app, 20, |a| a.lifecycle.phase != TransportPhase::StartPending);
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing, "{}", app.status);
    applied_once_allowed(&mut app);
}

/// Monitor Armed Tracks alone during a pending Play with an edit made after the Play's
/// publication: the monitor setting applies at once, the edit is not published under the Play
/// (that superseded its plan), and the frame step publishes it once the Play retires.
#[test]
fn a_monitor_armed_toggle_does_not_publish_a_pending_edit_under_a_start() {
    let mut app = app();
    app.run("track.new", json!({"kind": "audio"})).unwrap();
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "submitted");
    app.run("track.new", json!({"kind": "audio"})).unwrap();
    assert!(!player(&app).has_requested_session(&app.engine.session_arc()), "the edit waits");
    assert!(!app.sync_allowed());
    app.run("options.monitor_armed", json!({"value": false})).unwrap();
    assert!(!player(&app).requested_monitor_armed());
    assert!(!player(&app).has_requested_session(&app.engine.session_arc()), "the monitor command published the edit");
    until(&mut app, 20, |a| a.lifecycle.phase != TransportPhase::StartPending);
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing, "{}", app.status);
    assert_ne!(app.status, SUPERSEDED);
    until(&mut app, 20, |a| a.player.as_ref().unwrap().has_requested_session(&a.engine.session_arc()));
}

/// The ruling's one exception (review r1, B-N3): a second start admitted while the first is pending
/// runs its own preconditions, whose session publication carries the waiting option. The first
/// start's group is closed by the second, so the supersession only refuses a closed group's start:
/// the transport plays from the second start's position, and the option applies.
#[test]
fn a_second_start_during_start_pending_publishes_the_waiting_option_with_its_own_session() {
    let mut app = app();
    app.run("track.new", json!({"kind": "audio"})).unwrap();
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "submitted");
    turn_on_while_waiting(&mut app);
    assert_eq!(app.run("transport.play", json!({"from": 96_000})).unwrap()["transport"], "submitted");
    assert_eq!(player(&app).requested_low_latency(), Some(0.0), "published with the second start's session");
    until(&mut app, 20, |a| a.lifecycle.phase != TransportPhase::StartPending);
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing, "{}", app.status);
    assert!(app.engine.transport.position >= 96_000, "the second start's position: {}", app.engine.transport.position);
    until(&mut app, 20, |a| !a.low_latency.pending);
    assert_eq!(app.status, ON);
}
