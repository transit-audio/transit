#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Clock follow rig builds (#733 slice 1, checkpoint 1b; `transit-model/clock-follow-rig`): under
//! Transport and Clock the audio callback is the one authority over the followed master's Start and
//! Stop. ESCAPED DEFECT (rig run 3, 2026-12-16; class: two authorities over one transport): the
//! host path also admitted the source's Start and Stop, and its Stop, delivered a UI frame or more
//! late, stopped a later start the callback had made from the received unit. In every other build
//! Transport and Clock cannot be chosen, and this test checks nothing (it says so); run it with
//! `cargo test -p transit-ui-studio --features transit-model/clock-follow-rig app_follow_rig`.
use super::app_follow_tests::{START, STOP, offered};
use super::app_sync_tests::{Rig, port_json_of};
use crate::host::lifecycle::SourceMessage;
use serde_json::json;
use transit_midi_io::fake::Fake;

#[test]
fn under_transport_and_clock_the_host_path_admits_none_of_the_sources_transport() {
    if !transit_model::midi_sync::RIG_BUILD {
        eprintln!("not a rig build: Transport and Clock is refused; nothing to check");
        return;
    }
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let mut r = Rig::new(fake, "rig-follow-authority");
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    for (k, bytes) in [[START], [STOP], [START], [STOP]].iter().enumerate() {
        let event = offered(&r, 1 + k as u64, bytes);
        let generation = r.app.midi_sync.follow.generation;
        let message = if bytes[0] == START { SourceMessage::Start } else { SourceMessage::Stop };
        assert_eq!(r.app.admit_source_message(&event, message, generation), None, "message {k}: the host path admitted it");
        r.steps(2);
        assert!(!r.app.is_playing(), "message {k}: the host path moved the transport (no Clock was sent, so the callback cannot have)");
    }
}

/// ESCAPED DEFECT (rig run 5, 2026-12-16; class: the end-to-end tests drove the Player and the
/// callback without the app's per-frame host loop): a followed Start played for six blocks and was
/// then stopped while the master still ran. Here the real host frame loop runs beside the real
/// callback (device-free Player, fake port, real ingress worker) for hundreds of frames after a
/// followed Start: playback goes on, the host shows playing, and transit's own Stop still stops.
#[test]
fn a_followed_start_keeps_playing_through_the_host_frame_loop_and_a_local_stop_stops() {
    if !transit_model::midi_sync::RIG_BUILD {
        eprintln!("not a rig build: Transport and Clock is refused; nothing to check");
        return;
    }
    const CLOCK: u8 = 0xf8;
    let period = 60e9 / (24.0 * 120.0);
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let mut r = Rig::new(fake, "rig-follow-frame-loop");
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    // The device's Clocks on the callback's own timeline: stamps at the presentation of the frames
    // rendered so far, a Start after half a second of Clocks.
    let mut next = super::app_sync_tests::host(r.frames()) as f64;
    let mut clocks = 0u64;
    let mut started = None;
    let mut playing_steps = 0;
    for step in 0..900 {
        let now = super::app_sync_tests::host(r.frames()) as f64;
        while next <= now {
            if clocks == 24 && started.is_none() {
                assert!(r.fake.input_port(&drum).unwrap().deliver_at(0, next as u64 - 1_000_000, &[START]));
                started = Some(step);
            }
            assert!(r.fake.input_port(&drum).unwrap().deliver_at(0, next as u64, &[CLOCK]));
            clocks += 1;
            next += period;
        }
        r.step();
        std::thread::yield_now();
        if r.app.is_playing() {
            playing_steps += 1;
        } else if playing_steps > 0 {
            panic!("followed playback stopped at step {step} after {playing_steps} playing steps (status: {})", r.app.status);
        }
    }
    assert!(playing_steps > 600, "followed playback never ran steadily: {playing_steps} playing steps");
    assert!(r.app.lifecycle.phase == crate::host::lifecycle::TransportPhase::Playing, "the host does not show playing: {:?}", r.app.lifecycle.phase);
    // Transit's own Stop still stops.
    r.run("transport.stop", json!({})).unwrap();
    r.until("stopped by the local Stop", |r| !r.app.is_playing());
}
