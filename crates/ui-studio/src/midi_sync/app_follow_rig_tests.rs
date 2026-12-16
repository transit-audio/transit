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
    if !transit_model::midi_sync::CLOCK_FOLLOW_AVAILABLE {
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
