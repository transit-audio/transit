//! ADR 0073 rule 3.13 on the MIDI side: while a punch start is pending, events that arrive at or
//! after its press are captured as press lead (eligibility by arrival, judge 1.4), stamped as
//! today; one that arrived before the press is not; live delivery is the same with and without a
//! pending press; a mapped controller's press keeps the events serviced before the audio thread
//! first saw it, except controller values, which the capture's snapshot holds once.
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
    assert_eq!(events, vec![(150, true, Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE })], "the note replayed as press lead");
    let bends = rig.capture.snapshot().iter().filter(|e| e.message == Message::PitchBend { value: 9_000 }).count();
    assert_eq!(bends, 1, "the bend's value once, as the snapshot's entry, never also as an event");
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
