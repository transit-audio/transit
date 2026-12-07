//! ADR 0043 section 5 (installment 1c): host-owned stopped-position publication through the position
//! owner, with the reset generation and an ordered revision, on the device-free Player through
//! `step_host`. A stopped Locate and a Park completion (at the cursor or at a target) publish the
//! retained position they write; a running Locate and a cursor-only Locate while a start is pending
//! do not (and the latter submits no Player Locate, so no applied running Locate can come of it).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::lifecycle::TransportPhase;
use super::testing::{DeviceFree, device_free_app};
use serde_json::json;

fn app() -> DeviceFree {
    let mut app = device_free_app();
    for _ in 0..3 {
        app.step();
    }
    app
}

fn steps(app: &mut DeviceFree, n: usize) {
    for _ in 0..n {
        app.step();
    }
}

#[test]
fn a_stopped_locate_and_a_park_completion_publish_ordered_revisions() {
    let mut d = app();
    let before = d.app.stopped_position().map(|p| p.revision);
    d.app.run("transport.locate", json!({"at": 96_000})).unwrap();
    steps(&mut d, 3);
    let located = d.app.stopped_position().expect("a stopped Locate publishes");
    assert_eq!(located.position, 96_000);
    assert_eq!(located.reset_generation, d.app.admission.reset_generation);
    assert_eq!(Some(located.revision), Some(before.map_or(0, |r| r + 1)), "the next revision");
    // A Locate that changes nothing publishes nothing.
    d.app.run("transport.locate", json!({"at": 96_000})).unwrap();
    steps(&mut d, 3);
    assert_eq!(d.app.stopped_position(), Some(located));

    // Playing: a running Locate is the Player's applied evidence, not a stopped position.
    d.app.run("transport.play", json!({})).unwrap();
    steps(&mut d, 10);
    assert!(d.app.is_playing(), "{}", d.app.status);
    let playing = d.app.stopped_position();
    d.app.run("transport.locate", json!({"at": 48_000})).unwrap();
    steps(&mut d, 5);
    assert!(d.app.is_playing());
    assert_eq!(d.app.stopped_position(), playing, "nothing is published while playing");

    // Stop: Park completes at the cursor and retains where playback stopped.
    d.app.run("transport.stop", json!({})).unwrap();
    steps(&mut d, 10);
    assert!(!d.app.is_playing() && matches!(d.app.lifecycle.phase, TransportPhase::Stopped), "{}", d.app.status);
    let parked = d.app.stopped_position().unwrap();
    assert_eq!(parked.revision, located.revision + 1);
    assert_eq!(parked.position, d.app.retained(), "the position Continue resumes from");
    assert!(parked.position > 48_000, "playback ran on past the running Locate's target");

    // A Locate while the Stop is pending retargets Park; its completion publishes the target.
    d.app.run("transport.play", json!({})).unwrap();
    steps(&mut d, 10);
    assert!(d.app.is_playing(), "{}", d.app.status);
    d.app.run("transport.stop", json!({})).unwrap();
    assert!(matches!(d.app.lifecycle.phase, TransportPhase::StopPending { .. }), "{:?}", d.app.lifecycle.phase);
    d.app.run("transport.locate", json!({"at": 30_000})).unwrap();
    assert_eq!(d.app.stopped_position(), Some(parked), "nothing before Park completes");
    steps(&mut d, 10);
    assert!(matches!(d.app.lifecycle.phase, TransportPhase::Stopped), "{:?}", d.app.lifecycle.phase);
    let target = d.app.stopped_position().unwrap();
    assert_eq!((target.position, target.revision), (30_000, parked.revision + 1));
}

#[test]
fn a_cursor_only_locate_while_a_start_is_pending_publishes_nothing_and_submits_no_locate() {
    let mut d = app();
    d.app.run("transport.locate", json!({"at": 24_000})).unwrap();
    steps(&mut d, 3);
    let before = d.app.stopped_position();
    d.app.run("transport.play", json!({})).unwrap();
    assert!(matches!(d.app.lifecycle.phase, TransportPhase::StartPending), "{:?}", d.app.lifecycle.phase);
    d.app.run("transport.locate", json!({"at": 72_000})).unwrap();
    assert!(matches!(d.app.lifecycle.phase, TransportPhase::StartPending), "{:?}", d.app.lifecycle.phase);
    assert_eq!(d.app.cursor(), 72_000, "the cursor moved");
    assert_eq!(d.app.lifecycle.requests.tracked().locates, 0, "no Player Locate was submitted");
    assert_eq!(d.app.stopped_position(), before, "not a stopped position effect");
}

#[test]
fn a_publication_carries_the_reset_generation_it_was_written_under() {
    let mut d = app();
    d.app.run("transport.locate", json!({"at": 12_000})).unwrap();
    steps(&mut d, 3);
    let first = d.app.stopped_position().unwrap();
    let generation = d.app.admission.reset_generation;
    d.app.engine.execute("session.new", &json!({})).unwrap();
    steps(&mut d, 10);
    assert_eq!(d.app.admission.reset_generation, generation + 1);
    d.app.run("transport.locate", json!({"at": 12_000})).unwrap();
    steps(&mut d, 3);
    let after = d.app.stopped_position().unwrap();
    assert_eq!(after.reset_generation, generation + 1, "the same position under a new generation is a new publication");
    assert_eq!(after.position, 12_000);
    assert!(after.revision > first.revision);
}

/// Stopped SPP (installment 1d part 3): the host hands its stopped position to the hosted sender
/// only while it may still produce a stopped SPP: the Stopped phase with playback not observed and
/// the publication under the current reset generation. A start admitted and pending, playback and
/// a stop continuation hand over nothing; the Song Position is the session map's exact sixteenth
/// (an unaligned position has none). Negative control: with the phase check removed, a publication
/// was handed over while the start was pending.
#[test]
fn the_host_hands_over_a_stopped_position_only_while_it_may_produce_a_stopped_spp() {
    let mut d = app();
    let at = {
        let s = d.app.engine.session();
        s.tempo.tick_to_samples(8 * 240, s.sample_rate)
    };
    d.app.run("transport.locate", json!({"at": at})).unwrap();
    steps(&mut d, 3);
    let published = d.app.stopped_position().unwrap();
    let handed = d.app.stopped_sync_locate().expect("stopped: handed over");
    assert_eq!((handed.reset_generation, handed.revision, handed.song_position), (published.reset_generation, published.revision, Some(8)));
    d.app.run("transport.locate", json!({"at": at + 1})).unwrap();
    steps(&mut d, 3);
    assert_eq!(d.app.stopped_sync_locate().map(|l| l.song_position), Some(None), "unaligned: no Song Position");

    d.app.run("transport.play", json!({})).unwrap();
    assert!(matches!(d.app.lifecycle.phase, TransportPhase::StartPending), "{:?}", d.app.lifecycle.phase);
    assert!(d.app.stopped_sync_locate().is_none(), "an admitted start can supersede it");
    steps(&mut d, 10);
    assert!(d.app.is_playing(), "{}", d.app.status);
    assert!(d.app.stopped_sync_locate().is_none(), "playing");
    d.app.run("transport.stop", json!({})).unwrap();
    assert!(matches!(d.app.lifecycle.phase, TransportPhase::StopPending { .. }), "{:?}", d.app.lifecycle.phase);
    assert!(d.app.stopped_sync_locate().is_none(), "a stop continuation can supersede it");
    steps(&mut d, 10);
    let parked = d.app.stopped_sync_locate().expect("stopped again: the Park completion");
    assert!(parked.revision > handed.revision);

    // A publication of an earlier reset generation is never handed over.
    d.app.admission.reset_generation += 1;
    assert!(d.app.stopped_sync_locate().is_none());
}

/// The hosted transport sender's reset fence (round 3 review finding 3): a session replacement's
/// admission stores the new reset generation in step 1, before the reset is applied, so the fence
/// has it when the admission returns, with no host step in between (the per-step store would
/// come only at the next step).
#[test]
fn a_session_reset_stores_the_senders_reset_fence_in_its_admission() {
    let mut d = app();
    let before = d.app.admission.reset_generation;
    assert_eq!(d.app.player.as_ref().unwrap().midi_sync_fence(), Some(before), "every step stores the current one");
    d.app.engine.execute("session.new", &json!({})).unwrap();
    let _ = d.app.admit(super::Cause::Commands);
    assert_eq!(d.app.admission.reset_generation, before + 1);
    assert_eq!(d.app.player.as_ref().unwrap().midi_sync_fence(), Some(before + 1), "stored by the admission itself");
}
