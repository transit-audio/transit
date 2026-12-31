#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Input following and the transport buttons through the real Player on the fake MIDI backend,
//! continued: what judges a message on its way to control (control's buttons flag, read by the
//! input callback and the ingress worker for every message), the ingress cutoff of a followed Stop
//! (record section 2, amended 2026-12-05), and a button Locate judged against fresh state. The
//! ingress worker's scan is held with its test hook to open each window deterministically.
use super::app_follow_tests::{START, STOP, following, offered, send, start_by_source, stopped};
use super::app_sync_tests::{Rig, port_json_of};
use super::*;
use crate::host::lifecycle::{AfterStop, ParkEnd, TransportPhase};
use serde_json::json;
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;

const MMC_PLAY: [u8; 6] = [0xf0, 0x7f, 0x7f, 0x06, 0x02, 0xf7];

fn player(r: &Rig) -> &transit_playback::Player {
    r.app.player.as_ref().unwrap()
}

fn view(r: &Rig) -> follow::FollowView {
    r.app.follow_view(&r.app.sync_world())
}

fn open(r: &Rig, key: &PortKey) -> bool {
    player(r).midi_status().is_ok_and(|s| s.open_input_ports.contains(key))
}

/// `Drum` followed and `Keys` on the button path, both open.
fn two(name: &str) -> (Rig, PortKey, PortKey) {
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let keys = fake.add_input("Keys");
    let mut r = Rig::new(fake, name);
    r.until("the inputs are enumerated", |r| r.app.sync_world().inputs.len() == 2);
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport"})).unwrap();
    r.until("following", |r| view(r).state == "following");
    r.until("both ports open", |r| open(r, &keys) && player(r).midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    r.steps(4);
    r.until_session_plays();
    (r, drum, keys)
}

/// The followed device's Transport buttons switched on while the ingress worker holds a pass that
/// took its queued updates before the switch: transit reports following at once, and the one Start
/// the device sends then starts transit (the held pass judges it by control's flag, not by the
/// configuration it took).
#[test]
fn following_shows_at_once_and_one_start_plays_while_the_ingress_worker_holds_a_stale_pass() {
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let mut r = Rig::new(fake, "sync-follow-stale-pass");
    // The MIDI Monitor keeps the port open while its buttons are off (the stepped rig draws no
    // window, so the Player's monitor is switched on directly).
    player(&r).set_midi_monitor(true, false);
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    r.app.ui.midi_transport.entry("Drum".into()).or_default().transport_buttons = false;
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport"})).unwrap();
    r.until("following, its messages ignored, the port open", |r| {
        let v = view(r);
        v.state == "following" && v.route == Some("ignored") && open(r, &drum)
    });
    r.steps(4);
    player(&r).hold_midi_ingress_scan_for_test(true);
    r.until("the ingress worker held before its scan", |r| player(r).midi_ingress_scan_held_for_test());
    // The settings checkbox's change, as the settings hand it over in the frame that draws it.
    r.app.ui.midi_transport.get_mut("Drum").unwrap().transport_buttons = true;
    r.app.midi_transport_prefs_changed();
    r.until("following while the worker is held", |r| {
        let v = view(r);
        v.state == "following" && v.route == Some("follow")
    });
    send(&r, &drum, &[START]);
    player(&r).hold_midi_ingress_scan_for_test(false);
    r.until("the one Start plays", |r| r.app.is_playing());
    assert_eq!(r.app.retained(), 0, "the source's Start: bar 1");
}

/// The button path (item 5 of the round): a port's Transport buttons switched on in the settings
/// while the ingress worker holds a pass that took its queued updates before the switch, and the
/// device's Start sent right after the frame that drew the switch on (no host step between): one
/// Start plays, from the cursor.
#[test]
fn a_button_start_sent_right_after_the_switch_shows_on_plays() {
    let fake = Fake::default();
    let keys = fake.add_input("Keys");
    let mut r = Rig::new(fake, "sync-buttons-switched-on");
    player(&r).set_midi_monitor(true, false);
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Keys"));
    r.app.ui.midi_transport.entry("Keys".into()).or_default().transport_buttons = false;
    r.app.midi_transport_prefs_changed();
    r.until("the port open", |r| open(r, &keys));
    r.steps(4);
    r.run("transport.locate", json!({"at": 48_000})).unwrap();
    r.steps(2);
    player(&r).hold_midi_ingress_scan_for_test(true);
    r.until("the ingress worker held before its scan", |r| player(r).midi_ingress_scan_held_for_test());
    r.app.ui.midi_transport.get_mut("Keys").unwrap().transport_buttons = true;
    r.app.midi_transport_prefs_changed();
    send(&r, &keys, &[START]);
    player(&r).hold_midi_ingress_scan_for_test(false);
    r.until("the one Start plays", |r| r.app.is_playing());
    assert_eq!(r.app.retained(), 48_000, "a transport button plays from the cursor");
}

/// A followed Stop takes the ingress cutoff before receipt delivery (record section 2, amended
/// 2026-12-05; ruling 4 of 2026-12-06): an MMC Play another input offered before the source's Stop
/// was admitted, still in ingress at the admission (the worker holds its scan), never restarts
/// transit after the Stop.
#[test]
fn a_followed_stop_cuts_off_a_button_start_another_input_offered_before_its_admission() {
    let (mut r, drum, keys) = two("sync-follow-stop-cutoff");
    start_by_source(&mut r, &drum, "playing");
    r.until("playing, applied", |r| r.app.lifecycle.phase == TransportPhase::Playing);
    r.steps(4);
    player(&r).hold_frontiers(true).unwrap();
    r.run("transport.stop", json!({})).unwrap();
    assert_eq!(r.app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } });
    player(&r).hold_midi_ingress_scan_for_test(true);
    r.until("the ingress worker held before its scan", |r| player(r).midi_ingress_scan_held_for_test());
    send(&r, &keys, &MMC_PLAY);
    r.app.dispatch_midi_buttons(vec![offered(&r, 100, &[STOP])]);
    player(&r).hold_midi_ingress_scan_for_test(false);
    player(&r).hold_frontiers(false).unwrap();
    r.until("stopped", stopped);
    r.steps(12);
    assert!(stopped(&mut r), "the MMC Play offered before the source's Stop never restarted transit");
}

/// The button path's duplicate filtering judges fresh state: Locate A applied by the audio and
/// advanced past, its receipt not yet drained, then an MMC Locate to A (a local control, also on
/// the followed device): the dispatch drains first, so transit returns to A.
#[test]
fn a_button_locate_returning_to_an_applied_locate_is_not_a_duplicate() {
    let (mut r, drum) = following("sync-follow-button-locate");
    start_by_source(&mut r, &drum, "playing");
    r.until("playing, applied", |r| r.app.lifecycle.phase == TransportPhase::Playing);
    r.steps(4);
    let mmc_locate = [0xf0, 0x7f, 0x7f, 0x06, 0x44, 0x06, 0x01, 0, 0, 2, 0, 0, 0xf7];
    let Some(crate::midi_transport::Action::Locate(a)) = crate::midi_transport::decode(&mmc_locate, 0, r.app.engine.session()) else {
        panic!("an MMC Locate")
    };
    r.run("transport.locate", json!({"at": a})).unwrap();
    let before = r.app.lifecycle.requests.locates().to_vec();
    assert!(before.iter().any(|(_, at)| *at == a), "Locate A is pending: {before:?}");
    for _ in 0..3 {
        player(&r).step_device_free();
    }
    r.app.dispatch_midi_buttons(vec![offered(&r, 100, &mmc_locate)]);
    let after = r.app.lifecycle.requests.locates().to_vec();
    assert!(after.iter().any(|(s, at)| *at == a && !before.contains(&(*s, *at))), "a new Locate to A: before {before:?}, after {after:?}");
}
