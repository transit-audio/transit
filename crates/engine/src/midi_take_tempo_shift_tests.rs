//! A shifted track's events recorded while a clock at another tempo than the session's was followed: each
//! is placed at `offset - (shift + tempo_shift)`, and what is kept is decided on `offset`, as for the
//! shift alone.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::take_placement::TrackShift;

const T: TrackId = TrackId(1);
/// The default session is 120 BPM at 48 kHz: a tick is 25 samples. The followed clock is at 150 BPM, so
/// the 2,400 samples of the shift were 3,000 of the session.
const SHIFT: Samples = 2_400;
const MORE: Samples = 600;

fn ev(offset: Samples, tempo_shift: Samples, msg: Msg) -> RecEvent {
    RecEvent { track: T, channel: 0, offset, tempo_shift, msg }
}
fn on(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, MORE, Msg::NoteOn { pitch, velocity: 90 })
}
fn off(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, MORE, Msg::NoteOff { pitch, velocity: 0 })
}
fn cut(stop: Samples) -> Cut {
    Cut { start: 96_000, pass: None, punch: None, stop, count_in: Some(0) }
}
fn build(events: &[RecEvent], stop: Samples, shift: Samples, press: &[crate::take_placement::LeadPiece]) -> Vec<Built> {
    let s = transit_model::Session::default();
    let press = [(T, press.to_vec())];
    let (cut, end) = (cut(stop), events_end(events, stop));
    let (built, _, _) = build_takes(&s.tempo, s.sample_rate, events, &cut, None, end, None, Shifts(&[TrackShift { track: T, shift }]), &press);
    built.into_iter().map(|(b, _)| b).collect()
}
fn notes(b: &Built) -> Vec<(u8, i64, i64)> {
    b.sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect()
}

/// A note at 10,000 is placed at 7,000; one at 2,700, after the latch and inside the 3,000, is kept
/// hidden before the clip; the note still held at Stop (48,000) ends where Stop was heard, 45,000.
/// Controls: placing by the shift alone puts them 24 ticks later; deciding what is kept on the placed
/// position drops the note at 2,700.
#[test]
fn a_heard_track_is_placed_by_the_shift_and_the_tempo_it_was_recorded_at() {
    let events = [on(2_700, 60), off(2_900, 60), on(10_000, 62), off(12_000, 62), on(20_000, 64)];
    let built = build(&events, 48_000, SHIFT, &[]);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(96_000, 96_000 + 45_000), "from the latch to Stop where heard");
    assert_eq!(notes(&built[0]), vec![(60, -12, 8), (62, 280, 80), (64, 680, 1_120)]);
}

/// A track with no shift is placed where its events were played: the tempo shift is the shift's only.
#[test]
fn a_track_with_no_shift_reads_no_tempo_shift() {
    let with = build(&[on(10_000, 62), off(12_000, 62)], 48_000, 0, &[]);
    assert_eq!(notes(&with[0]), vec![(62, 400, 80)]);
    assert_eq!(with[0].range, Range::new(96_000, 144_000));
}

/// A take whose lead is visible (played between the Record press and the latch, 1,000 samples here)
/// starts early enough to hold a note the tempo shift places before the lead's start. Control: the clip
/// left at the lead's start drops the note.
#[test]
fn a_note_placed_before_the_visible_lead_is_kept() {
    // The lead's piece, walked back by the shift: it ends where the take begins there.
    let piece = [crate::take_placement::LeadPiece { at: 96_000 - 1_000 - SHIFT, len: 1_000 }];
    let more = |e: RecEvent| RecEvent { tempo_shift: 1_500, ..e };
    let built = build(&[more(on(200, 60)), more(off(700, 60)), more(on(10_000, 62)), more(off(12_000, 62))], 48_000, SHIFT, &piece);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range.start, 96_000 + 200 - 3_900, "from its first note on");
    assert_eq!(notes(&built[0]), vec![(60, 0, 20), (62, 392, 80)]);
}

/// The take that lies wholly before the latch is said where it was heard, and a controller heard before a
/// punch-in's latch is the state the take enters with.
#[test]
fn the_lead_line_and_the_entry_state_read_the_tempo_shift() {
    let lead = [on(2_500, 60), off(2_900, 60)];
    let shifts = [TrackShift { track: T, shift: SHIFT }];
    assert_eq!(lead_only(&lead, &cut(5_000), Shifts(&shifts), 5_000), vec![(T, -500, 400)]);
    let events = [ev(2_700, MORE, Msg::Cc { cc: 1, value: 50 }), on(10_000, 64), off(12_000, 64)];
    let mut built = build(&events, 48_000, SHIFT, &[]);
    let plan = crate::io::Recording { count_in: Some(0), punch_in: true, ..crate::io::Recording::new(96_000) };
    crate::punch_edges::entry(&mut built, &plan, &events, &[], Shifts(&shifts));
    assert_eq!(built[0].sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect::<Vec<_>>(), vec![(-12, 50), (0, 50)]);
}

/// The journal carries it, so a take recovered after a crash lies where Stop would have put it. A record
/// without one writes the line it wrote before, and an old line reads as none.
#[test]
fn a_journal_record_carries_the_tempo_shift() {
    use crate::midi_journal::{Header, Journal, Latch, Record};
    let plan = crate::io::Recording::new(96_000);
    let latch = Latch { output_frame: 10_000, position: 96_000, device_rate: 48_000, session_rate: 48_000 };
    let header = Header::new(latch, &plan, None, vec![T]).with_arrival(vec![T]).with_shifts(vec![TrackShift { track: T, shift: SHIFT }]);
    let msg = Msg::NoteOn { pitch: 62, velocity: 90 };
    let plain = Record { frame: 20_160, track: T, channel: 0, approximate: false, msg, lead: 160, tempo_shift: 0, unmapped: false, press: false };
    let line = serde_json::to_string(&plain).unwrap();
    assert!(!line.contains("tempo_shift"), "{line}");
    assert_eq!(serde_json::from_str::<Record>(&line).unwrap(), plain);
    let record = Record { tempo_shift: 600, ..plain };
    let read: Record = serde_json::from_str(&serde_json::to_string(&record).unwrap()).unwrap();
    let journal = Journal { header, records: vec![read], overruns: Vec::new(), snapshot: Vec::new(), parts: Default::default(), truncated: false };
    assert_eq!(journal.events(), vec![on(10_000, 62)]);
}
