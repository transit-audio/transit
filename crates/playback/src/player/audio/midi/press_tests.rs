//! ADR 0073 rule 3.13 on the MIDI side: while a punch start is pending, events that arrive at or
//! after its press are captured as press lead (eligibility by arrival, judge 1.4), stamped as
//! today; one that arrived before the press is not; live delivery is the same with and without a
//! pending press; a mapped controller's press keeps the events serviced before the audio thread
//! first saw it; a controller value is held once: the snapshot holds each slot's state at the
//! press, and every change after it is a timed event (G8 as amended 2026-12-16, N7(b)).
use super::*;
use crate::player::audio::press;

/// The host time the rig's clock gives output frame `frame`.
fn host(rig: &Rig, frame: u64) -> u64 {
    let audio = &rig.audio;
    audio.transport.clock_map.unwrap().frame_to_host(audio.transport.clock_key, frame, audio.transport.clock_now.unwrap()).unwrap()
}

/// A pending punch prepared with its press at output frame `press` (the rig plays nothing: the
/// start never latches, so the press stays pending).
fn pressed(rig: &mut Rig, press: u64) -> start::Control {
    let (mut control, publisher) = start::pair(EngineEpoch(1));
    rig.audio.transport.record_start = publisher;
    let host_ns = host(rig, press);
    let _reader = control.prepare_pressed(start::Press { host_ns, fallback: None }).unwrap();
    control
}

#[test]
fn midi_after_a_pending_press_is_captured_as_press_lead_before_does_not_and_delivery_is_unchanged() {
    let mut taps = Vec::new();
    for with_press in [false, true] {
        let mut rig = Rig::new(48_000);
        let _start = with_press.then(|| pressed(&mut rig, 100));
        rig.send(50, 0, false);
        rig.send(200, 1, true);
        rig.render(256);
        rig.capture.poll();
        let captured: Vec<(u64, bool)> = rig.capture.events().iter().map(|e| (e.frame, e.press)).collect();
        if with_press {
            assert_eq!(captured, vec![(200, true)], "only what arrived at or after the press, marked press lead, stamped as today");
        } else {
            assert!(captured.is_empty(), "nothing is recording");
        }
        taps.push(rig.audio.plans.engine().event_tap().iter().map(|t| (t.due, t.arrival, t.outcome)).collect::<Vec<_>>());
    }
    assert_eq!(taps[0], taps[1], "live delivery is the same with and without a pending press");
}

#[test]
fn a_controller_press_keeps_the_midi_serviced_before_the_press_was_seen_and_its_controller_values_once() {
    let mut rig = Rig::new(48_000);
    rig.capture.begin_pass(&[1]);
    // Played after the controller's press (frame 100) but serviced before the audio thread saw it.
    rig.send(150, 0, false);
    let mut bend = rig.packet(160, 1, false);
    bend.message = Message::PitchBend { value: 9_000 };
    bend.raw.bytes = [0xe0, 0x28, 0x46];
    rig.lane.send_note(bend, action_lane::NoteKind::On).unwrap();
    rig.render(256);
    rig.capture.poll();
    assert!(rig.capture.events().is_empty(), "no capture yet");
    let _start = pressed(&mut rig, 100);
    rig.render(256);
    rig.capture.poll();
    let events: Vec<(u64, bool, Message)> = rig.capture.events().iter().map(|e| (e.frame, e.press, e.message)).collect();
    assert_eq!(
        events,
        vec![(150, true, Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE }), (160, true, Message::PitchBend { value: 9_000 })],
        "the note and the bend replayed as press lead, at their own frames"
    );
    let bends = rig.capture.snapshot().iter().filter(|e| matches!(e.message, Message::PitchBend { .. })).count();
    assert_eq!(bends, 0, "the bend's value once, as an event: the wheel was not moved before the press, so no snapshot entry (G8 as amended)");
}

/// Review N3 and section 7's bounded-work probe: the ring kept full of live events while nothing
/// captures (`remember`, one entry per event serviced), then a press first seen with the ring full
/// (one replay of at most [`press::RECENT`] entries, never again for the same ticket): every
/// callback allocates nothing (the rig's `render` measures it) and the work stays within its bounds.
#[test]
fn a_full_replay_ring_and_its_replay_allocate_nothing_and_stay_bounded() {
    let mut rig = Rig::new(48_000);
    let batches = press::RECENT.div_ceil(action_lane::CALLBACK_NOTES) + 2;
    let mut sequence = 0;
    for _ in 0..batches {
        let base = rig.audio.transport.timeline.next_output() + 300;
        for k in 0..action_lane::CALLBACK_NOTES as u64 {
            rig.send(base + k, sequence, false);
            sequence += 1;
        }
        let before = rig.audio.press_midi.work;
        rig.render(256);
        let after = rig.audio.press_midi.work;
        assert_eq!(after.remembered - before.remembered, action_lane::CALLBACK_NOTES as u64, "one entry per live event serviced");
        assert_eq!((after.scanned, after.replayed), (0, 0), "nothing replays without a press");
        while rig.lane.reclaim().is_some() {}
    }
    assert!(sequence as usize > press::RECENT, "the ring is full and has wrapped");
    rig.capture.begin_pass(&[1]);
    let _start = pressed(&mut rig, 100);
    let mut replays = Vec::new();
    for _ in 0..3 {
        let before = rig.audio.press_midi.work;
        rig.render(256);
        let after = rig.audio.press_midi.work;
        replays.push((after.scanned - before.scanned, after.replayed - before.replayed));
    }
    let ring = press::RECENT as u64;
    assert_eq!(replays, vec![(ring, ring), (0, 0), (0, 0)], "one replay of the full ring, at the first block that sees the press");
    rig.capture.poll();
    assert_eq!(rig.capture.events().len(), press::RECENT, "every kept event arrived after the press and is press lead");
    assert!(rig.capture.events().iter().all(|e| e.press));
}

/// N7 judgment 4.B: Main publishes a pressed punch and its Record command reaches the lane before
/// the audio thread has seen the press pending, so the first callback that sees it also latches
/// it. The press is still observed before the transport consumes it: the ring's events that arrived
/// after the press are replayed once as press lead, and an event serviced after the latch in that
/// same callback is press lead too.
#[test]
fn a_press_latched_in_the_first_callback_that_sees_it_is_still_replayed_and_its_window_opens() {
    let mut rig = Rig::new(48_000);
    let (mut start, publisher) = start::pair(EngineEpoch(1));
    rig.audio.transport.record_start = publisher;
    rig.control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    rig.render(256);
    assert!(rig.audio.transport.playing && !rig.audio.transport.recording);
    let press_at = rig.audio.transport.timeline.next_output() + 100;
    // Played after the controller's press, serviced before any callback could see it: the ring.
    rig.send(press_at + 50, 0, false);
    rig.render(256);
    rig.capture.begin_pass(&[1]);
    let reader = start.prepare_pressed(start::Press { host_ns: host(&rig, press_at), fallback: None }).unwrap();
    rig.control.send_action(Command::Record { ticket: reader.ticket(), from: None, end: None, looped: None, count_in: None }, true).unwrap();
    let after = rig.audio.transport.timeline.next_output() + 20;
    rig.send(after, 1, true);
    let before = rig.audio.press_midi.work;
    rig.render(256);
    let work = rig.audio.press_midi.work;
    assert!(matches!(reader.status(), start::Status::Started(_)), "latched by the first callback: {:?}", reader.status());
    rig.capture.poll();
    let got: Vec<(u64, bool)> = rig.capture.events().iter().map(|e| (e.frame, e.press)).collect();
    assert_eq!(got, vec![(press_at + 50, true), (after, true)], "the ring's event replayed, the latch callback's event in the press window");
    assert_eq!(work.replayed - before.replayed, 1, "replayed exactly once");
    rig.render(256);
    assert_eq!(rig.audio.press_midi.work.replayed, work.replayed, "never replayed again");
}

/// A controller sent on channel 0 at output frame `output` (serviced as a live event).
fn controller(rig: &mut Rig, output: u64, sequence: u64, cc: u8, value: u8) {
    let mut packet = rig.packet(output, sequence, false);
    packet.message = Message::Control { cc, value };
    packet.raw.bytes = [0xb0, cc, value];
    rig.lane.send_note(packet, action_lane::NoteKind::On).unwrap();
}

/// N7 judgment 4, replay capacity: "a snapshot controller value appears once as a snapshot;
/// preserve subsequent timed changes". A pedal held before the press (frame 100) and released and
/// pressed again after it, all serviced before the audio thread saw the press, then released after
/// the capture started: the snapshot holds the pedal's state at the press, once; every change after
/// the press stays a timed event at its frame, in order; no value is both an entry and an event.
#[test]
fn controller_changes_after_the_press_stay_timed_and_the_snapshot_holds_the_state_at_the_press() {
    let mut rig = Rig::new(48_000);
    controller(&mut rig, 40, 0, 64, 127);
    rig.render(256);
    rig.capture.begin_pass(&[1]);
    // After the press, serviced before any callback saw it: the ring.
    controller(&mut rig, 150, 1, 64, 0);
    controller(&mut rig, 170, 2, 64, 127);
    rig.render(256);
    let _start = pressed(&mut rig, 100);
    rig.render(256);
    // After the capture started: a live event of the press window.
    let after = rig.audio.transport.timeline.next_output() + 20;
    controller(&mut rig, after, 3, 64, 0);
    rig.render(256);
    rig.capture.poll();
    let pedal = |m: &Message| matches!(m, Message::Control { cc: 64, .. });
    let entries: Vec<Message> = rig.capture.snapshot().iter().map(|e| e.message).filter(pedal).collect();
    let events: Vec<(u64, bool, Message)> =
        rig.capture.events().iter().filter(|e| pedal(&e.message)).map(|e| (e.frame, e.press, e.message)).collect();
    assert_eq!(entries, vec![Message::Control { cc: 64, value: 127 }], "the snapshot: the pedal's state at the press, once");
    assert_eq!(
        events,
        vec![
            (150, true, Message::Control { cc: 64, value: 0 }),
            (170, true, Message::Control { cc: 64, value: 127 }),
            (after, true, Message::Control { cc: 64, value: 0 }),
        ],
        "every change after the press a timed event at its frame, in order"
    );
}

/// A channel message sent on channel 0 at output frame `output` (serviced as a live event).
fn channel(rig: &mut Rig, output: u64, sequence: u64, message: Message, bytes: [u8; 3]) {
    let mut packet = rig.packet(output, sequence, false);
    packet.message = message;
    packet.raw.bytes = bytes;
    rig.lane.send_note(packet, action_lane::NoteKind::On).unwrap();
}

/// The snapshot's entries and the captured controller events, after the pass's capture.
fn held_of(rig: &mut Rig) -> (Vec<Message>, Vec<(u64, bool, Message)>) {
    rig.capture.poll();
    let entries = rig.capture.snapshot().iter().map(|e| e.message).collect();
    let events = rig.capture.events().iter().filter(|e| crate::live_controllers::held(&e.message)).map(|e| (e.frame, e.press, e.message)).collect();
    (entries, events)
}

/// N7(b) (codex-judge-073-n7b.md 2): a mod-wheel sweep through the press window, the wheel changed
/// three times between the press and the first block that sees it, then once after the capture
/// started: the snapshot holds the wheel at the press (its value before the sweep); each later value
/// is a timed event at its own frame, in order. Base: the snapshot held the sweep's last value and
/// the three changes were lost.
#[test]
fn a_mod_wheel_swept_through_the_press_window_keeps_its_value_at_the_press_and_every_later_value_timed() {
    let mut rig = Rig::new(48_000);
    controller(&mut rig, 40, 0, 1, 10);
    rig.render(256);
    rig.capture.begin_pass(&[1]);
    for (k, (at, value)) in [(120, 30), (140, 60), (160, 90)].into_iter().enumerate() {
        controller(&mut rig, at, 1 + k as u64, 1, value);
    }
    rig.render(256);
    let _start = pressed(&mut rig, 100);
    rig.render(256);
    let after = rig.audio.transport.timeline.next_output() + 20;
    controller(&mut rig, after, 4, 1, 110);
    rig.render(256);
    let (entries, events) = held_of(&mut rig);
    let wheel = |value| Message::Control { cc: 1, value };
    assert_eq!(entries, vec![wheel(10)], "the wheel at the press, once");
    assert_eq!(events, vec![(120, true, wheel(30)), (140, true, wheel(60)), (160, true, wheel(90)), (after, true, wheel(110))]);
}

/// Pitch bend and channel pressure share the table: a bend moved before the press and again in the
/// window keeps its value at the press as the entry; pressure first sent in the window was unwritten
/// at the press, so it has no entry and is a timed event only.
#[test]
fn pitch_bend_and_channel_pressure_hold_their_state_at_the_press_and_an_unwritten_slot_stays_unwritten() {
    let mut rig = Rig::new(48_000);
    channel(&mut rig, 40, 0, Message::PitchBend { value: 8_192 }, [0xe0, 0, 64]);
    rig.render(256);
    rig.capture.begin_pass(&[1]);
    channel(&mut rig, 150, 1, Message::PitchBend { value: 9_000 }, [0xe0, 0x28, 0x46]);
    channel(&mut rig, 160, 2, Message::ChannelPressure { value: 70 }, [0xd0, 70, 0]);
    channel(&mut rig, 170, 3, Message::PitchBend { value: 10_000 }, [0xe0, 0x10, 0x4e]);
    rig.render(256);
    let _start = pressed(&mut rig, 100);
    rig.render(256);
    let (entries, events) = held_of(&mut rig);
    assert_eq!(entries, vec![Message::PitchBend { value: 8_192 }], "the bend at the press; pressure was unwritten then");
    assert_eq!(
        events,
        vec![
            (150, true, Message::PitchBend { value: 9_000 }),
            (160, true, Message::ChannelPressure { value: 70 }),
            (170, true, Message::PitchBend { value: 10_000 }),
        ]
    );
}

/// A press with no controller activity after it: the snapshot is the live table as before the
/// amendment (every slot, its value and its original write order), and the ring is scanned once.
/// Controllers moved only before the press are entries, never events.
#[test]
fn a_press_with_no_controller_activity_after_it_snapshots_the_live_table_as_before() {
    let mut rig = Rig::new(48_000);
    controller(&mut rig, 30, 0, 64, 127);
    controller(&mut rig, 40, 1, 1, 50);
    controller(&mut rig, 50, 2, 64, 100);
    rig.render(256);
    rig.capture.begin_pass(&[1]);
    rig.send(150, 3, false);
    rig.send(170, 4, true);
    rig.render(256);
    let before = rig.audio.press_midi.work;
    let _start = pressed(&mut rig, 100);
    rig.render(256);
    let work = rig.audio.press_midi.work;
    assert_eq!(work.scanned - before.scanned, 5, "one scan of the ring's five entries");
    assert_eq!(work.replayed - before.replayed, 2, "the two notes");
    rig.capture.poll();
    let snapshot: Vec<(Message, u64)> = rig.capture.snapshot().iter().map(|e| (e.message, e.order)).collect();
    let pedal = Message::Control { cc: 64, value: 100 };
    let wheel = Message::Control { cc: 1, value: 50 };
    assert_eq!(snapshot, vec![(wheel, 2), (pedal, 3)], "the live table: values and write order as before");
    let (_, events) = held_of(&mut rig);
    assert!(events.is_empty(), "values from before the press are entries only: {events:?}");
}
