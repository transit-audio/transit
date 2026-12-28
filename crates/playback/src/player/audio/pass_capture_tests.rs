//! Where the events of a pass belong, on a made-up playback: ten session samples to an output frame, so that a
//! position tells which frame it was read at. Then through the callback, with a master that stops and starts.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;
use transit_dsp::event::NoteId;

const RATES: (u32, u32) = (48_000, 48_000);
/// What was heard lies this many frames back.
const DELAY: u32 = 48;

fn place(q: f64) -> Samples {
    (q * 1000.0).round() as Samples
}

fn at(output_frame: u64) -> Moment {
    Moment { output_frame, host_ns: None }
}

fn on(key: u8) -> Message {
    Message::NoteOn { key, velocity: 100, id: NoteId::NONE }
}

fn off(key: u8) -> Message {
    Message::NoteOff { key, velocity: 0, id: NoteId::NONE }
}

struct Rig {
    b: Box<PassBoundaries>,
    staging: Staging,
    events: Events,
    readers: [Reader; 2],
}

impl Rig {
    /// Pass 1 begins at frame 1,000, session sample 10,000.
    fn new() -> Rig {
        let (mut b, mut staging) = boundaries();
        let (readers, events) = staging.stage(1, None).unwrap();
        b.heard(Some((1, Samples::from(DELAY))), RATES);
        let mut rig = Rig { b, staging, events, readers };
        rig.start(1_000, 10.0);
        rig.latch(1, 1_000);
        rig
    }

    fn latch(&mut self, ticket: u64, frame: u64) {
        self.b.close(at(frame), &place, ClosedBy::AnotherRecord);
        self.b.settled();
        assert!(self.b.install(ticket));
        self.b.capture_begins(ticket);
        self.b.begin(Pass { ticket, part: 0, from: 0, open: true }, at(frame), &place);
        self.b.take_pressed();
    }

    fn block(&mut self, first: u64, q: f64) {
        self.b.history.block(Block { first, frames: 100, q, v: 0.01 });
        self.b.look_again(first, false, &place);
    }

    /// The master starts, and playback with it.
    fn start(&mut self, frame: u64, q: f64) {
        self.block(frame, q);
        self.b.start = Some((frame, place(q)));
    }

    /// Blocks up to `to`, from where the last one ended, all of them presented.
    fn play(&mut self, from: u64, q: f64, to: u64) {
        for k in 0..(to - from) / 100 {
            self.block(from + k * 100, q + k as f64);
        }
        self.b.look_again(to, false, &place);
    }

    fn restart(&mut self, part: u16, frame: u64, q: f64) {
        self.start(frame, q);
        self.b.begin(Pass { ticket: 1, part, from: 0, open: true }, at(frame), &place);
    }

    fn event(&mut self, frame: u64, lead: u32, message: Message) {
        self.b.arrived(arrived(frame, lead, message), &place);
    }

    /// What is given out once the fill is over.
    fn got(&mut self) -> (Vec<PassEvent>, Losses) {
        self.b.fill_ends(true);
        let mut out = Vec::new();
        let losses = self.events.read(|captured| match captured {
            Captured::Event(event) => out.push(event),
            Captured::State { .. } => panic!("no controller changed"),
        });
        out.sort_by_key(|e| e.order);
        (out, losses)
    }

    fn spots(&mut self) -> Vec<(Message, [Spot; 3])> {
        self.got().0.into_iter().map(|e| (e.event.message, e.spots)).collect()
    }
}

/// `frame` is where it is delivered, `lead` frames after it arrived, over input 0 for ticket 1.
fn arrived(frame: u64, lead: u32, message: Message) -> Arrived {
    let event = CapturedEvent {
        frame,
        track: transit_model::TrackId(1),
        channel: 0,
        message,
        approximate: false,
        lead,
        tempo_shift: 0,
        unmapped: false,
        press: false,
        ticket: 1,
    };
    Arrived { event, input: 0, owner: 1, admitted: true, wrote: None, with_clock: true }
}

fn part(part: u16, position: Samples) -> Spot {
    Spot::Part { part, position }
}

/// The three instants of an event, each placed where playback was then; an event that is not presented yet
/// waits until it is, and does not hold up the ones after it.
#[test]
fn an_event_is_placed_at_all_three_instants_once_it_was_presented() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_600);
    rig.event(1_650, 100, on(60));
    rig.event(1_500, 100, on(62));
    assert_eq!(rig.spots(), [(on(62), [part(0, 15_000), part(0, 14_000), part(0, 13_520)])]);
    rig.block(1_600, 16.0);
    assert_eq!(rig.spots(), [], "a stop could still take it back");
    rig.block(1_700, 17.0);
    assert_eq!(rig.spots(), [(on(60), [part(0, 16_500), part(0, 15_500), part(0, 15_020)])]);
}

/// Until the callback knows what was heard as the pass latched, an event waits, and is then placed with it.
#[test]
fn an_event_waits_for_the_heard_delay() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_600);
    rig.b.heard(None, RATES);
    rig.event(1_500, 100, on(60));
    assert_eq!(rig.spots(), []);
    rig.b.heard(Some((1, 96)), (48_000, 24_000));
    rig.block(1_600, 16.0);
    assert_eq!(rig.spots(), [(on(60), [part(0, 15_000), part(0, 14_000), part(0, 13_520)])], "96 samples are 48 frames of a 24 kHz device");
}

/// A pass so short that what was heard as it latched is never known: at its close its events are given out all the same,
/// with no place for a track placed as heard.
#[test]
fn an_event_that_still_waits_at_the_close_is_given_out() {
    let mut rig = Rig::new();
    rig.b.heard(None, RATES);
    rig.event(1_050, 20, on(60));
    rig.play(1_100, 11.0, 1_200);
    assert_eq!(rig.spots(), []);
    rig.b.close(at(1_200), &place, ClosedBy::Stop);
    assert_eq!(rig.spots(), [(on(60), [part(0, 10_500), part(0, 10_300), Spot::Nowhere])]);
}

/// The master stops at 1,700 and starts from the top at 2,000. What was heard before the stop is captured though it
/// arrives after it, but did not sound; what is played into the pause is counted; what is played right after the
/// start was heard before it.
#[test]
fn a_pause_keeps_what_was_heard_before_it_and_counts_the_rest() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_700);
    rig.block(1_700, 17.0);
    rig.event(1_750, 100, on(60));
    rig.b.stop(at(1_700), &place, EndedBy::MasterStop);
    rig.event(1_760, 100, on(61));
    rig.event(1_800, 80, on(62));
    rig.event(1_900, 80, on(63));
    let (events, losses) = rig.got();
    let got: Vec<_> = events.iter().map(|e| (e.event.message, e.spots)).collect();
    let heard = |arrival: u64| [Spot::Nowhere, part(0, arrival as Samples * 10), part(0, (arrival as Samples - 48) * 10)];
    assert_eq!(got, [(on(60), heard(1_650)), (on(61), heard(1_660)), (on(62), [Spot::Nowhere, Spot::Nowhere, part(0, 16_720)])]);
    assert_eq!(losses, Losses { paused_notes: 1, ..Losses::default() });
    rig.restart(1, 2_000, 0.0);
    rig.play(2_100, 1.0, 2_300);
    rig.event(2_050, 40, on(64));
    // Before the start's first frame, in the time a frame takes: one sample.
    assert_eq!(rig.spots(), [(on(64), [part(1, 500), part(1, 100), Spot::Pickup { part: 1, position: -38 }])]);
}

/// The master starts again with no Stop between: what arrived before that and would sound after it was silenced by
/// it. As it sounded the note is in neither part, though its frame presents the new one, even past the first block of
/// that (as with a callback shorter than the lookahead); by its arrival it is in the part it was played to.
#[test]
fn a_note_that_would_sound_after_a_restart_with_no_stop_is_in_no_part_as_it_sounded() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_700);
    rig.event(1_820, 170, on(60));
    rig.event(1_690, 100, on(61));
    rig.b.stop(at(1_700), &place, EndedBy::Restart);
    rig.restart(1, 1_700, 0.0);
    rig.play(1_800, 1.0, 2_000);
    let heard = |arrival: Samples| [part(0, arrival * 10), part(0, (arrival - 48) * 10)];
    let got: Vec<_> = rig.spots().into_iter().map(|(message, [sounded, rest @ ..])| (message, sounded, rest)).collect();
    assert_eq!(got, [(on(60), Spot::Nowhere, heard(1_650)), (on(61), part(0, 16_900), heard(1_590))]);
}

/// The frame a stop takes effect at is not heard any more: an event at that very frame waits until it was
/// presented, and is in no part if the stop comes first.
#[test]
fn an_event_at_the_very_frame_of_the_stop_did_not_sound() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_700);
    rig.block(1_700, 17.0);
    rig.event(1_700, 0, on(60));
    rig.event(1_699, 0, on(61));
    rig.b.stop(at(1_700), &place, EndedBy::MasterStop);
    let sounded: Vec<_> = rig.spots().into_iter().map(|(message, spots)| (message, spots[0])).collect();
    assert_eq!(sounded, [(on(60), Spot::Nowhere), (on(61), part(0, 16_990))]);
}

/// Playback went back to 10,000 just before the pass latched there, and the note was played before that, at a later
/// position than the part begins at. It is no pickup: kept there it would lie in the middle of the take.
#[test]
fn what_was_heard_later_in_the_music_than_the_part_begins_is_no_pickup() {
    let mut rig = Rig::new();
    rig.play(1_100, 50.0, 1_300);
    rig.block(1_300, 10.0);
    let _ = rig.got();
    let (_readers, mut events) = rig.staging.stage(2, None).unwrap();
    let press = |frame, message| {
        let event = arrived(frame, 0, message);
        Arrived { event: CapturedEvent { press: true, ..event.event }, owner: 2, ..event }
    };
    rig.b.arrived(press(1_250, on(60)), &place);
    rig.b.arrived(press(1_340, on(61)), &place);
    rig.latch(2, 1_350);
    rig.b.heard(Some((2, Samples::from(DELAY))), RATES);
    rig.play(1_400, 11.0, 1_600);
    let _ = rig.got();
    let mut got = Vec::new();
    events.read(|captured| {
        if let Captured::Event(e) = captured {
            got.push((e.event.message, e.spots[1]))
        }
    });
    assert_eq!(got, [(on(60), Spot::Nowhere), (on(61), Spot::Pickup { part: 0, position: 10_400 })]);
}

/// A key held across a restart. The release of a note played into the pause ends nothing, and a note played
/// on that key while it is still down cannot be placed.
#[test]
fn a_release_from_before_the_restart_ends_no_note_after_it() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_700);
    rig.event(1_300, 0, on(60));
    rig.b.stop(at(1_700), &place, EndedBy::MasterStop);
    rig.event(1_900, 0, on(61));
    rig.event(1_910, 0, on(62));
    rig.restart(1, 2_000, 0.0);
    rig.play(2_100, 1.0, 2_500);
    for (n, message) in [off(60), off(61), on(61), off(61), on(62), off(62), off(62), on(62)].into_iter().enumerate() {
        rig.event(2_100 + 10 * n as u64, 0, message);
    }
    let (events, losses) = rig.got();
    assert_eq!(events.iter().map(|e| e.event.message).collect::<Vec<_>>(), [on(60), on(61), off(61), on(62)]);
    assert_eq!(losses, Losses { paused_notes: 2, unplaced_notes: 1, lost_from: None });
    // All notes off settles a key whose release never comes.
    rig.event(2_200, 0, on(70));
    rig.b.stop(at(2_500), &place, EndedBy::MasterStop);
    rig.restart(2, 3_000, 0.0);
    rig.event(3_000, 0, Message::Control { cc: CC_ALL_NOTES_OFF, value: 0 });
    rig.event(3_010, 0, on(70));
    rig.event(3_020, 0, off(70));
    assert_eq!(rig.got().1.unplaced_notes, 1);
}

/// The start is applied some frames before the first one that presents it. What arrived with the first Clock or
/// after it is at the start; what arrived before the Clock was played into the pause.
#[test]
fn what_is_played_with_the_start_lies_at_the_start() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_700);
    rig.b.stop(at(1_700), &place, EndedBy::MasterStop);
    rig.event(1_980, 0, on(60));
    assert_eq!(rig.got().1.paused_notes, 1);
    rig.restart(1, 2_000, 0.0);
    // Kept by the ring of recent events, and given again: it came with the Clock after all.
    rig.b.replayed(0, arrived(1_980, 0, on(60)).event, &place);
    rig.event(1_990, 10, on(61));
    rig.b.arrived(Arrived { with_clock: false, ..arrived(1_990, 10, on(62)) }, &place);
    rig.event(2_010, 0, off(60));
    rig.play(2_100, 1.0, 2_200);
    let (events, losses) = rig.got();
    let start = [part(1, 0), part(1, 0), Spot::Pickup { part: 1, position: -48 }];
    let got: Vec<_> = events.iter().map(|e| (e.event.message, e.spots)).collect();
    assert_eq!(got[..2], [(on(60), start), (on(61), start)]);
    assert_eq!(got[2], (on(62), [Spot::Nowhere; 3]));
    assert_eq!(got[3].0, off(60), "the release of a note taken into the part is the part's");
    assert_eq!(losses.paused_notes, 0);
}

/// A key still down from before the master's stop, struck again with its next start: which of the two a release
/// belongs to cannot be told, so the second note is reported and does not come into the part.
#[test]
fn a_key_down_across_the_stop_and_struck_with_the_start_is_not_placed() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_700);
    rig.event(1_500, 0, on(60));
    rig.b.stop(at(1_700), &place, EndedBy::MasterStop);
    rig.event(1_980, 0, on(60));
    rig.restart(1, 2_000, 0.0);
    rig.b.replayed(0, arrived(1_980, 0, on(60)).event, &place);
    rig.play(2_100, 1.0, 2_200);
    let (events, losses) = rig.got();
    let notes: Vec<_> = events.iter().map(|e| (e.event.message, e.spots[0])).collect();
    assert_eq!(notes, [(on(60), part(0, 15_000))]);
    assert_eq!(losses.unplaced_notes, 1);
}

/// An event played since the press of a pass that has not latched waits for its latch, and lies before its first
/// frame where playback was then. An event of the pass before does not come into it.
#[test]
fn what_is_played_after_the_press_belongs_to_the_pass_that_latches() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_600);
    let _ = rig.got();
    let (_readers, mut events) = rig.staging.stage(2, None).unwrap();
    rig.event(1_650, 0, on(40));
    let press = |frame, message| {
        let event = arrived(frame, 0, message);
        Arrived { event: CapturedEvent { press: true, ..event.event }, owner: 2, ..event }
    };
    rig.b.arrived(press(1_400, on(60)), &place);
    rig.b.arrived(press(1_450, on(61)), &place);
    rig.b.arrived(press(1_460, off(61)), &place);
    rig.latch(2, 1_500);
    rig.b.heard(Some((2, Samples::from(DELAY))), RATES);
    rig.b.arrived(press(1_550, off(60)), &place);
    rig.block(1_600, 16.0);
    let old = rig.spots();
    assert_eq!(old, [(on(40), [Spot::Nowhere; 3])], "it was not rendered before its pass closed");
    let mut got = Vec::new();
    events.read(|captured| got.push(captured));
    let mut got: Vec<_> = got
        .into_iter()
        .map(|c| match c {
            Captured::Event(e) => (e.order, e.event.message, e.spots[1]),
            Captured::State { .. } => panic!("no controller changed"),
        })
        .collect();
    got.sort_by_key(|e| e.0);
    let pickup = |position| Spot::Pickup { part: 0, position };
    assert_eq!(got, [(0, on(60), pickup(14_000)), (1, on(61), pickup(14_500)), (2, off(61), pickup(14_600)), (3, off(60), part(0, 15_500))]);
}

/// As many events as can wait, and one more: that one is lost, and the frame it was lost at is told. At the close
/// none waits any longer, and the pass after it has nothing of them.
#[test]
fn a_full_waiting_list_says_from_where_events_may_be_missing_and_is_empty_at_the_close() {
    let mut rig = Rig::new();
    let message = |n: usize| if n.is_multiple_of(2) { on((n / 2 % 128) as u8) } else { off((n / 2 % 128) as u8) };
    for n in 0..=WAITING {
        rig.event(5_000 + n as u64, 0, message(n));
    }
    let (events, losses) = rig.got();
    assert_eq!((events.len(), losses.lost_from), (0, Some(5_000 + WAITING as u64)));
    let (_readers, mut next) = rig.staging.stage(2, None).unwrap();
    rig.latch(2, 1_050);
    let (events, losses) = rig.got();
    assert_eq!((events.len(), losses.lost_from), (WAITING, Some(5_000 + WAITING as u64)));
    assert!(events.iter().enumerate().all(|(n, e)| e.order == n as u32 && e.spots == [Spot::Nowhere; 3] && e.event.message == message(n)));
    let mut of_next = 0;
    assert_eq!(next.read(|_| of_next += 1), Losses::default());
    assert_eq!(of_next, 0);
}

/// A pass whose ring nobody reads keeps the first events and says from where the rest is missing.
#[test]
fn a_full_ring_says_from_where_events_may_be_missing() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_600);
    let capacity = crate::midi_capture::CAPACITY;
    let bend = |n: usize| Message::PitchBend { value: (n % 16_384) as u16 };
    for n in 0..capacity + 10 {
        rig.event(1_500 + u64::from(n >= capacity), 0, bend(n));
    }
    let (events, losses) = rig.got();
    assert_eq!((events.len(), losses.lost_from), (capacity, Some(1_501)));
    assert!(events.iter().enumerate().all(|(n, e)| e.event.message == bend(n)));
}

/// A fill that fails gives up what it captured: its events do not count, and its notes are told as not placed, those
/// that waited for a block too.
#[test]
fn a_failed_fill_gives_up_its_notes_and_says_so() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_600);
    rig.event(1_200, 0, on(60));
    assert_eq!(rig.spots().len(), 1);
    rig.b.fill_begins(at(1_600), &place);
    rig.event(1_550, 0, on(61));
    rig.event(1_555, 0, off(61));
    rig.event(1_650, 0, on(62));
    rig.b.fill_ends(false);
    let mut events = 0;
    let losses = rig.events.read(|_| events += 1);
    assert_eq!((events, losses.unplaced_notes), (0, 2));
    let mut records = Vec::new();
    let known = rig.readers[0].read(|r| records.push(r.what));
    assert!(known.closed && !known.engaged());
    assert_eq!(records.last(), Some(&What::Close { why: ClosedBy::Fault }));
}

/// A controller that changed in the pause is written once as the part begins, after what came before it.
#[test]
fn a_controller_changed_in_a_pause_is_the_parts_first_state() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_700);
    let bend = Message::PitchBend { value: 1 };
    rig.b.arrived(Arrived { wrote: Some(7), ..arrived(1_600, 0, bend) }, &place);
    rig.b.stop(at(1_700), &place, EndedBy::MasterStop);
    rig.b.arrived(Arrived { wrote: Some(8), ..arrived(1_900, 0, bend) }, &place);
    assert_eq!((rig.b.capture.wrote_before, rig.b.capture.wrote), (7, 8), "what is newer than the stop is written at the start");
    rig.restart(1, 2_000, 0.0);
    let entry = StreamEntry { stream: 1, channel: 0, message: bend, order: 8 };
    rig.b.state(entry);
    rig.b.fill_ends(true);
    let mut got = Vec::new();
    rig.events.read(|captured| got.push(captured));
    assert_eq!(got.len(), 2, "the one in the pause is not an event: {got:?}");
    assert_eq!(got[1], Captured::State { part: 1, order: 1, entry });
}
