//! ADR 0073 rule 3.13 on the MIDI side: while a punch start is pending, events that arrive at or
//! after its press are captured as press lead (eligibility by arrival, judge 1.4), stamped as
//! today; one that arrived before the press is not; live delivery is the same with and without a
//! pending press; a mapped controller's press keeps the events serviced before the audio thread
//! first saw it; a controller value is held once: the snapshot holds each slot's state at the
//! press, and every change after it is a timed event (G8 as amended 2026-12-16, N7(b)).
use super::*;
use crate::player::audio::{PressHookAt, press};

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

/// One callback rendered on another thread while this thread plays Main: when the callback reaches
/// `at` it waits there, once, while `main` runs here (Main publishing between two of the
/// callback's steps).
fn render_with_main_at<T>(rig: &mut Rig, at: PressHookAt, main: impl FnOnce(&mut Control<Command, ActionResult>) -> T) -> T {
    let mut main = Some(main);
    let mut out = None;
    render_with_main_steps(rig, &[at], |_, control, _| out = main.take().map(|main| main(control)));
    out.expect("the callback reached the hook")
}

/// One callback rendered on another thread while this thread plays Main: the callback waits at each
/// of `points` in turn (the first time it reaches each, in order), while `main(step, ..)` runs here
/// with the player's control and the MIDI capture's control side (Main acting between two of the
/// callback's steps, possibly several times in one callback).
fn render_with_main_steps(
    rig: &mut Rig,
    points: &[PressHookAt],
    mut main: impl FnMut(usize, &mut Control<Command, ActionResult>, &mut crate::midi_capture::Capture),
) {
    let (reached, wait_reached) = std::sync::mpsc::sync_channel(1);
    let (resume, wait_resume) = std::sync::mpsc::sync_channel::<()>(1);
    let mut plan: std::collections::VecDeque<PressHookAt> = points.iter().copied().collect();
    let hook = move |at: PressHookAt| {
        if plan.front() == Some(&at) {
            plan.pop_front();
            reached.send(()).unwrap();
            wait_resume.recv().unwrap();
        }
    };
    rig.audio.press_hook = Some(Box::new(hook));
    let Rig { audio, control, capture, .. } = rig;
    std::thread::scope(|s| {
        let callback = s.spawn(|| fill(audio, &mut [0.0; 512]));
        for step in 0..points.len() {
            wait_reached.recv_timeout(std::time::Duration::from_secs(20)).unwrap_or_else(|_| panic!("the callback reached hook point {step}"));
            main(step, control, capture);
            resume.send(()).unwrap();
        }
        callback.join().unwrap();
    });
    rig.audio.press_hook = None;
}

/// A pressed punch's ticket published from `start` with its press at output frame `press`; with
/// `control`, its Record queued after it.
fn publish_press(start: &mut start::Control, host_ns: u64, control: Option<&mut Control<Command, ActionResult>>) -> start::Reader {
    let reader = start.prepare_pressed(start::Press { host_ns, fallback: None }).unwrap();
    if let Some(control) = control {
        let record = Command::Record { ticket: reader.ticket(), from: None, end: None, looped: None, count_in: None };
        control.send_action(record, true).unwrap();
    }
    reader
}

/// Review delta2 section 3 ("a timed event can miss replay entirely"): while playing, a note played
/// after the controller's press is serviced into the ring; in the next callback Main publishes the
/// press and queues its Record after the callback's first look at the press and before its lanes,
/// so that callback latches a press it never saw pending. The note is still replayed once as press
/// lead. Base: it reached neither the capture nor any loss report.
#[test]
fn a_press_published_with_its_record_after_the_callbacks_view_still_replays_the_note_played_after_it() {
    let mut rig = Rig::new(48_000);
    let (mut start, publisher) = start::pair(EngineEpoch(1));
    rig.audio.transport.record_start = publisher;
    rig.control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    rig.render(256);
    let press_at = rig.audio.transport.timeline.next_output() + 100;
    rig.send(press_at + 50, 0, false);
    rig.render(256);
    rig.capture.begin_pass(&[1]);
    let host_ns = host(&rig, press_at);
    let reader = render_with_main_at(&mut rig, PressHookAt::BeforeLanes, |control| publish_press(&mut start, host_ns, Some(control)));
    assert!(matches!(reader.status(), start::Status::Started(_)), "latched in that callback: {:?}", reader.status());
    rig.render(256);
    rig.capture.poll();
    let got: Vec<(u64, bool)> = rig.capture.events().iter().map(|e| (e.frame, e.press)).collect();
    assert_eq!(got, vec![(press_at + 50, true)], "the note played after the press, replayed once as press lead");
    assert!(!reader.press_lost(), "nothing was lost");
}

/// Review delta2 section 3 ("exhaustion is not always reported"): the same late press, with the ring
/// overrun by events that arrived after the press before it was published: the press says MIDI may be
/// missing. Base: the latch bypassed both loss checks.
#[test]
fn a_press_published_with_its_record_after_the_callbacks_view_reports_a_ring_overrun_after_it() {
    let mut rig = Rig::new(48_000);
    let (mut start, publisher) = start::pair(EngineEpoch(1));
    rig.audio.transport.record_start = publisher;
    rig.control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    rig.render(256);
    let press_at = rig.audio.transport.timeline.next_output() + 100;
    let mut sequence = 0;
    for _ in 0..press::RECENT.div_ceil(action_lane::CALLBACK_NOTES) + 2 {
        let base = rig.audio.transport.timeline.next_output() + 300;
        for k in 0..action_lane::CALLBACK_NOTES as u64 {
            rig.send(base + k, sequence, false);
            sequence += 1;
        }
        rig.render(256);
        while rig.lane.reclaim().is_some() {}
    }
    assert!(sequence as usize > press::RECENT, "the ring evicted events that arrived after the press");
    rig.capture.begin_pass(&[1]);
    let host_ns = host(&rig, press_at);
    let reader = render_with_main_at(&mut rig, PressHookAt::BeforeLanes, |control| publish_press(&mut start, host_ns, Some(control)));
    assert!(matches!(reader.status(), start::Status::Started(_)), "latched in that callback: {:?}", reader.status());
    assert!(reader.press_lost(), "the overrun is reported");
}

/// Review delta2 section 3 ("the snapshot can contain a later value"): the wheel held at 10, the
/// press at 100, the wheel moved to 90 at 150 and serviced into the ring; Main publishes the press
/// inside a callback just after it first looked for one. The snapshot holds the wheel at the press
/// (10) once, and 90 is a timed event once. Base: the replay ran in that look and its overrides were
/// retired before any capture start, so the next one snapshotted the live 90 and 10 was lost.
#[test]
fn a_press_published_inside_a_callbacks_look_keeps_the_controllers_state_at_the_press() {
    let mut rig = Rig::new(48_000);
    let (mut start, publisher) = start::pair(EngineEpoch(1));
    rig.audio.transport.record_start = publisher;
    controller(&mut rig, 40, 0, 1, 10);
    rig.render(256);
    rig.capture.begin_pass(&[1]);
    controller(&mut rig, 150, 1, 1, 90);
    rig.render(256);
    let host_ns = host(&rig, 100);
    let _reader = render_with_main_at(&mut rig, PressHookAt::AfterView, |_| publish_press(&mut start, host_ns, None));
    rig.render(256);
    let (entries, events) = held_of(&mut rig);
    let wheel = |value| Message::Control { cc: 1, value };
    assert_eq!(entries, vec![wheel(10)], "the wheel at the press, once");
    assert_eq!(events, vec![(150, true, wheel(90))], "the later value once, timed");
}

/// Review delta3 item 1 ("a latched pass can end before its first replay"): while playing, a note
/// played after a controller's press is serviced into the ring (no ticket yet); in the next
/// callback Main publishes the pressed ticket and queues its Record after the callback's look and
/// before its lanes; the lanes latch the Record; still inside that lane loop Main sees the latch
/// and punches out, and the loop applies the record-off too. Correct: the note played after the
/// press is replayed into the pass as press lead, or the pass says MIDI may be missing.
#[test]
fn a_pass_latched_and_ended_in_one_lane_loop_still_replays_the_note_played_after_its_press() {
    let mut rig = Rig::new(48_000);
    let (mut start, publisher) = start::pair(EngineEpoch(1));
    rig.audio.transport.record_start = publisher;
    rig.control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    rig.render(256);
    let press_at = rig.audio.transport.timeline.next_output() + 100;
    rig.send(press_at + 50, 0, false);
    rig.render(256);
    rig.capture.begin_pass(&[1]);
    let host_ns = host(&rig, press_at);
    let mut reader = None;
    render_with_main_steps(&mut rig, &[PressHookAt::BeforeLanes, PressHookAt::AfterRecordAction], |step, control, _| {
        if step == 0 {
            reader = Some(publish_press(&mut start, host_ns, Some(control)));
        } else {
            let status = reader.as_ref().unwrap().status();
            assert!(matches!(status, start::Status::Started(_)), "Main sees the latch: {status:?}");
            control.send_action(Command::Recording(false), true).unwrap();
        }
    });
    let reader = reader.unwrap();
    assert!(!rig.audio.transport.recording && rig.audio.transport.pass.is_none(), "the pass latched and ended in that one callback");
    rig.render(256);
    rig.capture.poll();
    let got: Vec<(u64, bool)> = rig.capture.events().iter().map(|e| (e.frame, e.press)).collect();
    let lost = reader.press_lost();
    assert!(got == vec![(press_at + 50, true)] || lost, "the note replayed as press lead, or the loss reported: captured {got:?}, press_lost {lost}");
}

/// Review delta3 item 2 ("consecutive punches can miss the snapshot"): pass A records with the mod
/// wheel held at 10; its record-off is applied and, still inside that lane loop, Main finishes A
/// and prepares pass B (its capture begun, so its snapshot is armed again) with a press, while
/// playback continues. Correct: B's capture start copies the wheel at 10 into B's snapshot, as it
/// does when B is published after the callback's next look (the control case, `interleaved` false).
#[test]
fn consecutive_punches_each_snapshot_the_controllers_held_at_their_start() {
    let mut results = Vec::new();
    for interleaved in [false, true] {
        let mut rig = Rig::new(48_000);
        let (mut start, publisher) = start::pair(EngineEpoch(1));
        rig.audio.transport.record_start = publisher;
        rig.control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
        rig.render(256);
        let at = rig.audio.transport.timeline.next_output() + 20;
        controller(&mut rig, at, 0, 1, 10);
        rig.render(256);
        rig.capture.begin_pass(&[1]);
        let a = start.prepare().unwrap();
        rig.control.send_action(Command::Record { ticket: a.ticket(), from: None, end: None, looped: None, count_in: None }, true).unwrap();
        rig.render(256);
        assert!(matches!(a.status(), start::Status::Started(_)) && rig.audio.transport.recording, "A records");
        rig.capture.poll();
        let wheel = Message::Control { cc: 1, value: 10 };
        assert_eq!(rig.capture.snapshot().iter().map(|e| e.message).collect::<Vec<_>>(), vec![wheel], "A's snapshot holds the wheel");
        rig.control.send_action(Command::Recording(false), true).unwrap();
        let press_b = host(&rig, rig.audio.transport.timeline.next_output() + 300);
        let mut b = None;
        let mut prepare_b = |capture: &mut crate::midi_capture::Capture| {
            capture.begin_pass(&[1]);
            b = Some(start.prepare_pressed(start::Press { host_ns: press_b, fallback: None }).unwrap());
        };
        if interleaved {
            render_with_main_steps(&mut rig, &[PressHookAt::AfterRecordAction], |_, _, capture| prepare_b(capture));
        } else {
            rig.render(256);
            prepare_b(&mut rig.capture);
        }
        assert!(!rig.audio.transport.recording, "A ended");
        rig.render(256);
        rig.render(256);
        rig.capture.poll();
        results.push((interleaved, rig.capture.snapshot().iter().map(|e| e.message).collect::<Vec<_>>()));
    }
    let wheel = vec![Message::Control { cc: 1, value: 10 }];
    assert_eq!(results, vec![(false, wheel.clone()), (true, wheel)], "B's snapshot holds the wheel at B's start, interleaved or not");
}

/// T2 (b), the variant of review delta3 item 2 that T1' alone does not cover: Main prepares pass B
/// (its capture begun, its pressed ticket published) BEFORE pass A's record-off reaches the callback,
/// so before A's receipt, while A records with the mod wheel held at 10. Every look from then on
/// captures (A recording, then B's press window) with no stop between A and B. Correct: B's capture
/// start still copies the wheel at 10 into B's snapshot: the snapshot starts per ticket, not on a
/// flag the previous pass left set.
#[test]
fn a_pass_prepared_before_the_previous_receipt_snapshots_the_controllers_held_at_its_start() {
    let mut rig = Rig::new(48_000);
    let (mut start, publisher) = start::pair(EngineEpoch(1));
    rig.audio.transport.record_start = publisher;
    rig.control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    rig.render(256);
    let at = rig.audio.transport.timeline.next_output() + 20;
    controller(&mut rig, at, 0, 1, 10);
    rig.render(256);
    rig.capture.begin_pass(&[1]);
    let a = start.prepare().unwrap();
    rig.control.send_action(Command::Record { ticket: a.ticket(), from: None, end: None, looped: None, count_in: None }, true).unwrap();
    rig.render(256);
    assert!(matches!(a.status(), start::Status::Started(_)) && rig.audio.transport.recording, "A records");
    rig.capture.poll();
    let wheel = Message::Control { cc: 1, value: 10 };
    assert_eq!(rig.capture.snapshot().iter().map(|e| e.message).collect::<Vec<_>>(), vec![wheel], "A's snapshot holds the wheel");
    // Main prepares B first; A's record-off reaches the callback after it.
    rig.capture.begin_pass(&[1]);
    let press_b = host(&rig, rig.audio.transport.timeline.next_output() + 300);
    let _b = start.prepare_pressed(start::Press { host_ns: press_b, fallback: None }).unwrap();
    rig.control.send_action(Command::Recording(false), true).unwrap();
    rig.render(256);
    assert!(!rig.audio.transport.recording, "A ended");
    rig.render(256);
    rig.capture.poll();
    assert_eq!(rig.capture.snapshot().iter().map(|e| e.message).collect::<Vec<_>>(), vec![wheel], "B's snapshot holds the wheel at B's start");
}

/// Review delta3 items 4 and 5 ("a stale loss mark and a note replayed into the next pass"): A's
/// press is pending with the ring overrun by events after it (an eligible eviction) and its kept
/// events all predating B; the callback's first look at A begins its replay and, in
/// `mark_press_lost`, has checked A's ticket but not yet stored; Main then cancels A (its take
/// file failed), begins B's MIDI capture on the same track and publishes B's pressed ticket.
/// Correct: B's capture holds nothing from before B's press, and B does not say MIDI may be
/// missing (none of B's was lost). Main begins B's capture as `Player::begin_midi_capture` does,
/// after the last ticket issued (A's).
#[test]
fn a_cancelled_press_replay_never_reaches_the_next_pass_or_marks_it_lost() {
    let mut rig = Rig::new(48_000);
    let (mut start, publisher) = start::pair(EngineEpoch(1));
    rig.audio.transport.record_start = publisher;
    rig.control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    rig.render(256);
    let press_a = rig.audio.transport.timeline.next_output() + 100;
    let mut sequence = 0;
    for _ in 0..press::RECENT.div_ceil(action_lane::CALLBACK_NOTES) + 2 {
        let base = rig.audio.transport.timeline.next_output() + 300;
        for k in 0..action_lane::CALLBACK_NOTES as u64 {
            rig.send(base + k, sequence, false);
            sequence += 1;
        }
        rig.render(256);
        while rig.lane.reclaim().is_some() {}
    }
    assert!(sequence as usize > press::RECENT, "the ring evicted events that arrived after A's press");
    let press_b_frame = rig.audio.transport.timeline.next_output() + 1_000;
    let press_b = host(&rig, press_b_frame);
    rig.capture.begin_pass(&[1]);
    let _a = start.prepare_pressed(start::Press { host_ns: host(&rig, press_a), fallback: None }).unwrap();
    let (reached, wait_reached) = std::sync::mpsc::sync_channel(1);
    let (resume, wait_resume) = std::sync::mpsc::sync_channel::<()>(1);
    let mut armed = true;
    *rig.audio.transport.record_start.lost_hook.lock().unwrap() = Some(Box::new(move || {
        if std::mem::take(&mut armed) {
            reached.send(()).unwrap();
            wait_resume.recv().unwrap();
        }
    }));
    let Rig { audio, capture, .. } = &mut rig;
    let b = std::thread::scope(|s| {
        let callback = s.spawn(|| fill(audio, &mut [0.0; 512]));
        wait_reached.recv_timeout(std::time::Duration::from_secs(20)).expect("A's replay reached its loss mark");
        start.cancel();
        capture.begin_pass_after(&[1], start.issued());
        let b = start.prepare_pressed(start::Press { host_ns: press_b, fallback: None }).unwrap();
        resume.send(()).unwrap();
        callback.join().unwrap();
        b
    });
    *rig.audio.transport.record_start.lost_hook.lock().unwrap() = None;
    rig.render(256);
    rig.capture.poll();
    let early = rig.capture.events().iter().filter(|e| e.frame < press_b_frame).count();
    let marked = rig.capture.events().iter().filter(|e| e.frame < press_b_frame && e.press).count();
    let lost = b.press_lost();
    assert_eq!((early, marked, lost), (0, 0, false), "B's capture holds nothing from before B's press, and B lost nothing");
}

/// Option B, K1 (review delta4 section 2, "Main finalizes a latched take before its first replay"):
/// while playing, a note played after a controller's press is serviced into the ring; Main publishes
/// the pressed ticket with its Record; the lanes latch it and the callback stalls between `Started`
/// and the look that follows (T1'); in that stall Main sees the latch, stops and drains the pass (as
/// `Player::finish_midi_recording` does). The replay then lands in a drained capture: the note is
/// lost, and the take must say so (correctness under the stall is not required; silence is wrong).
#[test]
fn a_pass_drained_before_its_first_replay_is_marked_interrupted() {
    let mut rig = Rig::new(48_000);
    let (mut start, publisher) = start::pair(EngineEpoch(1));
    rig.audio.transport.record_start = publisher;
    rig.control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    rig.render(256);
    let press_at = rig.audio.transport.timeline.next_output() + 100;
    rig.send(press_at + 50, 0, false);
    rig.render(256);
    rig.capture.begin_pass(&[1]);
    let host_ns = host(&rig, press_at);
    let mut reader = None;
    let mut taken = Vec::new();
    render_with_main_steps(&mut rig, &[PressHookAt::BeforeLanes, PressHookAt::BeforeTransitionLook], |step, control, capture| {
        if step == 0 {
            reader = Some(publish_press(&mut start, host_ns, Some(control)));
        } else {
            let r = reader.as_ref().unwrap();
            assert!(matches!(r.status(), start::Status::Started(_)), "Main sees the latch: {:?}", r.status());
            capture.consume(r.ticket().sequence());
            taken = capture.finish().0;
        }
    });
    let reader = reader.unwrap();
    rig.render(256);
    let kept = taken.iter().any(|e| e.frame == press_at + 50);
    assert_eq!(
        (kept, reader.press_interrupted()),
        (false, true),
        "(note in the drained take, take marked): the stall loses the note and the take says so"
    );
}

/// Option B, K1 after a MIDI service (qualifying review 1A, "a live press event pushed after
/// consumption"): a pressed pass latched and its first look done; a note played after the press is
/// admitted and the callback stalls just before its push; in that stall Main sees the latch, stops
/// and drains the pass. The push then lands in the drained capture, and no later look is fresh: the
/// service's own check must mark the take.
#[test]
fn a_note_pushed_after_its_pass_was_drained_is_marked_interrupted() {
    let mut rig = Rig::new(48_000);
    let (mut start, publisher) = start::pair(EngineEpoch(1));
    rig.audio.transport.record_start = publisher;
    rig.control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    rig.render(256);
    rig.capture.begin_pass(&[1]);
    let press_at = rig.audio.transport.timeline.next_output() + 100;
    let reader = publish_press(&mut start, host(&rig, press_at), Some(&mut rig.control));
    rig.render(256);
    assert!(matches!(reader.status(), start::Status::Started(_)) && rig.audio.transport.recording, "the pass latched");
    let note_at = rig.audio.transport.timeline.next_output() + 40;
    rig.send(note_at, 0, false);
    let mut taken = Vec::new();
    render_with_main_steps(&mut rig, &[PressHookAt::BeforeCapturePush], |_, control, capture| {
        control.send_action(Command::Recording(false), true).unwrap();
        capture.consume(reader.ticket().sequence());
        taken = capture.finish().0;
    });
    rig.render(256);
    let kept = taken.iter().any(|e| e.frame == note_at);
    assert_eq!(
        (kept, reader.press_interrupted()),
        (false, true),
        "(note in the drained take, take marked): the stalled push loses the note and the take says so"
    );
}

/// Qualifying review 3 (a false notice with no stall): an audio pass started from stop waits for the
/// output clock; the clock validates and the start latches inside `render_next` (`retry_waiting`), the
/// callback's last step; between callbacks Main sees `Started`, stops and drains the pass, as an
/// ordinary Stop does. The capture started in the callback that latched (the look after a render-time
/// latch), so the next callback's first look is not a fresh start for a consumed ticket: no mark.
#[test]
fn a_start_that_waited_for_the_clock_and_is_stopped_at_once_is_never_marked_interrupted() {
    let mut rig = Rig::new(48_000);
    let (mut start, publisher) = start::pair(EngineEpoch(1));
    rig.audio.transport.record_start = publisher;
    let clock = (rig.audio.transport.clock_map.take(), rig.audio.transport.clock_now.take());
    rig.capture.begin_pass(&[1]);
    let reader = start.prepare().unwrap();
    reader.mark_audio();
    rig.control.send_action(Command::Record { ticket: reader.ticket(), from: Some(0), end: None, looped: None, count_in: None }, true).unwrap();
    rig.render(256);
    assert_eq!(reader.status(), start::Status::Waiting, "the start waits for the output clock");
    (rig.audio.transport.clock_map, rig.audio.transport.clock_now) = clock;
    rig.render(256);
    assert!(matches!(reader.status(), start::Status::Started(_)) && rig.audio.transport.recording, "it latched in that callback");
    rig.control.send_action(Command::Recording(false), true).unwrap();
    rig.capture.consume(reader.ticket().sequence());
    let _ = rig.capture.finish();
    rig.render(256);
    rig.render(256);
    assert!(!reader.press_interrupted(), "an ordinary Stop right after a waiting start is not an interruption");
}

/// Option B, K2 (review delta4 section 3A, "a cancelled pass writes the next pass's controller
/// snapshot"): the wheel held at 10, A's press at 100, the wheel moved to 90 at 150 (in the ring);
/// A's look stalls just after reading A's ticket; Main cancels A, begins B's capture and publishes
/// B's press at 200 (the wheel at 90 then). A's look resumes, takes B's snapshot arm and writes 10.
/// B starts with the wheel's earlier position: B must say so.
#[test]
fn a_stalled_look_of_a_cancelled_pass_that_takes_the_next_passs_snapshot_marks_it_interrupted() {
    let mut rig = Rig::new(48_000);
    let (mut start, publisher) = start::pair(EngineEpoch(1));
    rig.audio.transport.record_start = publisher;
    controller(&mut rig, 40, 0, 1, 10);
    rig.render(256);
    rig.capture.begin_pass(&[1]);
    controller(&mut rig, 150, 1, 1, 90);
    rig.render(256);
    let _a = publish_press(&mut start, host(&rig, 100), None);
    let press_b = host(&rig, 200);
    let mut b = None;
    render_with_main_steps(&mut rig, &[PressHookAt::AfterView], |_, _, capture| {
        start.cancel();
        capture.begin_pass_after(&[1], start.issued());
        b = Some(publish_press(&mut start, press_b, None));
    });
    let b = b.unwrap();
    rig.render(256);
    rig.render(256);
    let (entries, _) = held_of(&mut rig);
    let wheel = |value| Message::Control { cc: 1, value };
    assert_eq!(
        (entries, b.press_interrupted()),
        (vec![wheel(10)], true),
        "(B's snapshot, B marked): A's stalled look wrote the wheel's earlier 10 for B"
    );
}

/// Option B, K2 (review delta4 section 3B, "a note captured under the cancelled pass's ticket"): A's
/// press is pending; a MIDI service reads A as its owner and stalls before its lane; Main cancels
/// A, begins B's capture and publishes B's press at 500; the note arriving at 600 (after B's press)
/// is then captured under A's ticket and B's poll drops it. B must say MIDI may be missing.
#[test]
fn a_note_captured_under_a_cancelled_passs_ticket_marks_the_next_pass_interrupted() {
    let mut rig = Rig::new(48_000);
    let (mut start, publisher) = start::pair(EngineEpoch(1));
    rig.audio.transport.record_start = publisher;
    rig.capture.begin_pass(&[1]);
    let _a = publish_press(&mut start, host(&rig, 100), None);
    rig.render(256);
    let press_b = host(&rig, 500);
    rig.send(600, 0, false);
    let mut b = None;
    render_with_main_steps(&mut rig, &[PressHookAt::BeforeMidiService], |_, _, capture| {
        start.cancel();
        capture.begin_pass_after(&[1], start.issued());
        b = Some(publish_press(&mut start, press_b, None));
    });
    let b = b.unwrap();
    rig.render(256);
    rig.capture.poll();
    let kept = rig.capture.events().iter().any(|e| e.frame == 600);
    assert_eq!((kept, b.press_interrupted()), (false, true), "(note in B's take, B marked): the note went to A's ticket and B says so");
}
