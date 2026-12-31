//! The Rendering phase's settlement and its message (ADR 0062 section 11, slice S2e), on the
//! device-free Player with the render faked (`FakeRender`, see `render_phase_tests`): a retried
//! render Stop stays the render's until acknowledged, a fault met by the render's cancel reaches
//! R13, a cancel's text never contradicts the result it returned, and the settled message uses the
//! render's own data.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::lifecycle::{CancelReason, RenderJob, TransportPhase};
use super::player_port::stop_attempts_for_test;
use super::render_phase_tests::{DONE, fake, retired, rig, start, steps};
use super::testing::DeviceFree;
use crate::finish::REALTIME_REFUSED_TRANSPORT;
use serde_json::json;
use transit_playback::realtime_render::RealtimeError;

fn rendering(t: &DeviceFree) -> bool {
    matches!(t.app.lifecycle.phase, TransportPhase::Rendering { .. })
}

/// F1: a render Stop the Player first refused (owed) and then took on a retry is still the
/// render's Stop: with its frontier held, the render does not settle even after the writer's
/// result is collected and playback has stopped; the transport stays the render's and the session
/// is not synced. Once the frontier arrives the render settles with its result's message.
#[test]
fn a_retried_render_stop_stays_the_renders_until_its_frontier() {
    let (mut t, dir) = rig();
    start(&mut t, &dir).unwrap();
    steps(&mut t, 3);
    assert!(!t.app.lifecycle.requests.tracked().render_play, "the render Play retired");
    t.app.player.as_ref().unwrap().refuse_stops_for_test(true);
    fake(&mut t).captured = true;
    t.step();
    assert!(t.app.lifecycle.requests.owed_since().is_some(), "the capture-complete Stop is owed");
    t.app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
    t.app.player.as_ref().unwrap().refuse_stops_for_test(false);
    t.step();
    assert!(t.app.lifecycle.requests.owed_since().is_none(), "the retry was sent");
    fake(&mut t).result = Some(Ok(DONE));
    steps(&mut t, 2);
    assert!(t.app.finish.realtime.running.is_none(), "the result was collected");
    assert!(!t.app.observed().playing, "playback stopped");
    assert_eq!(retired(&t), Some((None, false)), "not settled while the retried Stop is unacknowledged");
    assert_eq!(t.app.lifecycle.requests.tracked().render_stops, 1, "the retried Stop is the render's");
    assert_eq!(t.app.lifecycle.requests.tracked().stops, 0);
    assert!(!t.app.sync_allowed());
    assert_eq!(t.app.run("transport.play", json!({})).unwrap_err(), REALTIME_REFUSED_TRANSPORT);
    t.app.player.as_ref().unwrap().hold_frontiers(false).unwrap();
    steps(&mut t, 3);
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped);
    assert!(t.app.status.starts_with("Rendered in real time to "), "{}", t.app.status);
    assert!(super::testing::requests_idle(&t.app));
}

/// F2: the runtime faults after the capture-complete Stop was submitted and before its
/// acknowledgment (a device loss), and nothing sets the host's fault flag by hand: the output
/// trouble cancels the render, the cancel's Stop comes back `Faulted`, and that fault reaches R13,
/// which retires the outstanding render Stop: Stopped, faulted, nothing tracked or owed.
#[test]
fn a_fault_met_by_the_renders_cancel_reaches_r13_and_retires_its_stop() {
    let (mut t, dir) = rig();
    start(&mut t, &dir).unwrap();
    steps(&mut t, 3);
    assert!(!t.app.lifecycle.requests.tracked().render_play);
    fake(&mut t).captured = true;
    // H3r alone, with no audio block after it: the Stop is submitted, not yet acknowledged.
    t.app.step_host_render();
    assert_eq!(t.app.lifecycle.requests.tracked().render_stops, 1, "the capture-complete Stop is tracked");
    t.app.player.as_ref().unwrap().fault_runtime();
    assert!(!t.app.player_requests.faulted);
    for _ in 0..10 {
        if !rendering(&t) {
            break;
        }
        t.step();
    }
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped, "{:?}", t.app.lifecycle.requests.tracked());
    assert!(t.app.lifecycle.faulted, "R13");
    assert_eq!(fake(&mut t).cancelled, 1, "the render was cancelled first");
    assert!(super::testing::requests_idle(&t.app), "{:?}", t.app.lifecycle.requests.tracked());
    assert!(t.app.finish.realtime.running.is_none() && t.app.finish.realtime.retired.is_none());
}

/// F3: a cancel that returned a successful finished result never says "Nothing was written": the
/// reason's text without that sentence, then "The finished files were kept." A returned failure's
/// diagnostic is reported with the reason; with nothing returned the reason's text is unchanged.
#[test]
fn a_cancels_text_never_contradicts_the_result_it_returned() {
    let cases: [(Option<Result<_, RealtimeError>>, &str); 3] = [
        (Some(Ok(DONE)), "Render cancelled. The finished files were kept."),
        (
            Some(Err(RealtimeError::Overrun { blocks: 2 })),
            "Render cancelled. Nothing was written. Render failed: the file writer fell behind and 2 blocks of audio were dropped. Nothing was written: render again.",
        ),
        (None, crate::finish::REALTIME_CANCELLED),
    ];
    for (returned, want) in cases {
        let (mut t, dir) = rig();
        start(&mut t, &dir).unwrap();
        t.step();
        fake(&mut t).cancel_result = returned;
        t.app.cancel_bounce();
        assert_eq!(retired(&t).map(|r| r.0), Some(Some(CancelReason::Dialog)));
        for _ in 0..10 {
            if !rendering(&t) {
                break;
            }
            t.step();
        }
        assert_eq!((t.app.lifecycle.phase, t.app.status.shown()), (TransportPhase::Stopped, want));
    }
}

/// F3 for All Notes Off: the panic's reason with a returned successful result says the files were
/// kept, not that nothing was written.
#[test]
fn all_notes_off_with_a_finished_result_says_the_files_were_kept() {
    let (mut t, dir) = rig();
    start(&mut t, &dir).unwrap();
    t.step();
    fake(&mut t).cancel_result = Some(Ok(DONE));
    t.app.run("event.all_notes_off", json!({})).unwrap();
    assert_eq!(retired(&t).map(|r| r.0), Some(Some(CancelReason::AllNotesOff)));
    let mut texts = Vec::new();
    for _ in 0..10 {
        if !rendering(&t) {
            break;
        }
        t.step();
        texts.push(t.app.status.clone());
    }
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped);
    assert!(texts.iter().any(|s| s == "Render cancelled by All MIDI Notes Off. The finished files were kept."), "{texts:?}");
    assert!(!texts.iter().any(|s| s.contains("Nothing was written")), "{texts:?}");
}

/// F4: the settled message and `last_bounce` describe the render as it ran, at the session's rate
/// then, even when the session is replaced (at another rate) between the result's collection and
/// the settlement: a four-second render at 48 kHz stays four seconds.
#[test]
fn the_settled_message_uses_the_renders_own_rate_and_duration() {
    let (mut t, dir) = rig();
    start(&mut t, &dir).unwrap();
    steps(&mut t, 3);
    t.app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
    fake(&mut t).result = Some(Ok(DONE));
    for _ in 0..5 {
        t.step();
    }
    assert!(t.app.finish.realtime.running.is_none() && !t.app.observed().playing, "collected and stopped");
    assert!(matches!(t.app.lifecycle.phase, TransportPhase::Rendering { job: RenderJob::Retired { .. } }), "not settled yet");
    t.app.run("session.new", json!({"sample_rate": 96_000})).unwrap();
    assert_eq!(t.app.engine.session().sample_rate.hz(), 96_000);
    t.app.player.as_ref().unwrap().hold_frontiers(false).unwrap();
    for _ in 0..10 {
        if !rendering(&t) {
            break;
        }
        t.step();
    }
    assert!(!rendering(&t));
    let bounce = t.app.finish.layout.last_bounce.clone().expect("the render's bounce");
    assert_eq!(bounce["seconds"], json!(4.0), "{bounce}");
    assert!(t.app.status.contains("(4.0 s, peak"), "{}", t.app.status);
}

/// F5: a driver reset during a render (V3: the render cancelled with the reopen reason, then every
/// fact retired). The step's later device-status writers (the reopen note) do not hide the
/// render's message: the status after the step that met the reset is the render's reopen text.
#[test]
fn a_driver_reset_during_a_render_ends_the_step_with_the_renders_reopen_text() {
    let (mut t, dir) = rig();
    start(&mut t, &dir).unwrap();
    steps(&mut t, 3);
    // The device-free Player as a running device whose driver can ask for a reset.
    t.app.player.as_mut().unwrap().silent = false;
    t.app.reopen_with = Some(Box::new(|session, _cfg| transit_playback::Player::prepare_device_free(session).unwrap()));
    t.app.player.as_ref().unwrap().request_reset_for_test();
    t.step();
    assert!(!rendering(&t), "V3 retired the render");
    assert_eq!(fake(&mut t).cancelled, 1, "cancelled first");
    assert_eq!(t.app.status, "Render stopped: the audio device was re-opened. Nothing was written.");
}

/// D8 then a session replacement during a live render, held so it cannot settle: the render is
/// cancelled first and the Reset continuation recorded. Returns the port's Stop attempts so far
/// (`stop_attempts_for_test`), the snapshot each exit compares against.
fn replaced_while_rendering(t: &mut DeviceFree, dir: &transit_test_support::TestDir) -> u64 {
    start(t, dir).unwrap();
    steps(t, 3);
    t.app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
    t.app.engine.execute("session.new", &json!({})).unwrap();
    let _ = t.app.admit(super::Cause::Commands);
    assert_eq!(retired(t), Some((Some(CancelReason::SessionReplaced), true)));
    assert!(t.app.restore_pending && t.app.reset_stop_outstanding());
    stop_attempts_for_test()
}

/// The device-free Player a reopen or a reconnect opens.
fn reopen_device_free(t: &mut DeviceFree) {
    t.app.reopen_with = Some(Box::new(|session, _cfg| transit_playback::Player::prepare_device_free(session).unwrap()));
}

/// After an exit through a retirement: Stopped, nothing tracked or owed, and no Reset Stop for the
/// retired runtime (the continuation is discharged, never run), over a few more steps too. No
/// Stop was even attempted since `stops_before` (the snapshot after the D8 cancellation): a Stop
/// the dead runtime would refuse is counted at the port before the Player is called.
fn discharged(t: &mut DeviceFree, stops_before: u64) {
    for _ in 0..3 {
        assert_eq!(stop_attempts_for_test(), stops_before, "no Stop attempted after the D8 cancellation");
        assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped, "no StopPending Reset after the retirement");
        assert!(super::testing::requests_idle(&t.app), "{:?}", t.app.lifecycle.requests.tracked());
        assert!(!t.app.reset_stop_outstanding());
        t.step();
    }
    assert_eq!(stop_attempts_for_test(), stops_before, "no Stop attempted after the D8 cancellation");
}

/// Steps until the replacement session reaches a Player (at most 20).
fn published(t: &mut DeviceFree) -> bool {
    for _ in 0..20 {
        if !t.app.restore_pending {
            return true;
        }
        t.step();
    }
    !t.app.restore_pending
}

/// D8's exit through R13: the fault retires the cancelled render; the pending Reset continuation is
/// discharged without another Stop, and the replacement session is not published to the faulted
/// runtime; once a usable Player replaces it (a reconnect), the session reaches it.
#[test]
fn d8_exit_through_r13_discharges_the_reset_and_publishes_on_the_next_player() {
    let (mut t, dir) = rig();
    let stops = replaced_while_rendering(&mut t, &dir);
    t.app.player.as_ref().unwrap().fault_runtime();
    t.app.player_requests.faulted = true;
    t.step();
    assert!(t.app.lifecycle.faulted, "R13");
    discharged(&mut t, stops);
    assert!(t.app.restore_pending, "the faulted runtime does not receive the replacement session");
    reopen_device_free(&mut t);
    t.app.reconnect_with_player(false).unwrap();
    assert!(!t.app.lifecycle.faulted && t.app.lifecycle.phase == TransportPhase::Stopped);
    assert!(published(&mut t), "the replacement session reached the new Player");
    assert!(super::testing::requests_idle(&t.app));
}

/// D8's exit through V3: a driver reset retires the cancelled render; the continuation is
/// discharged without another Stop, and the replacement session waits for the reopened Player.
#[test]
fn d8_exit_through_v3_discharges_the_reset_and_publishes_on_the_reopened_player() {
    let (mut t, dir) = rig();
    let stops = replaced_while_rendering(&mut t, &dir);
    t.app.player.as_mut().unwrap().silent = false;
    t.app.player.as_ref().unwrap().request_reset_for_test();
    t.step();
    assert!(!rendering(&t) && !t.app.lifecycle.faulted, "V3, without a fault");
    assert_eq!(t.app.status, crate::finish::REALTIME_CANCELLED_SESSION, "the render's message");
    discharged(&mut t, stops);
    assert!(t.app.restore_pending, "the reset runtime does not receive the replacement session");
    reopen_device_free(&mut t);
    t.app.reconnect_with_player(false).unwrap();
    assert!(published(&mut t), "the replacement session reached the reopened Player");
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped);
    assert!(super::testing::requests_idle(&t.app));
}

/// D8's exit through V4b: the user reconnects while the cancelled render settles; the old Player's
/// retirement discharges the continuation without another Stop, and the replacement session is
/// published to the new Player.
#[test]
fn d8_exit_through_v4b_discharges_the_reset_and_publishes_on_the_new_player() {
    let (mut t, dir) = rig();
    let stops = replaced_while_rendering(&mut t, &dir);
    reopen_device_free(&mut t);
    t.app.reconnect_with_player(false).unwrap();
    assert!(!rendering(&t), "V4b retired the render");
    discharged(&mut t, stops);
    assert!(published(&mut t), "the replacement session reached the new Player");
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped);
}

/// O6 in Rendering (tables A, O6 RND `—`): the render's own playback ending writes no retained
/// position, in either order (its result collected before its Stop's frontier; its Stop applied
/// before the writer's result), so a later MIDI Continue starts from the position retained before
/// the render.
#[test]
fn a_render_leaves_the_retained_position_for_continue_in_either_order() {
    for result_first in [true, false] {
        let (mut t, dir) = rig();
        t.app.retain(24_000);
        start(&mut t, &dir).unwrap();
        steps(&mut t, 3);
        if result_first {
            t.app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
            fake(&mut t).result = Some(Ok(DONE));
            steps(&mut t, 3);
            assert!(!t.app.observed().playing && rendering(&t), "stopped while the render settles");
            t.app.player.as_ref().unwrap().hold_frontiers(false).unwrap();
        } else {
            fake(&mut t).captured = true;
            steps(&mut t, 3);
            assert!(!t.app.observed().playing && rendering(&t), "the Stop applied, the writer not done");
            fake(&mut t).result = Some(Ok(DONE));
        }
        for _ in 0..10 {
            if !rendering(&t) {
                break;
            }
            t.step();
        }
        assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped);
        assert_eq!(t.app.retained(), 24_000, "result first: {result_first}");
        t.app.dispatch_midi_buttons(vec![midi_continue()]);
        assert_eq!(t.app.retained(), 24_000);
        steps(&mut t, 3);
        assert!(t.app.is_playing(), "{}", t.app.status);
        let at = t.app.engine.transport.position;
        assert!((24_000..24_000 + 4 * 512).contains(&at), "Continue plays from the retained position: {at}");
    }
}

/// The same in a session opened after another one had played (#846): the render's Play is the first
/// thing the Player does in it, and neither where the render ended nor where the session before had
/// stopped is this session's place.
#[test]
fn a_render_leaves_the_retained_position_of_a_session_opened_after_another_had_played() {
    let (mut t, dir) = rig();
    t.app.run("transport.play", json!({})).unwrap();
    steps(&mut t, 60);
    let path = dir.join("Self.transit").to_string_lossy().into_owned();
    t.app.run("session.save_as", json!({"path": path})).unwrap();
    t.app.run("session.open", json!({"path": path})).unwrap();
    steps(&mut t, 10);
    let before = t.app.player.as_ref().unwrap().position();
    assert!(before > 24_000 && !t.app.restore_pending && t.app.retained() == 0, "{before}");
    t.app.run("transport.locate", json!({"at": 24_000})).unwrap();
    start(&mut t, &dir).unwrap();
    steps(&mut t, 3);
    fake(&mut t).captured = true;
    steps(&mut t, 3);
    fake(&mut t).result = Some(Ok(DONE));
    steps(&mut t, 10);
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped, "{}", t.app.status);
    assert_eq!(t.app.retained(), 24_000);
    assert_eq!(t.app.stopped_position().map(|s| (s.position, s.reset_generation)), Some((24_000, t.app.admission.reset_generation)));
    let player = t.app.player.as_ref().unwrap().position();
    assert_eq!(t.app.engine.transport.position, player, "the Player's position is this session's from the render on");
    t.app.dispatch_midi_buttons(vec![midi_continue()]);
    steps(&mut t, 3);
    let at = t.app.engine.transport.position;
    assert!(t.app.is_playing() && (24_000..24_000 + 4 * 512).contains(&at), "Continue plays from the retained position: {at}");
}

/// A MIDI Continue (0xFB) from a controller.
fn midi_continue() -> transit_playback::ButtonEvent {
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: 1, host_arrival_ns: 1, seq: 1 };
    raw.bytes[0] = 0xfb;
    transit_playback::ButtonEvent { device: "Controller".into(), generation: 1, raw }
}
