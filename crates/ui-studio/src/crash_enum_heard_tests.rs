//! ADR 0073 amendment 2026-12-13, test 8.1 (the crash-prefix enumeration) at a nonzero HEARD
//! shift, `D_L`.
//!
//! **Audio.** A punch in on the fly recorded HEARD, its take placed by `D_L` (the same 240 samples as
//! the return's figure): the return's four scripts and plans ([`crate::crash_enum_return_tests`])
//! with the take's reference HEARD. A crash before the shift was latched recovers the take at 0 and
//! says the plug-in-delay sentence (rule 3.12), never the return's.
//!
//! **MIDI.** A HEARD MIDI pass's journal (its track placed by arrival less `D_L`), written by the REAL
//! `midi_journal::Writer` in the host's order and cut at every line boundary and torn inside every
//! line, under a plan naming it and one finding it by the pass's identity, for each header the host
//! can write: the shift known at the first update (`shifts`); `D_L` arriving later (`pending`, then
//! the one latched line between the records); `D_L` never arriving (`pending`, no line). The oracle is
//! absolute: each note at the latch plus its arrival less the shift when the shift is in the journal
//! read so far, else at its arrival, said with the missing-shift sentence once when a note is placed.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::crash_enum_audio_tests::{BOUNDARY, LATCH, LEAD, OUTPUT_FRAME, PASS, RATE, SCRIPT, TRANSPORT};
use crate::crash_enum_journal_tests::{Plan, cuts, ids, recover_with};
use crate::crash_enum_return_tests::{PLANS, Plan as AudioPlan, STRETCH, decision, enumerate};
use std::path::Path;
use transit_audio_io::take_origin::flags;
use transit_engine::io::Recording;
use transit_engine::midi_journal::{EXTENSION, Header, Latch, Latched, Record, Writer, cut_off_note};
use transit_engine::midi_take::Msg;
use transit_engine::take_placement::{LatchId, MISSING_SHIFT_NOTE, Reference, TrackShift};
use transit_model::{PassId, TrackId};

#[test]
fn every_prefix_of_a_heard_punch_recovers_where_the_live_take_lands() {
    let (n, _) = enumerate("heard", Reference::Heard, &decision(LEAD, 0), &SCRIPT, &PLANS);
    assert_eq!(n, 26 * PLANS.len(), "26 crash points against every plan (exact)");
}

#[test]
fn every_prefix_of_a_heard_punch_crossing_the_latch_recovers_where_the_live_take_lands() {
    let (n, _) = enumerate("heard-edge", Reference::Heard, &decision(LEAD, 0), &BOUNDARY, &PLANS);
    assert_eq!(n, 19 * PLANS.len(), "19 crash points against every plan (exact)");
}

#[test]
fn every_prefix_of_a_heard_punch_crossing_the_shifts_stretch_recovers_where_the_live_take_lands() {
    let (n, _) = enumerate("heard-stretch", Reference::Heard, &decision(LEAD, 0), &STRETCH, &PLANS);
    assert_eq!(n, 21 * PLANS.len(), "21 crash points against every plan (exact)");
}

#[test]
fn every_prefix_of_a_heard_punch_whose_lead_was_refused_recovers_at_its_shifted_latch() {
    use crate::crash_enum_return_tests::Plan as P;
    let steps = [
        transit_playback::record::write_log::Step::Publish,
        transit_playback::record::write_log::Step::Audio(1),
        transit_playback::record::write_log::Step::Audio(299),
        transit_playback::record::write_log::Step::Header,
        transit_playback::record::write_log::Step::Audio(300),
        transit_playback::record::write_log::Step::Header,
    ];
    let plans: [AudioPlan; 5] = [P::Prepared, P::Unlatched, P::ShiftOnly, P::DecisionOnly, P::Missing];
    let (n, _) = enumerate("heard-lost", Reference::Heard, &decision(0, flags::PRESS_LOST), &steps, &plans);
    assert_eq!(n, 16 * plans.len(), "every crash point against every plan (exact)");
}

/// The HEARD MIDI track's `D_L`, in samples (device and session at one rate).
const D_L: i64 = 100;

/// The header the host wrote for the pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Head {
    /// `D_L` known at the first update: the shift in the header.
    Shifted,
    /// `D_L` arrived after the second record: `pending`, then the latched line.
    Latched,
    /// `D_L` never arrived before the crash: `pending`, no line.
    Unlatched,
}

/// A line after the header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Record,
    Latched,
}

/// The pass's notes: (delivery since the latch, lookahead, pitch, on). The third arrives 150 frames
/// before its delivery.
const NOTES: [(i64, u32, u8, bool); 4] = [(200, 0, 60, true), (700, 0, 60, false), (1_000, 150, 64, true), (1_500, 0, 64, false)];

fn journal_bytes(dir: &Path, keys: TrackId, head: Head) -> (Vec<u8>, Vec<usize>, Vec<Kind>) {
    let path = dir.join(format!("{head:?}.{EXTENSION}"));
    let latch = Latch { output_frame: OUTPUT_FRAME, position: LATCH, device_rate: RATE, session_rate: RATE };
    let plan = Recording { count_in: Some(0), pass_id: Some(PassId::from_bits(PASS)), ..Recording::new(LATCH) };
    let header =
        Header::new(latch, &plan, None, vec![keys]).with_latch(LatchId { transport: TRANSPORT, output_frame: OUTPUT_FRAME }).with_arrival(vec![keys]);
    let shift = vec![TrackShift { track: keys, shift: D_L }];
    let header = if head == Head::Shifted { header.with_shifts(shift.clone()) } else { header.with_pending(vec![keys]) };
    let mut w = Writer::new(path.clone());
    let mut kinds = Vec::new();
    for (i, &(at, lead, pitch, on)) in NOTES.iter().enumerate() {
        let msg = if on { Msg::NoteOn { pitch, velocity: 90 } } else { Msg::NoteOff { pitch, velocity: 0 } };
        let frame = u64::try_from(i64::try_from(OUTPUT_FRAME).unwrap() + at).unwrap();
        let r = Record { frame, track: keys, channel: 0, approximate: false, msg, lead, tempo_shift: 0, unmapped: false, press: false };
        w.append(&header, &[r], i + 1).unwrap();
        kinds.push(Kind::Record);
        if i == 1 && head == Head::Latched {
            w.latch(&header, &Latched { latched: shift.clone(), press: Vec::new() }).unwrap();
            kinds.push(Kind::Latched);
        }
    }
    w.flush().unwrap();
    drop(w);
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let ends: Vec<usize> = bytes.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i + 1).collect();
    assert_eq!(ends.len(), 1 + kinds.len(), "{head:?}: the header and one line per record and latched line");
    (bytes, ends, kinds)
}

/// The notes the first `records` records place at their arrival less `shift`; a note whose release
/// is not among them ends a quarter second after the last placed event.
fn expected_notes(records: usize, shift: i64) -> Vec<(i64, u8, i64)> {
    let kept: Vec<(i64, u8, bool)> = NOTES[..records].iter().map(|&(at, lead, pitch, on)| (at - i64::from(lead), pitch, on)).collect();
    let stop = kept.iter().map(|n| n.0).max().map_or(0, |m| m + i64::from(RATE) / 4);
    let mut v: Vec<_> = kept
        .iter()
        .filter(|n| n.2)
        .map(|&(at, pitch, _)| {
            let end = kept.iter().find(|m| !m.2 && m.1 == pitch && m.0 > at).map_or(stop, |m| m.0);
            (LATCH + at - shift, pitch, end - at)
        })
        .collect();
    v.sort_unstable();
    v
}

/// Every cut of `head`'s journal under the plans that associate it with the pass, checked; returns
/// the recoveries made.
fn enumerate_midi(head: Head) -> usize {
    let probe = transit_test_support::TestDir::new(&format!("crash-enum-heard-{head:?}-probe"));
    std::fs::create_dir_all(&*probe).unwrap();
    let (keys, _) = ids();
    let (whole, ends, kinds) = journal_bytes(&probe, keys, head);
    let mut n = 0;
    for (kept, lines, torn) in cuts(&ends) {
        let torn = torn && kept > 0;
        for plan in [Plan::Named, Plan::Found] {
            let tag = format!("heard-{head:?}-{kept}-{plan:?}");
            let r = recover_with(&tag, plan, &whole[..kept], None);
            let ctx = format!("{tag}: {kept} bytes, {lines} whole lines, torn {torn}: {r:?}");
            n += 1;
            let header = lines > 0 || (kept > 0 && kept == whole.iter().position(|b| *b == b'\n').unwrap());
            if !header {
                assert!(r.notes.is_empty() && r.midi_clips == 0, "{ctx}");
                continue;
            }
            assert!(r.refused.is_none(), "{ctx}");
            let body = &kinds[..lines.saturating_sub(1)];
            let records = body.iter().filter(|k| **k == Kind::Record).count();
            let shifted = head == Head::Shifted || body.contains(&Kind::Latched);
            let expected = expected_notes(records, if shifted { D_L } else { 0 });
            assert_eq!(r.notes, expected, "each complete record at its arrival less the shift the journal holds: {ctx}");
            let missing = !shifted && records > 0;
            let once = |s: &str| r.said.iter().filter(|m| m.as_str() == s).count();
            assert_eq!(once(MISSING_SHIFT_NOTE), usize::from(missing), "the missing shift said once exactly when it is not in the journal: {ctx}");
            assert_eq!(once(&cut_off_note(records)), usize::from(torn), "the cut-off said once exactly when the last line is torn: {ctx}");
            assert_eq!(r.said.len(), usize::from(torn) + usize::from(missing), "nothing else said: {ctx}");
        }
    }
    n
}

/// How many cuts a journal with `body` lines after its header has (as group 2's).
fn cut_count(body: usize) -> usize {
    4 + 2 * body
}

#[test]
fn every_prefix_of_a_heard_midi_journal_with_its_shift_in_the_header_recovers_at_arrival_less_the_shift() {
    assert_eq!(enumerate_midi(Head::Shifted), 2 * cut_count(4));
}

#[test]
fn every_prefix_of_a_heard_midi_journal_whose_shift_followed_in_its_line_recovers_shifted_from_that_line_on() {
    assert_eq!(enumerate_midi(Head::Latched), 2 * cut_count(5));
}

#[test]
fn every_prefix_of_a_heard_midi_journal_whose_shift_never_came_recovers_at_arrival_and_says_so() {
    assert_eq!(enumerate_midi(Head::Unlatched), 2 * cut_count(4));
}
