#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Input following through the real Player on the fake MIDI backend (ADR 0043 amendment
//! 2026-12-07 (2), item 8, 1f: Integration), continued: when the followed port counts as followed,
//! which port a message came from, what a followed Stop cancels, duplicate filtering against fresh
//! state, the Reset and Resume kinds of a pending Stop, and session replacement. Time is the
//! stepped rig of [`super::app_sync_tests`]; a batch that must reach the feed in one dispatch, or
//! an admission that must drain a receipt the audio block left, is handed over directly.
use super::app_follow_tests::{START, STOP, following, offered, send, start_by_source, stopped};
use super::app_sync_tests::{Rig, port_json_of};
use super::*;
use crate::host::lifecycle::{AfterStop, ParkEnd, TransportPhase};
use serde_json::json;
use transit_midi_io::fake::Fake;

const MMC_PLAY: [u8; 6] = [0xf0, 0x7f, 0x7f, 0x06, 0x02, 0xf7];

fn player(r: &Rig) -> &transit_playback::Player {
    r.app.player.as_ref().unwrap()
}

fn view(r: &Rig) -> follow::FollowView {
    r.app.follow_view(&r.app.sync_world())
}

/// `sixteenths` of a Song Position as samples on the current session's map.
fn spp_at(r: &Rig, sixteenths: i64) -> i64 {
    let s = r.app.engine.session();
    s.tempo.tick_to_samples(240 * sixteenths, s.sample_rate)
}

fn reset() -> TransportPhase {
    TransportPhase::StopPending { then: AfterStop::Reset }
}

/// Following is reported only once the ingress worker judges the followed port by its current
/// configuration (item 3, rules 2 and 6: `pending` until following has started). The followed
/// device's Transport buttons are switched on while the worker holds a pass that took its queued
/// updates and has not scanned yet: the port opens and its enabling configuration is queued, but
/// that scan would consume the device's Start without forwarding it, so the source stays
/// `pending` and `blocked` until the worker has applied it; then a single Start starts transit.
#[test]
fn following_starts_only_once_the_ingress_worker_has_the_ports_configuration() {
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let mut r = Rig::new(fake, "sync-follow-ready");
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    r.app.ui.midi_transport.entry("Drum".into()).or_default().transport_buttons = false;
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport"})).unwrap();
    r.until("following, its messages ignored", |r| {
        let v = view(r);
        v.state == "following" && v.route == Some("ignored")
    });
    player(&r).hold_midi_ingress_scan_for_test(true);
    r.until("the ingress worker held before its scan", |r| player(r).midi_ingress_scan_held_for_test());
    r.app.ui.midi_transport.get_mut("Drum").unwrap().transport_buttons = true;
    // The port opens (its buttons are enabled) while the worker is held.
    r.until("the source's port is open", |r| player(r).midi_status().is_ok_and(|s| s.open_input_ports.contains(&drum)));
    r.steps(2);
    let v = view(&r);
    assert_eq!((v.state, v.route), ("pending", Some("blocked")), "not following before the ingress worker has the port's configuration");
    player(&r).hold_midi_ingress_scan_for_test(false);
    r.until("following once the worker has the configuration", |r| {
        let v = view(r);
        v.state == "following" && v.route == Some("follow")
    });
    start_by_source(&mut r, &drum, "one Start plays");
    assert_eq!(r.app.retained(), 0, "the source's Start: bar 1");
}

/// Ports are told apart by identity, not name (item 3, rule 2's routes): with two inputs of one
/// name, following the first leaves the second's transport buttons on the button path (its Stop
/// stops transit), and the first's Start is still the source's.
#[test]
fn another_port_with_the_source_devices_name_keeps_its_transport_buttons() {
    let fake = Fake::default();
    let first = fake.add_input("Controller");
    let second = fake.add_input("Controller");
    let mut r = Rig::new(fake, "sync-follow-same-name");
    r.until("both inputs are enumerated", |r| r.app.sync_world().inputs.iter().filter(|p| p.name == "Controller").count() == 2);
    r.run("midi.sync_input", json!({"port": port_json_of(&first), "mode": "transport"})).unwrap();
    r.until("the first is followed", |r| view(r).state == "following");
    r.run("transport.locate", json!({"at": 96_000})).unwrap();
    r.steps(2);
    start_by_source(&mut r, &first, "the first's Start plays");
    assert_eq!(r.app.retained(), 0, "the source's Start plays from bar 1, not the cursor");
    r.steps(4);
    send(&r, &second, &[STOP]);
    r.until("stopped by the second port's Stop button", stopped);
}

/// A missing stored source of another backend whose name a current input shares: the current
/// input is not the source, so its Start is a transport button (plays from the cursor), not
/// discarded as the source's.
#[test]
fn a_current_input_sharing_a_missing_sources_name_keeps_its_transport_buttons() {
    let fake = Fake::default();
    let keys = fake.add_input("Controller");
    let mut r = Rig::new(fake, "sync-follow-other-backend");
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Controller"));
    r.app.ui.midi_sync = serde_json::from_value(json!({
        "inputs": [{"port": {"backend": "jack", "name": "Controller"}, "mode": "transport"}],
        "following": "transport",
    }))
    .unwrap();
    r.steps(3);
    assert_eq!(view(&r).state, "missing", "the stored source is another backend's: not connected");
    r.run("transport.locate", json!({"at": 48_000})).unwrap();
    r.steps(2);
    send(&r, &keys, &[START]);
    r.until("the current input's Start played", |r| r.app.is_playing());
    assert_eq!(r.app.retained(), 48_000, "a transport button plays from the cursor");
}

/// A followed Stop cancels the button messages queued behind a pending Stop (record section 2,
/// amended 2026-12-05: its ingress cancellation before receipt delivery), as an ordinary Stop does:
/// an MMC Play that waited behind Park never runs after the source's Stop.
#[test]
fn a_followed_stop_cancels_the_button_starts_queued_behind_a_pending_stop() {
    let (mut r, drum) = following("sync-follow-stop-queue");
    start_by_source(&mut r, &drum, "playing");
    r.until("playing, applied", |r| r.app.lifecycle.phase == TransportPhase::Playing);
    player(&r).hold_frontiers(true).unwrap();
    r.run("transport.stop", json!({})).unwrap();
    assert_eq!(r.app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } });
    r.app.dispatch_midi_buttons(vec![offered(&r, 100, &MMC_PLAY)]);
    assert_eq!(r.app.midi_transport.waiting.len(), 1, "the MMC Play waits behind the pending Stop");
    r.app.dispatch_midi_buttons(vec![offered(&r, 101, &[STOP])]);
    assert!(r.app.midi_transport.waiting.is_empty(), "the source's Stop canceled what waited before it");
    player(&r).hold_frontiers(false).unwrap();
    r.until("stopped", stopped);
    r.steps(8);
    assert!(stopped(&mut r), "the older MMC Play never restarted transit");
}

/// Duplicate filtering judges fresh state (record section 2, pending-locate equivalence): Locate
/// A applied by the audio and advanced past, its receipt not yet drained, then the source's Song
/// Position A: the admission drains first (the intention is retired), so transit returns to A.
#[test]
fn a_song_position_returning_to_an_applied_locate_is_not_a_duplicate() {
    let (mut r, drum) = following("sync-follow-dedup-fresh");
    start_by_source(&mut r, &drum, "playing");
    r.until("playing, applied", |r| r.app.lifecycle.phase == TransportPhase::Playing);
    r.steps(4);
    let a = spp_at(&r, 4);
    r.run("transport.locate", json!({"at": a})).unwrap();
    let before = r.app.lifecycle.requests.locates().to_vec();
    assert!(before.iter().any(|(_, at)| *at == a), "Locate A is pending: {before:?}");
    // The audio applies it and plays on; no host step drains its receipt.
    for _ in 0..3 {
        player(&r).step_device_free();
    }
    r.app.dispatch_midi_buttons(vec![offered(&r, 100, &[0xf2, 4, 0])]);
    let after = r.app.lifecycle.requests.locates().to_vec();
    assert!(after.iter().any(|(s, at)| *at == a && !before.contains(&(*s, *at))), "a new Locate to A: before {before:?}, after {after:?}");
}

/// The current-position branch judges the refreshed position: playing with nothing pending, the
/// position published at the last refresh is A while the audio has moved on; the source's Song
/// Position A locates (the admission refreshes before it compares).
#[test]
fn a_song_position_is_compared_with_the_refreshed_position() {
    let (mut r, drum) = following("sync-follow-dedup-position");
    start_by_source(&mut r, &drum, "playing");
    r.until("playing, nothing pending", |r| r.app.lifecycle.phase == TransportPhase::Playing && r.app.lifecycle.requests.locates().is_empty());
    r.steps(4);
    let a = spp_at(&r, 4);
    for _ in 0..3 {
        player(&r).step_device_free();
    }
    // What the last refresh published (stale now: the audio has moved past it).
    r.app.engine.transport.position = a;
    assert_ne!(player(&r).position(), a);
    r.app.dispatch_midi_buttons(vec![offered(&r, 100, &[0xf2, 4, 0])]);
    assert!(r.app.lifecycle.requests.locates().iter().any(|(_, at)| *at == a), "located to A: {:?}", r.app.lifecycle.requests.locates());
}

/// A source Stop in Reset re-sends Stop (record section 2, "selected-source Stop while a Stop is
/// pending"; ADR 0062 C5/STz), and that required Stop is executed exactly once even when the
/// receipt delivery of the same admission would complete the Reset: (1) the Reset's Stop still
/// tracked: a second Stop is submitted and Reset remains; (2) the Reset's Stop applied by the audio
/// but its receipt not drained: the source's Stop is still submitted, so Reset waits for it.
#[test]
fn a_source_stop_in_reset_resends_stop_even_when_the_same_admission_completes_the_reset() {
    for applied in [false, true] {
        let (mut r, _drum) = following(if applied { "sync-follow-reset-applied" } else { "sync-follow-reset-tracked" });
        r.run("session.new", json!({})).unwrap();
        assert_eq!(r.app.lifecycle.phase, reset(), "applied {applied}");
        assert_eq!(r.app.lifecycle.requests.tracked().stops, 1, "applied {applied}: the Reset's Stop");
        if applied {
            // The audio applies the Reset's Stop; its receipt waits for the next admission.
            player(&r).step_device_free();
        }
        r.app.dispatch_midi_buttons(vec![offered(&r, 1, &[STOP])]);
        assert_eq!(r.app.lifecycle.phase, reset(), "applied {applied}: Reset remains, waiting for the re-sent Stop");
        let want = if applied { 1 } else { 2 };
        assert_eq!(r.app.lifecycle.requests.tracked().stops, want, "applied {applied}: the source's Stop was submitted once");
        r.until("the Reset completes", |r| r.app.lifecycle.phase == TransportPhase::Stopped);
        assert!(!r.app.is_playing());
    }
}

/// A source Stop in Resume (a take-safe locate while recording; record section 2): the restart
/// and the deferred commands are canceled, Park with `end` AtCursor takes over with a new Stop,
/// and the transport ends stopped with nothing recording.
#[test]
fn a_source_stop_in_resume_parks_at_the_cursor_and_cancels_the_restart() {
    let (mut r, _drum) = following("sync-follow-resume");
    let t = r.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    r.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    r.run("transport.record", json!({})).unwrap();
    r.until("recording", |r| matches!(r.app.lifecycle.phase, TransportPhase::Recording { .. }));
    r.steps(4);
    player(&r).hold_frontiers(true).unwrap();
    r.run("transport.locate", json!({"at": 96_000})).unwrap();
    assert_eq!(r.app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Resume(96_000) });
    assert_eq!(r.run("transport.play", json!({})).unwrap()["transport"], "deferred");
    let stops = r.app.lifecycle.requests.tracked().stops;
    r.app.dispatch_midi_buttons(vec![offered(&r, 100, &[STOP])]);
    assert_eq!(r.app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } });
    assert!(r.app.lifecycle.deferred.is_empty(), "the deferred Play is canceled");
    assert_eq!(r.app.lifecycle.requests.tracked().stops, stops + 1, "a new Stop, the earlier one still tracked");
    player(&r).hold_frontiers(false).unwrap();
    r.until("stopped", stopped);
    r.steps(8);
    assert!(stopped(&mut r) && !r.app.record_engaged() && !r.app.engine.transport.recording, "no restart, nothing recording");
}

/// Session replacement with the Player retained, following on and off (item 3, rule 10): the old
/// session's queued input is rejected (a Start the device offered before the replacement, taken
/// only after the Reset completed, starts nothing on either path), no stored value changes, no new
/// guard revision is taken, and the state and routes stay as they were; a fresh message after the
/// replacement acts as usual.
#[test]
fn a_session_replacement_rejects_the_old_sessions_queued_input() {
    for follow in [true, false] {
        let (mut r, drum) = following(if follow { "sync-follow-replace-on" } else { "sync-follow-replace-off" });
        if !follow {
            r.run("midi.sync_follow", json!({"value": false})).unwrap();
            r.until("not followed, its route settled", |r| {
                let v = view(r);
                v.state == "off" && v.route == Some("buttons")
            });
        }
        let (state, route) = (view(&r).state, view(&r).route);
        let stored = serde_json::to_value(&r.app.ui.midi_sync).unwrap();
        let revision = player(&r).midi_guard_view().unwrap().revision;
        // Offered before the replacement; no host step takes it before the Reset completes.
        send(&r, &drum, &[START]);
        r.run("session.new", json!({})).unwrap();
        assert_eq!(r.app.lifecycle.phase, reset(), "follow {follow}");
        player(&r).step_device_free();
        let _ = r.app.admit(crate::host::Cause::Stop);
        assert_eq!(r.app.lifecycle.phase, TransportPhase::Stopped, "follow {follow}: the Reset completed");
        // A fresh Song Position after the replacement: once it acts, the older Start was taken too.
        send(&r, &drum, &[0xf2, 16, 0]);
        let bar2 = spp_at(&r, 16);
        r.until("the fresh Song Position acted", |r| r.app.retained() == bar2);
        r.steps(4);
        assert!(stopped(&mut r), "follow {follow}: the old session's Start started nothing");
        assert_eq!((view(&r).state, view(&r).route), (state, route), "follow {follow}: state and route unchanged");
        assert_eq!(serde_json::to_value(&r.app.ui.midi_sync).unwrap(), stored, "follow {follow}: no stored value changed");
        assert_eq!(player(&r).midi_guard_view().unwrap().revision, revision, "follow {follow}: no new guard revision");
    }
}
