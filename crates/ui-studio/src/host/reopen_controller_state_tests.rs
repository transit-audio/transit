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
/// `Player::adopt_midi_inputs`; the old Player's drop not filling the slot; a carried input closed
/// for want of a route while its bindings are pending (a new identity, the pedal lost).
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
    // `serve` services before it steps the device: the first service runs before the replacement's
    // audio thread has adopted its plan, while the instrument bindings are still pending.
    until(&new, "both inputs open and routed after the reopen", |p| p.midi_status().is_ok_and(|s| s.open_inputs == 2 && s.routes == 2));

    new.begin_midi_capture(&[ta2, tb2]).unwrap();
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

/// A carried input whose selecting track has no instrument stays open across the reopen and after
/// the plan is in: input ownership follows the track's selection, not its instrument (#760, ruled
/// 2026-12-12; this test asserted until then that such an input closes once the plan is adopted).
/// It closes when its last consumer goes: the track disarmed. Controls: no capture-only route for
/// a track without an instrument binding (C closes once the plan is in); a disarmed track still
/// routed (C never closes).
#[test]
fn a_carried_input_whose_track_has_no_instrument_stays_open_until_its_last_consumer_goes() {
    let fake = Fake::default();
    let a = fake.add_input("Keys A");
    let c = fake.add_input("Keys C");
    let (s, _, _) = session(&a, &c);
    let old = open(s, &fake);
    until(&old, "both inputs open and routed", |p| p.midi_status().is_ok_and(|s| s.open_inputs == 2 && s.routes == 2));
    let inputs = old.take_midi_inputs().expect("the old Player had MIDI");
    drop(old);
    // After the reopen C's track has no instrument.
    let (s2, _, tc) = session(&a, &c);
    let mut s2 = Arc::unwrap_or_clone(s2);
    let track = s2.track_mut(tc).unwrap();
    track.kind = TrackKind::Midi;
    track.instrument = None;
    let requested = Arc::new(s2.clone());
    let new = open(Arc::clone(&requested), &fake);
    new.adopt_midi_inputs(inputs);
    new.service().unwrap();
    assert_eq!(new.midi_status().unwrap().open_inputs, 2, "both carried inputs stay open from the first service");
    until(&new, "the plan adopted and both inputs routed", |p| p.plays(&requested) && p.midi_status().is_ok_and(|s| s.routes == 2));
    for _ in 0..8 {
        serve(&new);
    }
    assert_eq!(new.midi_status().unwrap().open_inputs, 2, "C stays open: its track still selects it");
    s2.track_mut(tc).unwrap().mixer.record_arm = false;
    new.update_session(Arc::new(s2)).unwrap();
    until(&new, "C closed with its last consumer", |p| p.midi_status().is_ok_and(|s| s.open_inputs == 1 && s.routes == 1));
}

// ---- #760: input ownership follows the track's selection, the instrument only delivery ----

/// A session with one armed track on `selection`: `instrument` None makes it a MIDI track with no
/// instrument.
fn one_track(selection: MidiInput, instrument: Option<&str>) -> (Arc<Session>, TrackId) {
    let mut s = Session::default();
    let kind = if instrument.is_some() { TrackKind::Instrument } else { TrackKind::Midi };
    let id = s.add_track(kind, ChannelFormat::Stereo, None);
    let track = s.track_mut(id).unwrap();
    track.instrument = instrument.map(Insert::new);
    track.mixer.record_arm = true;
    track.midi_input = selection;
    (Arc::new(s), id)
}

/// Records on `t` while `play` sends messages through the port: the take's events and snapshot.
fn take_of(p: &Player, t: TrackId, play: impl FnOnce()) -> transit_playback::MidiTake {
    p.begin_midi_capture(&[t]).unwrap();
    p.prepare_midi_recording(vec![t], None).unwrap();
    p.record_midi_with_count_in(Some(0), None, None, None).unwrap();
    until(p, "the pass latched", |p| p.midi_recording_latch().is_some());
    play();
    until(p, "the played messages captured", |p| p.midi_recording_snapshot().is_some_and(|take| take.events.len() >= 3));
    p.midi_recording_snapshot().unwrap()
}

/// An armed track with no instrument records what is played, silently (both reference DAWs record
/// MIDI on an armed MIDI track whatever its instrument). Its input is open and routed, capture
/// only. Control: no capture-only route (the input never opens).
#[test]
fn an_armed_track_with_no_instrument_records_the_notes_and_controllers_played() {
    let fake = Fake::default();
    let a = fake.add_input("Keys A");
    let (s, t) = one_track(selected(&a), None);
    let p = open(s, &fake);
    until(&p, "the input open and routed for capture", |p| p.midi_status().is_ok_and(|s| s.open_inputs == 1 && s.routes == 1));
    let port = fake.input_port(&a).unwrap();
    let take = take_of(&p, t, || {
        assert!(port.deliver(0, &[0xB0, 1, 33]));
        assert!(port.deliver(0, &[0x90, 60, 100]));
        assert!(port.deliver(0, &[0x80, 60, 0]));
    });
    let messages: Vec<_> = take.events.iter().filter(|e| e.track == t).map(|e| e.message).collect();
    assert!(messages.contains(&transit_mix::Message::Control { cc: 1, value: 33 }), "{messages:?}");
    assert!(messages.iter().any(|m| matches!(m, transit_mix::Message::NoteOn { key: 60, .. })), "{messages:?}");
}

/// A track whose instrument failed (an instrument that cannot be made) records likewise, and a
/// pedal pressed and released while it has no instrument is current in the take's snapshot:
/// released, not left held. Control: no capture-only route (no snapshot entry, no events).
#[test]
fn a_track_whose_instrument_failed_records_and_its_snapshot_sees_a_pedal_released_meanwhile() {
    let fake = Fake::default();
    let a = fake.add_input("Keys A");
    let (s, t) = one_track(selected(&a), Some("no_such_instrument"));
    let p = open(s, &fake);
    until(&p, "the input open and routed for capture", |p| p.midi_status().is_ok_and(|s| s.open_inputs == 1 && s.routes == 1));
    let port = fake.input_port(&a).unwrap();
    let decided = p.midi_capture_decided();
    assert!(port.deliver(0, &[0xB0, 64, 127]));
    assert!(port.deliver(0, &[0xB0, 64, 0]));
    until(&p, "the audio thread saw the pedal down and up", |p| p.midi_capture_decided() >= decided + 2);
    let take = take_of(&p, t, || {
        assert!(port.deliver(0, &[0xB0, 1, 33]));
        assert!(port.deliver(0, &[0x90, 60, 100]));
        assert!(port.deliver(0, &[0x80, 60, 0]));
    });
    let pedal: Vec<_> = take
        .snapshot
        .iter()
        .filter(|e| e.track == t && matches!(e.message, transit_mix::Message::Control { cc: 64, .. }))
        .map(|e| e.message)
        .collect();
    assert_eq!(pedal, vec![transit_mix::Message::Control { cc: 64, value: 0 }], "released, as the musician left it");
    assert!(take.events.iter().any(|e| matches!(e.message, transit_mix::Message::NoteOn { key: 60, .. })));
}

/// "All inputs" on an armed track with no instrument holds every present input port (an exclusive
/// driver keeps other programs off them while the track is armed); a port unplugged closes and,
/// plugged in again, opens. Control: no capture-only route (no port opens).
#[test]
fn all_inputs_on_an_armed_track_with_no_instrument_holds_every_present_port() {
    let fake = Fake::default();
    let keys: Vec<PortKey> = ["Keys A", "Keys B", "Keys C"].iter().map(|n| fake.add_input(n)).collect();
    let (s, _) = one_track(MidiInput { port: MidiPort::All, channel: None }, None);
    let p = open(s, &fake);
    until(&p, "every present port open and routed", |p| p.midi_status().is_ok_and(|s| s.open_inputs == 3 && s.routes == 3));
    fake.remove_input(&keys[1]);
    until(&p, "the unplugged port closed", |p| p.midi_status().is_ok_and(|s| s.open_inputs == 2 && s.routes == 2));
    fake.add_input("Keys B");
    until(&p, "the port plugged in again opened", |p| p.midi_status().is_ok_and(|s| s.open_inputs == 3 && s.routes == 3));
}

/// Swapping the instrument of an armed track keeps its input open under the same identity (the
/// port is opened once and never closed and opened again), and a track without an instrument given
/// one keeps its input too.
/// Control: no capture-only route (the track with no instrument has no open input before the
/// swap).
#[test]
fn swapping_or_adding_an_instrument_keeps_the_input_open_under_the_same_identity() {
    let fake = Fake::default();
    let a = fake.add_input("Keys A");
    let (s, t) = one_track(selected(&a), None);
    let p = open(Arc::clone(&s), &fake);
    until(&p, "the input open for capture", |p| p.midi_status().is_ok_and(|s| s.open_inputs == 1 && s.routes == 1));
    let port = fake.input_port(&a).unwrap();
    let open_after_a_probe = |p: &Player| {
        let decided = p.midi_capture_decided();
        assert!(port.deliver(0, &[0xB0, 1, 10]));
        until(p, "the probe reached the audio thread", |p| p.midi_capture_decided() > decided);
        p.midi_status().unwrap().open_inputs
    };
    assert_eq!(open_after_a_probe(&p), 1);
    let mut next = Arc::unwrap_or_clone(s);
    for instrument in ["macro_oscillator", "sampler"] {
        let track = next.track_mut(t).unwrap();
        track.kind = TrackKind::Instrument;
        track.instrument = Some(Insert::new(instrument));
        let requested = Arc::new(next.clone());
        p.update_session(Arc::clone(&requested)).unwrap();
        // Every service on the way: the input never closes.
        // timing: stall-bound the plan is adopted by the stepped audio side and made by the plug-in host thread; success requires the new plan playing, 30 s is a give-up
        let deadline = Instant::now() + Duration::from_secs(30);
        while !p.plays(&requested) {
            assert!(Instant::now() < deadline, "the plan with {instrument} never played");
            serve(&p);
            assert_eq!(p.midi_status().unwrap().open_inputs, 1, "the input stayed open while {instrument} came in");
        }
        assert_eq!(open_after_a_probe(&p), 1, "{instrument}");
    }
    assert_eq!(fake.input_opens(&a), 1, "opened once, never closed and opened again");
}
