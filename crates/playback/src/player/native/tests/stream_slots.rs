//! The live controller state's construction on the native MIDI layer (ADR 0069 section 4.3, S1):
//! the ingress worker gives each attached input a stream slot no other attached input holds, the
//! snapshot's routes name the worker's input identity, and an audio device reopen carries the
//! table with the inputs it carries (#760).
use super::*;

fn pedal() -> [u8; 3] {
    [0xB0, 64, 127]
}

/// Three inputs on three tracks: three distinct slots, each with its input's identity; the middle
/// input unplugged and another plugged in: the newcomer takes the freed slot under a new identity,
/// and the other two keep theirs. Control: `input.stream = 0` for every input in the pump.
#[test]
fn every_attached_input_has_a_stream_slot_of_its_own_and_a_freed_slot_is_reused_under_a_new_identity() {
    let fake = Fake::default();
    let keys: Vec<PortKey> = ["Keys A", "Keys B", "Keys C"].iter().map(|name| fake.add_input(name)).collect();
    let mut session = Session::default();
    for key in &keys {
        track(&mut session, selected(key, None));
    }
    let mut f = Fixture::new(session.clone(), fake.io());
    f.ready(3, 3);
    let streams = |f: &mut Fixture, keys: &[PortKey]| {
        for key in keys {
            assert!(fake.input_port(key).unwrap().deliver(0, &pedal()));
        }
        let mut seen: Vec<(u16, u64)> = f.packets(keys.len()).iter().map(|p| (p.stream.slot, p.stream.id)).collect();
        seen.sort_unstable();
        seen
    };
    let first = streams(&mut f, &keys);
    assert_eq!(first.iter().map(|(slot, _)| *slot).collect::<Vec<_>>(), [0, 1, 2], "{first:?}");
    let ids: Vec<u64> = first.iter().map(|(_, id)| *id).collect();
    let mut distinct = ids.clone();
    distinct.dedup();
    assert_eq!(distinct.len(), 3, "{first:?}");
    // Unplug the input in slot 1.
    let b = keys.iter().find(|key| {
        assert!(fake.input_port(key).unwrap().deliver(0, &pedal()));
        f.packets(1)[0].stream.slot == 1
    });
    let b = b.unwrap().clone();
    fake.remove_input(&b);
    f.ready(2, 2);
    let d = fake.add_input("Keys D");
    let on_b = session.tracks.iter().find(|t| t.midi_input == selected(&b, None)).unwrap().id;
    session.track_mut(on_b).unwrap().midi_input = selected(&d, None);
    f.owner.update_session(Arc::new(session)).unwrap();
    f.ready(3, 3);
    let others: Vec<PortKey> = keys.iter().filter(|key| **key != b).cloned().chain([d]).collect();
    let after = streams(&mut f, &others);
    assert_eq!(after.iter().map(|(slot, _)| *slot).collect::<Vec<_>>(), [0, 1, 2], "{after:?}");
    let reused = after.iter().find(|(slot, _)| *slot == 1).unwrap().1;
    assert!(!ids.contains(&reused), "the newcomer in slot 1 has a new identity: {after:?}");
    for (slot, id) in after.iter().filter(|(slot, _)| *slot != 1) {
        assert!(first.contains(&(*slot, *id)), "the other inputs keep their slots and identities: {after:?}");
    }
    f.finish();
}

/// The routes the snapshot gives entries by name the worker's input identity (the packets'
/// stream), not the native side's own open counter. A failed open spends a native identity and no
/// worker one, so the two counters differ here. Control: `snapshot_routes` naming `input.id`.
#[test]
fn snapshot_routes_name_the_identity_the_packets_carry() {
    use transit_midi_io::InputConfig;
    let fake = Fake::default();
    let busy = fake.add_input("Busy input");
    let keys = fake.add_input("Keys");
    let io = fake.io();
    let (_occupied, _consumer) = io.open_input(&busy, InputConfig::default()).unwrap();
    let mut session = Session::default();
    track(&mut session, selected(&busy, None));
    let t = track(&mut session, selected(&keys, None));
    let mut f = Fixture::new(session, io);
    until(|| {
        f.tick();
        f.native.inputs.iter().any(|input| input.failed) && f.native.status().open_inputs == 1 && f.native.status().routes == 1
    });
    let open = f.native.inputs.iter().find(|input| input.attached.is_some()).unwrap();
    assert_ne!(open.id, open.attached.as_ref().unwrap().0, "the fixture makes the native and worker identities differ");
    assert!(fake.input_port(&keys).unwrap().deliver(0, &pedal()));
    let stream = f.packets(1)[0].stream.id;
    let routes = f.native.snapshot_routes(&[t]);
    assert_eq!(routes.iter().map(|r| (r.track, r.stream)).collect::<Vec<_>>(), [(t, stream)]);
    f.finish();
}

/// A pedal down, an audio device reopen that carries the input, then a pass: its snapshot holds the
/// pedal. The old table is handed over as the Player being dropped hands it, kept for the inputs
/// the reopen carried, and taken by the replacement's sink before any message. Control: no seed
/// (the replacement's empty table).
#[test]
fn a_reopen_that_carries_the_input_carries_its_held_pedal_into_the_next_snapshot() {
    let fake = Fake::default();
    let key = fake.add_input("Keys");
    let mut session = Session::default();
    track(&mut session, MidiInput::default());
    let mut old = Fixture::new(session.clone(), fake.io());
    old.ready(1, 1);
    let (_old_capture, mut old_sink) = crate::midi_capture::pair(64);
    assert!(fake.input_port(&key).unwrap().deliver(0, &pedal()));
    let packet = old.packets(1)[0];
    old_sink.observe(packet.stream, packet.source.channel, &packet.message);
    let carried = old.hand_over();
    let mut table = Box::new(old_sink.into_table());
    let mut kept = false;
    let mut new = Fixture::on(session, fake.io(), ingress::IDLE, EngineEpoch(EPOCH.0 + 1), |fresh| {
        let (native, carried) = Native::adopt_carried(fresh, carried);
        kept = carried;
        native
    });
    new.ready(1, 1);
    assert!(kept, "the reopen carried the input");
    let streams = new.native.attached_streams();
    assert_eq!(streams, [packet.stream.id], "the carried input keeps its identity");
    table.retain_streams(&streams);
    let (mut capture, mut sink) = crate::midi_capture::pair(64);
    assert!(capture.seed(table));
    sink.take_seed();
    capture.begin_pass(&streams);
    sink.follow_capture(true);
    capture.poll();
    let held: Vec<_> = capture.snapshot().iter().map(|e| (e.stream, e.message)).collect();
    assert_eq!(held, [(packet.stream.id, transit_mix::Message::Control { cc: 64, value: 127 })]);
    new.finish();
}
