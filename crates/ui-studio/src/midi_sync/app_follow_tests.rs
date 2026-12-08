#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Input following end to end (ADR 0043 amendment 2026-12-07 (2), item 8, 1f: Integration): the
//! app's own commands, the real Player on the fake MIDI backend, a fake input sending Start, Stop,
//! Continue and Song Position. Time is the stepped rig of [`super::app_sync_tests`]; a state the
//! MIDI threads produce is waited for by name. Where one dispatch batch must hold two messages
//! (Park's held start, the coalescing of an MMC button with its real-time equivalent), the batch is
//! handed to the feed directly, on the followed port's current opening and past its cutoff, exactly
//! as `take_midi_buttons` returns it.
use super::app_sync_tests::{Rig, port_json_of};
use super::*;
use crate::host::lifecycle::{AfterStop, ParkEnd, SourceStart, StartCommand, StartKind, TransportPhase};
use serde_json::json;
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;

pub(super) const START: u8 = 0xfa;
const CONTINUE: u8 = 0xfb;
pub(super) const STOP: u8 = 0xfc;

/// A rig with the input `Drum` enumerated, chosen with Follow: Transport and followed (in force,
/// and the ingress worker judging its port by its current configuration).
pub(super) fn following(name: &str) -> (Rig, PortKey) {
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let mut r = Rig::new(fake, name);
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    let reply = r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport"})).unwrap();
    assert_eq!(reply["follow"]["state"], json!("pending"), "a connected source becoming effective is pending first");
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    (r, drum)
}

pub(super) fn send(r: &Rig, key: &PortKey, bytes: &[u8]) {
    assert!(r.fake.input_port(key).unwrap().deliver(0, bytes));
}

/// The followed device's Start, sent once: following is reported only once the ingress worker
/// judges the port by its current configuration, so one Start starts transit.
pub(super) fn start_by_source(r: &mut Rig, key: &PortKey, what: &str) {
    send(r, key, &[START]);
    r.until(what, |r| r.app.is_playing());
}

pub(super) fn stopped(r: &mut Rig) -> bool {
    r.app.lifecycle.phase == TransportPhase::Stopped && !r.app.is_playing()
}

/// One message of the followed port, as `take_midi_buttons` hands it to the feed.
pub(super) fn offered(r: &Rig, seq_after: u64, bytes: &[u8]) -> transit_playback::ButtonEvent {
    let (opening, cutoff) = r.app.player.as_ref().unwrap().midi_guard_view().unwrap().source_opening.expect("the followed port is open");
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: bytes.len() as u8, host_arrival_ns: 0, seq: cutoff + seq_after };
    raw.bytes[..bytes.len()].copy_from_slice(bytes);
    transit_playback::ButtonEvent { device: "Drum".into(), generation: opening, raw }
}

/// Start, Stop, Continue and Song Position from the followed device run the transport through the
/// selected-source matrix: Start plays from bar 1 (Cycle off), not from the cursor; Stop stops and
/// keeps the position; Song Position locates without starting; Continue resumes there.
#[test]
fn the_followed_device_starts_stops_locates_and_continues_transit() {
    let (mut r, drum) = following("sync-follow-e2e");
    r.run("transport.locate", json!({"at": 96_000})).unwrap();
    r.steps(2);
    assert_eq!(r.app.cursor(), 96_000);
    start_by_source(&mut r, &drum, "playing from the source's Start");
    assert_eq!(r.app.retained(), 0, "a followed Start begins at bar 1, never the cursor");
    r.steps(6);
    send(&r, &drum, &[STOP]);
    r.until("stopped by the source's Stop", stopped);
    let kept = r.app.retained();
    assert!(kept > 0, "Stop keeps the position for Continue: {kept}");
    // Song Position 16 sixteenths (bar 2 at 4/4): a locate, no start.
    send(&r, &drum, &[0xf2, 16, 0]);
    let bar2 = {
        let s = r.app.engine.session();
        s.tempo.tick_to_samples(240 * 16, s.sample_rate)
    };
    r.until("located by Song Position", |r| r.app.retained() == bar2);
    r.steps(4);
    assert!(stopped(&mut r), "Song Position never starts transit");
    send(&r, &drum, &[CONTINUE]);
    r.until("continued", |r| r.app.is_playing());
    assert_eq!(r.app.retained(), bar2, "Continue resumes the retained position");
    assert!(r.app.status.to_string().contains("Transport from Drum"), "{}", r.app.status);
}

/// Following off: the same port's Start is an ordinary transport button again (plays from the
/// cursor). Following on but the configuration not yet in force (the guard update held): the
/// source is `pending`, its Start is discarded, and nothing it offered before the acknowledgment's
/// cutoff starts transit afterward.
#[test]
fn following_off_uses_the_button_path_and_a_pending_source_discards_its_messages() {
    let (mut r, drum) = following("sync-follow-off");
    r.run("midi.sync_follow", json!({"value": false})).unwrap();
    r.until("not followed, its route settled", |r| {
        let v = r.app.follow_view(&r.app.sync_world());
        v.state == "off" && v.route == Some("buttons")
    });
    r.run("transport.locate", json!({"at": 48_000})).unwrap();
    r.steps(2);
    send(&r, &drum, &[START]);
    r.until("the button Start played", |r| r.app.is_playing());
    assert_eq!(r.app.retained(), 48_000, "a transport button plays from the cursor");
    r.run("transport.stop", json!({})).unwrap();
    r.until("stopped", stopped);
    // Following on again with the acknowledgment held: pending, blocked.
    r.app.player.as_ref().unwrap().refuse_midi_guard_for_test(true);
    let reply = r.run("midi.sync_follow", json!({})).unwrap();
    assert_eq!((reply["follow"]["state"].clone(), reply["follow"]["route"].clone()), (json!("pending"), json!("blocked")));
    send(&r, &drum, &[START]);
    r.steps(12);
    assert!(stopped(&mut r), "pending: the Start is discarded on both paths");
    assert_eq!(r.app.follow_view(&r.app.sync_world()).state, "pending");
    r.app.player.as_ref().unwrap().refuse_midi_guard_for_test(false);
    r.until("following once acknowledged", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.steps(8);
    assert!(stopped(&mut r), "nothing offered before the cutoff is admitted or replayed; no Start is synthesized");
    start_by_source(&mut r, &drum, "a fresh Start plays");
}

/// Park's one held start (record section 2): a source Stop then Start in one batch while playing:
/// the Stop parks, the Start is held (kind and generations, no target), and Park's completion
/// releases it at the target resolved then (bar 1); the held start's release rechecks its
/// generations and opening (a stale one resolves to nothing; the cutoff's comparison is
/// `SelectedSource::check`'s own, covered by its tests).
#[test]
fn a_start_during_park_is_held_and_released_at_its_target() {
    let (mut r, drum) = following("sync-follow-park");
    start_by_source(&mut r, &drum, "playing");
    r.steps(8);
    let batch = vec![offered(&r, 100, &[STOP]), offered(&r, 101, &[START])];
    r.app.dispatch_midi_buttons(batch);
    assert_eq!(r.app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } }, "the source Stop parks");
    let held = r.app.lifecycle.held.get().expect("the Start is held");
    let StartCommand::Source(start) = held.start else { panic!("a source start: {held:?}") };
    assert_eq!(start.kind, StartKind::Start);
    // The recheck: the same start with another source generation or opening is stale.
    assert_eq!(r.app.held_source_target(start), Some(0));
    assert_eq!(r.app.held_source_target(SourceStart { source_generation: start.source_generation + 1, ..start }), None);
    assert_eq!(r.app.held_source_target(SourceStart { port_generation: start.port_generation + 1, ..start }), None);
    r.until("released at Park's completion and playing", |r| r.app.is_playing() && r.app.lifecycle.held.get().is_none());
    assert_eq!(r.app.retained(), 0, "the target resolved at release: bar 1");
}

/// The 2026-11-04 conflicts rule: an MMC Play of the followed device next to its FA acts once,
/// with the source's semantics (bar 1), whichever comes first; an MMC button alone stays a local
/// control (Stop).
#[test]
fn an_mmc_play_beside_the_sources_start_acts_once_as_the_source() {
    let (mut r, _drum) = following("sync-follow-mmc");
    r.run("transport.locate", json!({"at": 72_000})).unwrap();
    r.steps(2);
    let mmc_play = [0xf0, 0x7f, 0x7f, 0x06, 0x02, 0xf7];
    let batch = vec![offered(&r, 100, &mmc_play), offered(&r, 101, &[START])];
    r.app.dispatch_midi_buttons(batch);
    r.until("playing", |r| r.app.is_playing());
    assert_eq!(r.app.retained(), 0, "the source's Start won: bar 1, not the cursor");
    let mmc_stop = [0xf0, 0x7f, 0x7f, 0x06, 0x01, 0xf7];
    r.app.dispatch_midi_buttons(vec![offered(&r, 102, &mmc_stop)]);
    r.until("stopped by the MMC button (a local control)", stopped);
}

/// Intention-based duplicate filtering (record section 2, pending-locate equivalence): pending
/// Locate A, then B, then A again: the final A is not a duplicate (the effective latest intention
/// is B); B is. Stopped with nothing pending: the retained position is compared.
#[test]
fn a_song_position_is_suppressed_only_against_the_effective_latest_intention() {
    let (mut r, drum) = following("sync-follow-dedup");
    start_by_source(&mut r, &drum, "playing");
    r.until("playing, applied", |r| r.app.lifecycle.phase == TransportPhase::Playing);
    let (a, b) = (24_000, 48_000);
    r.run("transport.locate", json!({"at": a})).unwrap();
    r.run("transport.locate", json!({"at": b})).unwrap();
    assert!(r.app.lifecycle.requests.tracked().locates >= 1, "the Locates are pending");
    assert!(!r.app.locate_duplicate(a), "A, B, A: the final A is admitted");
    assert!(r.app.locate_duplicate(b), "B is the effective latest intention");
    // A Stop pending, then a Locate to X: Park's target X is the effective latest intention (the
    // retained position is not X), so a Song Position to X is a duplicate; with a held start it
    // is not (the start can move the transport elsewhere).
    r.until("Playing", |r| r.app.lifecycle.phase == TransportPhase::Playing);
    let x = 72_000;
    r.run("transport.stop", json!({})).unwrap();
    r.run("transport.locate", json!({"at": x})).unwrap();
    assert_eq!(r.app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::Target(x) } });
    assert_ne!(r.app.retained(), x);
    assert!(r.app.locate_duplicate(x), "Park's target is the effective latest intention");
    assert!(!r.app.locate_duplicate(x + 1));
    r.until("stopped", stopped);
    let kept = r.app.retained();
    assert!(r.app.locate_duplicate(kept), "stopped at the retained position: a duplicate");
    assert!(!r.app.locate_duplicate(kept + 1));
}

/// An output of the followed device is never served while following: nothing reaches it on play,
/// its row says why; a real-time render is refused while there is an effective source.
#[test]
fn the_source_devices_output_is_suspended_and_a_realtime_render_is_refused() {
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let out = fake.add_output("Drum");
    let mut r = Rig::new(fake, "sync-follow-suspend");
    r.until("ports enumerated", |r| {
        let w = r.app.sync_world();
        w.inputs.iter().any(|p| p.name == "Drum") && w.outputs.is_some_and(|o| !o.is_empty())
    });
    r.run("midi.sync_output", json!({"port": port_json_of(&out), "transport": true})).unwrap();
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    let row = Rig::output(&r.view(), &out).clone();
    assert_eq!((row.suspended, row.served, row.caption), (true, false, Some(Caption::Text(super::follow::CAPTION_SUSPENDED))));
    start_by_source(&mut r, &drum, "playing");
    r.steps(10);
    assert!(r.bytes(&out).is_empty(), "nothing sent to the source's own device: {:?}", r.bytes(&out));
    send(&r, &drum, &[STOP]);
    r.until("stopped", stopped);
    let path = r.app.autosave_dir.as_ref().unwrap().with_file_name("render.wav");
    let refused = r.run("file.bounce_mix", json!({"path": path, "mode": "realtime"})).unwrap_err();
    assert_eq!(refused, super::follow::RENDER_REFUSED);
}
