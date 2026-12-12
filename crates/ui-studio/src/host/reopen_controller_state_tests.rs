//! ADR 0069 section 4.3, S1, through whole Players: an audio device reopen carries the live
//! controller table with the MIDI inputs it carries (#760). The device-free Player (the stepped
//! fake audio device) with the fake MIDI backend: real ingress, the audio thread's own table, the
//! old Player's drop handing its table over, and the replacement seeding it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;
use transit_model::{ChannelFormat, Insert, MidiInput, MidiPort, Session, TrackId, TrackKind};
use transit_playback::Player;

/// One service of the Player and one device-free block, a little apart in real time so the MIDI
/// threads can run.
fn serve(p: &Player) {
    p.service().unwrap();
    p.step_device_free();
    std::thread::sleep(Duration::from_millis(2));
}

/// Serves until `ready`: success requires the named state; the bound only ends a hung wait.
fn until(p: &Player, what: &str, ready: impl Fn(&Player) -> bool) {
    // timing: stall-bound the MIDI device thread and ingress worker are real threads the state comes from; 30 s is a give-up
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready(p) {
        assert!(Instant::now() < deadline, "did not reach: {what}");
        serve(p);
    }
}

fn selected(key: &PortKey) -> MidiInput {
    MidiInput {
        port: MidiPort::Device { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() },
        channel: None,
    }
}

/// A session with two armed instrument tracks, one on each of `a` and `b`.
fn session(a: &PortKey, b: &PortKey) -> (Arc<Session>, TrackId, TrackId) {
    let mut s = Session::default();
    let mut add = |key: &PortKey| {
        let id = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        let track = s.track_mut(id).unwrap();
        track.instrument = Some(Insert::new("macro_oscillator"));
        track.mixer.record_arm = true;
        track.midi_input = selected(key);
        id
    };
    let (ta, tb) = (add(a), add(b));
    (Arc::new(s), ta, tb)
}

fn open(session: Arc<Session>, fake: &Fake) -> Player {
    let mut player = Player::prepare_device_free(session).unwrap();
    player.enable_midi_for_test(fake.io());
    player
}

/// Sustain held on input A and on input B; the audio device reopens, carrying A (same identity)
/// while B is unplugged and plugged in again in between (not carried: a new identity). A take on
/// both tracks after the reopen: A's track has the pedal in its snapshot, B's has nothing. Base:
/// the replacement started with an empty table (both empty). Controls: the seed dropped in
/// `Player::adopt_midi_inputs`; the old Player's drop not filling the slot.
#[test]
fn a_device_reopen_keeps_the_held_pedal_of_a_carried_input_and_drops_one_not_carried() {
    let fake = Fake::default();
    let a = fake.add_input("Keys A");
    let b = fake.add_input("Keys B");
    let (s, ta, _) = session(&a, &b);
    let old = open(s, &fake);
    until(&old, "both inputs open and routed", |p| p.midi_status().is_ok_and(|s| s.open_inputs == 2 && s.routes == 2));
    let decided = old.midi_capture_decided();
    assert!(fake.input_port(&a).unwrap().deliver(0, &[0xB0, 64, 127]));
    assert!(fake.input_port(&b).unwrap().deliver(0, &[0xB0, 64, 127]));
    until(&old, "the audio thread saw both pedals", |p| p.midi_capture_decided() >= decided + 2);

    // The reopen: the inputs taken, the old Player dropped (its table goes to the slot), B pulled
    // out and plugged in again meanwhile, then the replacement adopts what was carried.
    let inputs = old.take_midi_inputs().expect("the old Player had MIDI");
    drop(old);
    fake.remove_input(&b);
    let b2 = fake.add_input("Keys B again");
    let (s2, ta2, tb2) = session(&a, &b2);
    assert_eq!(ta2, ta);
    let new = open(s2, &fake);
    new.adopt_midi_inputs(inputs);
    // The replacement's audio thread adopts its plan before the first service routes MIDI: a
    // service before the instrument bindings exist closes the carried inputs for want of a route
    // and opens them again under new identities, losing their held state (a #760 defect, found
    // here and reported, not fixed in this test).
    new.step_device_free();
    new.step_device_free();
    until(&new, "both inputs open and routed after the reopen", |p| p.midi_status().is_ok_and(|s| s.open_inputs == 2 && s.routes == 2));

    new.prepare_midi_recording(vec![ta2, tb2], None).unwrap();
    new.record_midi_with_count_in(Some(0), None, None, None).unwrap();
    until(&new, "the pass latched", |p| p.midi_recording_latch().is_some());
    serve(&new);
    let take = new.midi_recording_snapshot().unwrap();
    let pedal = |t: TrackId| {
        take.snapshot
            .iter()
            .filter(|e| e.track == t && matches!(e.message, transit_mix::Message::Control { cc: 64, .. }))
            .map(|e| e.message)
            .collect::<Vec<_>>()
    };
    assert_eq!(pedal(ta2), vec![transit_mix::Message::Control { cc: 64, value: 127 }], "the carried input's held pedal: {:?}", take.snapshot);
    assert!(pedal(tb2).is_empty(), "the input not carried has nothing: {:?}", take.snapshot);
}
