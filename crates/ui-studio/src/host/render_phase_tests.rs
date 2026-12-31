//! The real-time render as a phase (ADR 0062 section 11, slice S2e), on the device-free Player with
//! the render faked (`FakeRender`: the render's Play and Stops are real submissions on that Player,
//! so the lifecycle tracks real sequences), on the stepped clock: render ownership, a fault, a
//! cancel against a collected result, an owed render Stop, and a session replacement during the
//! render (D8). The lifecycle's own state is read: on the base (S2d) the render ran beside the
//! phase (the phase adopted its playback as Playing, nothing tracked its Play or Stops, a session
//! replacement sent a Stop under it), so these fail there.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::lifecycle::{CancelReason, RenderJob, TransportPhase};
use super::testing::{DeviceFree, device_free_app};
use crate::finish::{FakeRender, REALTIME_REFUSED_TRANSPORT};
use serde_json::json;
use transit_playback::realtime_render::Rendered;

pub(super) const DONE: Rendered = Rendered { frames: 192_000, latency: 960, peak: 0.5 };

/// A Model D track (MIDI to "MODEL D", return In 1, 20 ms set by hand) with a two-bar clip, the
/// render faked on the device-free Player.
pub(super) fn rig() -> (DeviceFree, transit_test_support::TestDir) {
    let mut t = device_free_app();
    let app = &mut t.app;
    app.engine.set_io_map(transit_model::IoMap::for_device("ASIO", "Focusrite USB ASIO", 2, 2));
    let r = app.run("track.new", json!({"kind": "instrument", "name": "Model D"})).unwrap();
    let track = r["tracks"][0].as_u64().unwrap();
    app.run("instrument.external", json!({"track": track, "port": {"backend": "winmm", "name": "MODEL D"}, "return": "In 1", "manual_ms": 20.0}))
        .unwrap();
    app.run("midi.new_clip", json!({"tracks": [track], "start": 0, "end": 192_000})).unwrap();
    app.finish.realtime.fake = Some(FakeRender::default());
    let dir = transit_test_support::TestDir::new("render-phase");
    std::fs::create_dir_all(&dir).unwrap();
    for _ in 0..3 {
        t.step();
    }
    (t, dir)
}

pub(super) fn start(t: &mut DeviceFree, dir: &transit_test_support::TestDir) -> Result<serde_json::Value, String> {
    let path = dir.join("mix.wav").to_string_lossy().into_owned();
    t.app.run("file.bounce_mix", json!({"path": path, "mode": "realtime"}))
}

pub(super) fn fake(t: &mut DeviceFree) -> &mut FakeRender {
    t.app.finish.realtime.fake.as_mut().unwrap()
}

pub(super) fn steps(t: &mut DeviceFree, n: usize) {
    for _ in 0..n {
        t.step();
    }
}

pub(super) fn retired(t: &DeviceFree) -> Option<(Option<CancelReason>, bool)> {
    match t.app.lifecycle.phase {
        TransportPhase::Rendering { job: RenderJob::Retired { reason, then_reset, .. } } => Some((reason, then_reset)),
        _ => None,
    }
}

/// Ownership: the render start enters Rendering with its Play tracked; while it runs the transport
/// is the render's (starts and clicks refused with the render's text, a second render refused,
/// nothing exclusive, no session sync); its capture-complete Stop is tracked; the collected result
/// retires the job, and the phase becomes Stopped only once the Play and the Stop are retired,
/// with the result's message.
#[test]
fn a_render_owns_the_transport_until_its_play_and_stops_retire() {
    let (mut t, dir) = rig();
    let reply = start(&mut t, &dir).unwrap();
    assert_eq!(reply["running"], json!(true));
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Rendering { job: RenderJob::Live });
    assert!(t.app.lifecycle.requests.tracked().render_play, "the render Play is tracked");
    assert!(t.app.exclusive_blocked() && !t.app.sync_allowed());
    assert_eq!(t.app.run("transport.play", json!({})).unwrap_err(), REALTIME_REFUSED_TRANSPORT);
    assert!(t.app.run("transport.locate", json!({"at": 48_000})).is_err());
    assert_eq!(start(&mut t, &dir).unwrap_err(), "A real-time render is already running.");
    assert_eq!(fake(&mut t).started.len(), 1);
    steps(&mut t, 3);
    assert!(!t.app.lifecycle.requests.tracked().render_play, "the render Play retired by its receipt");
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Rendering { job: RenderJob::Live }, "never adopted as Playing");
    // The capture is complete: the poll submits the render's Stop, tracked from submission.
    fake(&mut t).captured = true;
    t.app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
    t.step();
    assert_eq!(t.app.lifecycle.requests.tracked().render_stops, 1, "the capture-complete Stop is tracked");
    // The writer's result is collected while the Stop is still unacknowledged: the job retires, the
    // phase waits for the Stop.
    fake(&mut t).result = Some(Ok(DONE));
    steps(&mut t, 2);
    assert_eq!(retired(&t), Some((None, false)));
    assert!(t.app.finish.realtime.running.is_none() && t.app.exclusive_blocked());
    assert_eq!(t.app.run("transport.play", json!({})).unwrap_err(), REALTIME_REFUSED_TRANSPORT, "still the render's");
    t.app.player.as_ref().unwrap().hold_frontiers(false).unwrap();
    steps(&mut t, 3);
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped);
    assert!(t.app.status.starts_with("Rendered in real time to "), "{}", t.app.status);
    assert!(!t.app.exclusive_blocked() && t.app.sync_allowed() && super::testing::requests_idle(&t.app));
}

/// A fault during the render, once delivered to the host: R13 cancels the render first (the
/// cancel joins the writer), then retires every fact, the render's Play and the cancel's Stop
/// included: Stopped, faulted, nothing tracked or owed. (The delivery itself, from the render's own
/// cancel, is `render_settle_tests::a_fault_met_by_the_renders_cancel_reaches_r13_and_retires_its_stop`.)
#[test]
fn a_fault_during_a_render_cancels_it_and_retires_its_requests() {
    let (mut t, dir) = rig();
    start(&mut t, &dir).unwrap();
    t.step();
    // The runtime faults, and the host's fault flag is set directly, as a Player call that came
    // back `PlayerError::Faulted` sets it: the step's fault boundary admits R13.
    t.app.player.as_ref().unwrap().fault_runtime();
    t.app.player_requests.faulted = true;
    t.step();
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped);
    assert!(t.app.lifecycle.faulted);
    assert_eq!(fake(&mut t).cancelled, 1, "the render was cancelled first");
    assert!(super::testing::requests_idle(&t.app), "{:?}", t.app.lifecycle.requests.tracked());
    assert!(t.app.finish.realtime.running.is_none() && t.app.finish.realtime.retired.is_none());
    assert!(t.app.status.contains("Reconnect Device"), "the output's line: {}", t.app.status);
}

/// Cancel against a collected result, both orders. A result collected first stands: a later
/// cancel finds no job, and the settled message is the result's. A cancel first retires the job
/// with its reason; a writer result the cancel returned (already finished) fills the empty result
/// through E3 without replacing the reason, and the message is the reason's without "Nothing was
/// written.", saying the finished files were kept.
#[test]
fn a_cancel_and_a_collected_result_in_either_order() {
    let (mut t, dir) = rig();
    start(&mut t, &dir).unwrap();
    fake(&mut t).result = Some(Ok(DONE));
    t.step();
    assert!(t.app.finish.realtime.running.is_none(), "collected");
    t.app.cancel_bounce();
    assert_eq!(fake(&mut t).cancelled, 0, "no job left to cancel");
    steps(&mut t, 3);
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped);
    assert!(t.app.status.starts_with("Rendered in real time to "), "{}", t.app.status);

    let (mut t, dir) = rig();
    start(&mut t, &dir).unwrap();
    t.step();
    fake(&mut t).cancel_result = Some(Ok(DONE));
    t.app.cancel_bounce();
    assert_eq!(fake(&mut t).cancelled, 1);
    assert_eq!(retired(&t), Some((Some(CancelReason::Dialog), false)));
    assert!(
        matches!(t.app.lifecycle.phase, TransportPhase::Rendering { job: RenderJob::Retired { result: Some(_), .. } }),
        "the returned result fed through E3: {:?}",
        t.app.lifecycle.phase
    );
    assert_eq!(t.app.lifecycle.requests.tracked().render_stops, 1, "the cancel's Stop is tracked");
    steps(&mut t, 3);
    assert_eq!((t.app.lifecycle.phase, t.app.status.shown()), (TransportPhase::Stopped, "Render cancelled. The finished files were kept."));
}

/// An owed render Stop: the capture-complete Stop the Player refuses without a fault is owed, the
/// phase stays Rendering, and it is retried on every step until it is sent (then tracked); one
/// still unsent two seconds after it was first owed faults the runtime (R13).
#[test]
fn a_render_stop_the_player_refuses_is_owed_retried_and_faults_at_the_deadline() {
    let (mut t, dir) = rig();
    start(&mut t, &dir).unwrap();
    t.step();
    t.app.player.as_ref().unwrap().refuse_stops_for_test(true);
    fake(&mut t).captured = true;
    t.step();
    assert!(t.app.lifecycle.requests.owed_since().is_some(), "owed");
    assert_eq!(t.app.lifecycle.requests.tracked().render_stops, 0);
    assert!(matches!(t.app.lifecycle.phase, TransportPhase::Rendering { .. }) && t.app.exclusive_blocked());
    t.app.player.as_ref().unwrap().refuse_stops_for_test(false);
    t.step();
    assert!(t.app.lifecycle.requests.owed_since().is_none(), "the retry was sent");
    fake(&mut t).result = Some(Ok(DONE));
    steps(&mut t, 4);
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped);
    assert!(super::testing::requests_idle(&t.app));

    // Never sent: the deadline faults the runtime.
    let (mut t, dir) = rig();
    start(&mut t, &dir).unwrap();
    t.step();
    t.app.player.as_ref().unwrap().refuse_stops_for_test(true);
    fake(&mut t).captured = true;
    t.step();
    let owed = t.app.lifecycle.requests.owed_since().unwrap();
    while t.app.lifecycle.requests.owed_since().is_some() {
        assert!(DeviceFree::now(t.frames()) < owed + super::lifecycle::OWED_STOP_DEADLINE + super::testing::FRAME * 2, "no fault");
        t.step();
    }
    assert!(DeviceFree::now(t.frames()) >= owed + super::lifecycle::OWED_STOP_DEADLINE);
    assert!(t.app.lifecycle.faulted && t.app.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(fake(&mut t).cancelled, 1, "R13 cancelled the render first");
}

/// D8: a session replacement during a live render cancels the render first (no Stop is sent under
/// it), with its own message, and the replacement session is held back until the render settles;
/// then the Reset runs from Stopped and the session is published. The finished files are said to
/// be kept only when the cancel returned a successful finished result.
#[test]
fn d8_a_session_replacement_during_a_render_cancels_it_first() {
    for finished in [false, true] {
        let (mut t, dir) = rig();
        start(&mut t, &dir).unwrap();
        t.step();
        if finished {
            fake(&mut t).cancel_result = Some(Ok(DONE));
        }
        // A replacement that reaches the host while the render runs, as crash recovery's does: the
        // engine replaces the document and queues ResetSession, and the host admits it (the
        // dialog's own session commands wait for a live render, `finish::refuses`).
        t.app.engine.execute("session.new", &json!({})).unwrap();
        assert!(t.app.engine.transport_requests.contains(&transit_engine::TransportRequest::ResetSession));
        let _ = t.app.admit(super::Cause::Commands);
        assert_eq!(fake(&mut t).cancelled, 1, "cancelled first");
        assert_eq!(retired(&t), Some((Some(CancelReason::SessionReplaced), true)));
        assert_eq!(t.app.lifecycle.requests.tracked().stops, 0, "no Stop under the render");
        assert!(t.app.reset_stop_outstanding(), "the replacement session waits");
        assert!(!t.app.sync_player_session());
        for _ in 0..20 {
            if retired(&t).is_none() {
                break;
            }
            t.step();
        }
        // The render settled: its message, then the Reset from Stopped (its own Stop).
        let want = if finished {
            format!("{}{}", crate::finish::REALTIME_CANCELLED_SESSION, " The finished files were kept.")
        } else {
            crate::finish::REALTIME_CANCELLED_SESSION.to_string()
        };
        assert_eq!(t.app.status, want);
        assert_eq!(t.app.lifecycle.phase, TransportPhase::StopPending { then: super::lifecycle::AfterStop::Reset });
        for _ in 0..20 {
            if !t.app.restore_pending {
                break;
            }
            t.step();
        }
        assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped);
        assert!(!t.app.restore_pending, "the replacement session was published");
        assert!(super::testing::requests_idle(&t.app));
    }
}

/// D8 with the job already retired (cancelled from the dialog, its Stop not yet acknowledged): the
/// session replacement keeps the job's reason and waits for the render to settle, then resets.
#[test]
fn d8_a_session_replacement_while_a_cancelled_render_settles_waits_for_it() {
    let (mut t, dir) = rig();
    start(&mut t, &dir).unwrap();
    t.step();
    t.app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
    t.app.cancel_bounce();
    t.app.run("session.new", json!({})).unwrap();
    assert_eq!(retired(&t), Some((Some(CancelReason::Dialog), true)));
    assert!(t.app.restore_pending && t.app.reset_stop_outstanding());
    t.app.player.as_ref().unwrap().hold_frontiers(false).unwrap();
    for _ in 0..20 {
        if !t.app.restore_pending {
            break;
        }
        t.step();
    }
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped);
    assert!(!t.app.restore_pending);
    assert_eq!(t.app.status, crate::finish::REALTIME_CANCELLED);
}
