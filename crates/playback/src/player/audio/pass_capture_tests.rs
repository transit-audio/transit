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

    /// One message of an input that is routed to these tracks: a copy for each, one after the other.
    fn routed(&mut self, tracks: &[u64], frame: u64, message: Message) {
        for &track in tracks {
            self.b.arrived(on_track(track, arrived(frame, 0, message)), &place);
        }
    }

    /// The tracks, messages and places as it sounded of what is given out.
    fn by_track(&mut self) -> Vec<(u64, Message, Spot)> {
        self.got().0.into_iter().map(|e| (e.event.track.0, e.event.message, e.spots[0])).collect()
    }

    /// What is given out once the fill is over.
    fn got(&mut self) -> (Vec<PassEvent>, Option<u64>) {
        self.b.fill_ends(true);
        let mut out = Vec::new();
        let lost = self.events.read(|captured| match captured {
            Captured::Event(event) => out.push(event),
            other => panic!("neither a controller changed nor a fill failed: {other:?}"),
        });
        out.sort_by_key(|e| e.order);
        (out, lost)
    }

    fn spots(&mut self) -> Vec<(Message, [Spot; 3])> {
        self.got().0.into_iter().map(|e| (e.event.message, e.spots)).collect()
    }
}

/// `event` on its way to another track.
fn on_track(track: u64, event: Arrived) -> Arrived {
    Arrived { event: CapturedEvent { track: transit_model::TrackId(track), ..event.event }, ..event }
}

/// What tracks `tracks` hold of `messages`, a copy for each.
fn each(tracks: &[u64], messages: &[(Message, Spot)]) -> Vec<(u64, Message, Spot)> {
    messages.iter().flat_map(|(message, spot)| tracks.iter().map(move |track| (*track, *message, *spot))).collect()
}

/// `frame` is where it is delivered, `lead` frames after it arrived, for ticket 1. A frame is a nanosecond.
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
    Arrived { event, host_ns: frame - u64::from(lead), owner: 1, admitted: true, wrote: None, with_clock: true }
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
/// arrives after it, but did not sound; what is played into the pause is in no part; what is played right after the
/// start was heard before it.
#[test]
fn a_pause_keeps_what_was_heard_before_it_and_says_of_the_rest_that_it_is_in_no_part() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_700);
    rig.block(1_700, 17.0);
    rig.event(1_750, 100, on(60));
    rig.b.stop(at(1_700), &place, EndedBy::MasterStop);
    rig.event(1_760, 100, on(61));
    rig.event(1_800, 80, on(62));
    rig.event(1_900, 80, on(63));
    let heard = |arrival: u64| [Spot::Nowhere, part(0, arrival as Samples * 10), part(0, (arrival as Samples - 48) * 10)];
    assert_eq!(rig.got(), (Vec::new(), None), "each may have come with the next start, which is not there yet");
    rig.restart(1, 2_000, 0.0);
    rig.play(2_100, 1.0, 2_300);
    let of_the_pause =
        [(on(60), heard(1_650)), (on(61), heard(1_660)), (on(62), [Spot::Nowhere, Spot::Nowhere, part(0, 16_720)]), (on(63), [Spot::Nowhere; 3])];
    assert_eq!(rig.spots(), of_the_pause, "each says where it is for each way of placing it, the one that is in none too");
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

/// With no Stop before it the start's Clock arrives while the part before still plays. A note that came with the Clock is
/// at the new part's start as it sounded, wherever it would have come out; by its arrival it is in the part that
/// played. One that came before the Clock stays as it is.
#[test]
fn a_note_that_came_with_a_restart_without_a_stop_is_at_the_new_parts_start() {
    // The delay to what was heard may not be known before the restart is over: then every one of them still waits.
    for known in [true, false] {
        let mut rig = Rig::new();
        if !known {
            rig.b.heard(None, RATES);
        }
        rig.play(1_100, 11.0, 1_700);
        for (n, frame) in [1_650, 1_690, 1_720, 1_820].into_iter().enumerate() {
            rig.event(frame, (frame - 1_640) as u32, on(60 + n as u8));
            rig.event(frame, (frame - 1_639) as u32, on(70 + n as u8));
        }
        rig.b.stop(at(1_700), &place, EndedBy::Restart);
        rig.restart(1, 1_700, 0.0);
        rig.b.take_with_start(1_640, &place);
        rig.b.heard(Some((1, Samples::from(DELAY))), RATES);
        rig.play(1_800, 1.0, 2_000);
        let sounded = [part(0, 16_500), part(0, 16_900), part(1, 0), part(1, 0)];
        let before = [part(0, 16_500), part(0, 16_900), Spot::Nowhere, Spot::Nowhere];
        let mut expected = Vec::new();
        for n in 0..4 {
            expected.push((on(60 + n), [sounded[usize::from(n)], part(0, 16_400), part(0, 15_920)]));
            expected.push((on(70 + n), [before[usize::from(n)], part(0, 16_390), part(0, 15_910)]));
        }
        assert_eq!(rig.spots(), expected, "the delay is known: {known}");
    }
}

/// The recording ends while the master stands: what was played in the pause is given out as in no part.
#[test]
fn a_note_of_a_pause_that_ends_with_the_recording_is_given_out() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_700);
    rig.b.stop(at(1_700), &place, EndedBy::MasterStop);
    rig.event(1_900, 0, on(60));
    rig.b.close(at(2_000), &place, ClosedBy::Stop);
    assert_eq!(rig.spots(), [(on(60), [Spot::Nowhere; 3])]);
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
    rig.b.close(at(1_800), &place, ClosedBy::Stop);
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

/// A key held across a restart, others struck in the pause and held into the next part. Every message of that part is
/// given out with its own place, whatever came before it on its key: an attack is never given up for a release that
/// is missing. Which attack a release ends is settled as the take is built.
#[test]
fn no_attack_after_a_restart_is_given_up_for_a_release_that_is_missing() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_700);
    rig.event(1_300, 0, on(60));
    rig.b.stop(at(1_700), &place, EndedBy::MasterStop);
    rig.event(1_900, 0, on(61));
    rig.event(1_910, 0, on(62));
    rig.restart(1, 2_000, 0.0);
    rig.play(2_100, 1.0, 2_500);
    let after = [on(60), off(60), off(61), on(61), off(61), on(62), on(62), off(62)];
    for (n, message) in after.into_iter().enumerate() {
        rig.event(2_100 + 10 * n as u64, 0, message);
    }
    let (events, losses) = rig.got();
    let sounded: Vec<_> = events.iter().map(|e| (e.event.message, e.spots[0])).collect();
    let mut expected = vec![(on(60), part(0, 13_000)), (on(61), Spot::Nowhere), (on(62), Spot::Nowhere)];
    expected.extend(after.into_iter().enumerate().map(|(n, message)| (message, part(1, 1_000 + 100 * n as Samples))));
    assert_eq!(sounded, expected);
    assert_eq!(losses, None);
}

/// A key struck just before the master's first start and held into the take was kept while Record waited, and is given
/// to the first part. Each track the input is routed to has the note and its release.
#[test]
fn a_key_held_into_the_first_part_is_whole_on_every_track_of_its_input() {
    for tracks in [&[1][..], &[1, 2], &[1, 2, 3]] {
        let mut rig = Rig::new();
        for &track in tracks {
            rig.b.replayed(990, on_track(track, arrived(990, 0, on(60))).event, &place);
        }
        rig.routed(tracks, 1_050, off(60));
        rig.play(1_100, 11.0, 1_200);
        assert_eq!(rig.by_track(), each(tracks, &[(on(60), part(0, 10_000)), (off(60), part(0, 10_500))]));
    }
}

/// A key struck after the press was seen and before its pass latched, and held over the latch: the same.
#[test]
fn a_key_struck_before_the_latch_is_whole_on_every_track_of_its_input() {
    for tracks in [&[1][..], &[1, 2]] {
        let mut rig = Rig::new();
        rig.play(1_100, 11.0, 1_600);
        let _ = rig.got();
        let (_readers, mut events) = rig.staging.stage(2, None).unwrap();
        for (frame, message) in [(1_450, on(60)), (1_550, off(60))] {
            if frame == 1_550 {
                rig.latch(2, 1_500);
                rig.b.heard(Some((2, Samples::from(DELAY))), RATES);
            }
            for &track in tracks {
                let event = on_track(track, arrived(frame, 0, message));
                rig.b.arrived(Arrived { event: CapturedEvent { press: true, ..event.event }, owner: 2, ..event }, &place);
            }
        }
        rig.block(1_600, 16.0);
        let _ = rig.got();
        let mut got = Vec::new();
        let losses = events.read(|captured| {
            if let Captured::Event(e) = captured {
                got.push((e.order, e.event.track.0, e.event.message, e.spots[0]))
            }
        });
        got.sort_by_key(|e| e.0);
        let got: Vec<_> = got.into_iter().map(|(_, track, message, spot)| (track, message, spot)).collect();
        let pickup = Spot::Pickup { part: 0, position: 14_500 };
        assert_eq!(got, each(tracks, &[(on(60), pickup), (off(60), part(0, 15_500))]));
        assert_eq!(losses, None);
    }
}

/// A key struck with the master's restart, before the callback saw it: each track has the note once, in the part that
/// began. One struck before the Clock is of the pause, and in no part, once for each track.
#[test]
fn a_key_struck_with_the_restart_is_in_the_part_on_every_track_of_its_input() {
    for tracks in [&[1][..], &[1, 2]] {
        let mut rig = Rig::new();
        rig.play(1_100, 11.0, 1_700);
        rig.b.stop(at(1_700), &place, EndedBy::MasterStop);
        rig.routed(tracks, 1_970, on(59));
        rig.routed(tracks, 1_980, on(60));
        rig.restart(1, 2_000, 0.0);
        rig.b.take_with_start(1_980, &place);
        rig.routed(tracks, 2_050, off(60));
        rig.play(2_100, 1.0, 2_200);
        let (events, losses) = rig.got();
        let got: Vec<_> = events.into_iter().map(|e| (e.event.track.0, e.event.message, e.spots[0])).collect();
        assert_eq!(got, each(tracks, &[(on(59), Spot::Nowhere), (on(60), part(1, 0)), (off(60), part(1, 500))]));
        assert_eq!(losses, None);
    }
}

/// With a pause shorter than what was heard late, a note played with the restart was still heard before the stop. It is
/// given out once: at the start of the part that began, and as heard in the part before it, where that instant lies.
#[test]
fn a_note_played_with_the_restart_is_given_out_once() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_700);
    rig.b.stop(at(1_700), &place, EndedBy::MasterStop);
    rig.event(1_730, 0, on(60));
    rig.restart(1, 1_740, 0.0);
    rig.b.take_with_start(1_730, &place);
    rig.play(1_840, 1.0, 2_040);
    let start = [part(1, 0), part(1, 0), part(0, 16_920)];
    let (events, losses) = rig.got();
    let got: Vec<_> = events.iter().map(|e| (e.event.message, e.spots)).collect();
    assert_eq!((got, losses), (vec![(on(60), start)], None));
}

/// The start is applied some frames before the first one that presents it. What arrived with the first Clock or
/// after it is at the start; what arrived before the Clock was played into the pause.
#[test]
fn what_is_played_with_the_start_lies_at_the_start() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_700);
    rig.b.stop(at(1_700), &place, EndedBy::MasterStop);
    rig.event(1_980, 0, on(60));
    assert_eq!(rig.got(), (Vec::new(), None), "whether it was played with the start is not known yet");
    rig.restart(1, 2_000, 0.0);
    rig.b.take_with_start(1_980, &place);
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
    assert_eq!((got.len(), losses), (4, None), "the note played with the start is given out once");
}

/// A key still down from before the master's stop, struck again with its next start: both notes are kept, the first in
/// the part that ended and the second at the start of the next.
#[test]
fn a_key_down_across_the_stop_and_struck_with_the_start_is_in_both_parts() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_700);
    rig.event(1_500, 0, on(60));
    rig.b.stop(at(1_700), &place, EndedBy::MasterStop);
    rig.event(1_980, 0, on(60));
    rig.restart(1, 2_000, 0.0);
    rig.b.take_with_start(1_980, &place);
    rig.play(2_100, 1.0, 2_200);
    let (events, losses) = rig.got();
    let notes: Vec<_> = events.iter().map(|e| (e.event.message, e.spots[0])).collect();
    assert_eq!(notes, [(on(60), part(0, 15_000)), (on(60), part(1, 0))]);
    assert_eq!(losses, None);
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
            other => panic!("neither a controller changed nor a fill failed: {other:?}"),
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
    assert_eq!((events.len(), losses), (0, Some(5_000 + WAITING as u64)));
    let (_readers, mut next) = rig.staging.stage(2, None).unwrap();
    rig.latch(2, 1_050);
    let (events, losses) = rig.got();
    assert_eq!((events.len(), losses), (WAITING, Some(5_000 + WAITING as u64)));
    assert!(events.iter().enumerate().all(|(n, e)| e.order == n as u32 && e.spots == [Spot::Nowhere; 3] && e.event.message == message(n)));
    let mut of_next = 0;
    assert_eq!(next.read(|_| of_next += 1), None);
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
    assert_eq!((events.len(), losses), (capacity, Some(1_501)));
    assert!(events.iter().enumerate().all(|(n, e)| e.event.message == bend(n)));
}

/// A fill that fails gives up what it captured: its events do not count, and each of its notes is told as given up,
/// for its own track, those that waited for a block too.
#[test]
fn a_failed_fill_gives_up_its_notes_and_says_of_which_tracks() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_600);
    rig.event(1_200, 0, on(60));
    assert_eq!(rig.spots().len(), 1);
    rig.b.fill_begins(at(1_600), &place);
    rig.routed(&[1, 2], 1_550, on(61));
    rig.routed(&[1, 2], 1_555, off(61));
    rig.routed(&[2], 1_650, on(62));
    rig.routed(&[2], 1_660, off(62));
    rig.b.fill_ends(false);
    let mut given = Vec::new();
    assert_eq!(rig.events.read(|captured| given.push(captured)), None);
    assert_eq!(given, [1, 2, 2].map(|track| Captured::GivenUp(transit_model::TrackId(track))));
    assert!(rig.b.capture.waiting.is_empty(), "the next recording has all the room");
    assert_eq!(rig.events.read(|captured| panic!("given again: {captured:?}")), None);
    let mut records = Vec::new();
    let known = rig.readers[0].read(|r| records.push(r.what));
    assert!(known.closed && !known.engaged());
    assert_eq!(records.last(), Some(&What::Close { why: ClosedBy::Fault }));
}

/// More was played in the fill that failed than there is room for: that is said too.
#[test]
fn a_failed_fill_says_from_where_notes_may_be_missing() {
    let mut rig = Rig::new();
    rig.play(1_100, 11.0, 1_600);
    let _ = rig.got();
    rig.b.fill_begins(at(1_600), &place);
    for _ in 0..=crate::midi_capture::CAPACITY {
        rig.event(1_550, 0, on(61));
    }
    rig.b.fill_ends(false);
    let mut given = 0;
    assert_eq!(rig.events.read(|_| given += 1), Some(1_550));
    assert_eq!(given, crate::midi_capture::CAPACITY);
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
