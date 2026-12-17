//! The press lead through the transport history (ADR 0073 rule 3.13): pieces across a loop wrap,
//! the mapping depth past the live history's 64 segments, the shift walked back, no allocation on
//! the audio thread's side.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::super::{History, Rate, Timeline};
use super::*;
use crate::device_clock::{ClockKey, Direction};

const KEY: ClockKey = ClockKey { generation: 9, domain: 109, direction: Direction::Output };

/// A playing 1:1 timeline from session sample `at` (output frame 0), looping over `looped`.
fn timeline(at: i64, looped: Option<(i64, i64)>) -> Timeline {
    let one = Rate::new(1, 1).unwrap();
    let mut t = Timeline::new(KEY, 1, 0, 0, one).unwrap();
    t.change(2, Some(at), one, true, looped).unwrap();
    t
}

/// Advance `t` by `frames` in blocks of `block`, into the live history and, once begun, the copy.
fn run(t: &mut Timeline, history: &mut History, copy: Option<&mut PressCopy>, frames: u64, block: u32) {
    let mut copy = copy;
    let mut left = frames;
    while left > 0 {
        let n = left.min(u64::from(block)) as u32;
        t.advance(n, |s| {
            history.push(s).unwrap();
            if let Some(copy) = copy.as_deref_mut() {
                copy.push(s);
            }
        })
        .unwrap();
        left -= u64::from(n);
    }
}

fn published(copy: &PressCopy, live: &History) -> Vec<LeadSegment> {
    copy.segments().chain(live.segments.iter().take(live.len).flatten()).map(LeadSegment::from).collect()
}

/// Rule 3.13's example: loop [48,000, 96,000), press at 95,000, latch at 48,100: a piece at 95,000 of
/// 1,000 samples in the lap before, and one at 48,000 of 100 samples, contiguous with the take.
#[test]
fn the_press_lead_across_a_wrap_is_pieces_at_95000_and_48000() {
    let mut t = timeline(94_000, Some((48_000, 96_000)));
    let mut history = History::default();
    let mut copy = PressCopy::default();
    // The press is seen at output frame 768 (a block boundary); it presented 95,000 at frame 1,000.
    run(&mut t, &mut history, None, 768, 256);
    copy.begin(&history);
    run(&mut t, &mut history, Some(&mut copy), 2_100 - 768, 256);
    // The latch: output frame 2,100 presents 48,100.
    assert_eq!(t.next_output(), 2_100);
    assert_eq!(t.position().unwrap().sample, 48_100);
    let pieces = lead_pieces(&published(&copy, &history), 2_100, 48_100, 1_100, 0);
    assert_eq!(pieces, Pieces { pieces: vec![(95_000, 1_000), (48_000, 100)], approximate: false });
    assert_ne!(pieces.pieces[0].0, 48_100 - 1_100, "linear subtraction would give 47,000");
}

/// The shift walked back through the history, not subtracted: with 200 frames of shift the lead's
/// frames take the positions output frames 200 earlier presented, here all in the lap before.
#[test]
fn an_injected_shift_walks_back_through_the_history() {
    let mut t = timeline(94_000, Some((48_000, 96_000)));
    let mut history = History::default();
    let mut copy = PressCopy::default();
    run(&mut t, &mut history, None, 512, 256);
    copy.begin(&history);
    run(&mut t, &mut history, Some(&mut copy), 2_100 - 512, 256);
    let pieces = lead_pieces(&published(&copy, &history), 2_100, 48_100, 1_100, 200);
    assert_eq!(pieces, Pieces { pieces: vec![(94_800, 1_100)], approximate: false });
    assert_ne!(pieces.pieces[0].0, 48_100 - 200 - 1_100, "linear subtraction would give 46,800");
}

/// A 64-sample loop, a 40 ms lead (1,920 frames) and an injected 50 ms shift (2,400 frames): the
/// range crosses about 67 boundaries, more than the live history keeps. The copy taken at the press
/// maps it all: every sample placed, each piece inside the loop, nothing approximate. The live
/// history alone does not (the control below).
#[test]
fn a_lead_and_shift_across_more_than_64_boundaries_are_mapped_by_the_press_copy() {
    let (lead, shift) = (1_920u64, 2_400u64);
    let mut t = timeline(1_000, Some((1_000, 1_064)));
    let mut history = History::default();
    let mut copy = PressCopy::default();
    run(&mut t, &mut history, None, 8_000, 32);
    copy.begin(&history);
    run(&mut t, &mut history, Some(&mut copy), lead, 32);
    let latch = t.next_output();
    let sample = t.position().unwrap().sample;
    let pieces = lead_pieces(&published(&copy, &history), latch, sample, lead, shift);
    assert!(!pieces.approximate, "{pieces:?}");
    assert_eq!(pieces.pieces.iter().map(|p| p.1).sum::<i64>(), lead as i64, "every sample placed");
    assert!(pieces.pieces.iter().all(|&(at, len)| at >= 1_000 && at + len <= 1_064), "{pieces:?}");
    assert!(pieces.pieces.len() > 30, "cut at every wrap: {}", pieces.pieces.len());

    let live_only: Vec<LeadSegment> = history.segments.iter().take(history.len).flatten().map(LeadSegment::from).collect();
    let control = lead_pieces(&live_only, latch, sample, lead, shift);
    assert!(control.approximate, "the live history alone cannot map it");
}

/// A press more than 64 boundaries before its latch (a 64-sample loop, 5,000 frames from the press
/// to the latch): the live history at the latch keeps only its last 64 laps; the segments pushed
/// after the press, copied as they came, map the rest.
#[test]
fn a_press_more_than_64_boundaries_before_its_latch_is_mapped_by_the_segments_copied_since() {
    let lead = 5_000u64;
    let mut t = timeline(1_000, Some((1_000, 1_064)));
    let mut history = History::default();
    let mut copy = PressCopy::default();
    run(&mut t, &mut history, None, 8_000, 32);
    copy.begin(&history);
    run(&mut t, &mut history, Some(&mut copy), lead, 32);
    let latch = t.next_output();
    let pieces = lead_pieces(&published(&copy, &history), latch, t.position().unwrap().sample, lead, 0);
    assert!(!pieces.approximate, "{pieces:?}");
    assert_eq!(pieces.pieces.iter().map(|p| p.1).sum::<i64>(), lead as i64);
    assert!(pieces.pieces.iter().all(|&(at, len)| at >= 1_000 && at + len <= 1_064), "{pieces:?}");
}

/// A lead longer than the copy can map: every sample is still placed, the part before the earliest
/// mapped frame linearly before it, and the lead is approximate.
#[test]
fn a_lead_beyond_the_copy_keeps_every_sample_and_is_approximate() {
    let lead = 12_000u64;
    let mut t = timeline(1_000, Some((1_000, 1_064)));
    let mut history = History::default();
    let mut copy = PressCopy::default();
    run(&mut t, &mut history, None, 20_000, 32);
    copy.begin(&history);
    run(&mut t, &mut history, Some(&mut copy), 2_000, 32);
    let latch = t.next_output();
    let pieces = lead_pieces(&published(&copy, &history), latch, t.position().unwrap().sample, lead, 0);
    assert!(pieces.approximate);
    assert_eq!(pieces.pieces.iter().map(|p| p.1).sum::<i64>(), lead as i64, "every sample placed");
}

/// The copy's audio-thread work allocates nothing, and a full copy says so rather than growing.
#[test]
fn the_press_copy_allocates_nothing_and_says_when_it_is_full() {
    let mut t = timeline(1_000, Some((1_000, 1_002)));
    let mut history = History::default();
    run(&mut t, &mut history, None, 200, 1);
    let mut copy = PressCopy::default();
    let ((), heap) = transit_rt::testing::measure(|| {
        copy.begin(&history);
        run(&mut t, &mut history, Some(&mut copy), 200, 1);
    });
    assert!(heap.is_zero(), "{heap:?}");
    assert!(copy.overflowed(), "a two-sample loop for 200 frames is 100 segments past the 64 copied");
    assert_eq!(copy.segments().count(), COPY);
}

/// At a converted session rate (a 44.1 kHz device under a 48 kHz session, and a 48 kHz device under
/// a 44.1 kHz session) the press lead of `n` device frames is `Q(n)` session samples in the file
/// (`Q(x) = (x * S + floor(D/2)).div_euclid(D)`, the nearest sample, halves up: the rule the record
/// gives stamps), and its pieces sum to exactly that, the last one ending where the take begins, so
/// the take and its lead join without a sample gained or lost.
#[test]
fn at_a_converted_rate_the_pieces_sum_to_the_converted_lead_and_end_at_the_take() {
    for (session, device) in [(48_000u64, 44_100u64), (44_100, 48_000)] {
        for lead in [1u64, 147, 1_000, 1_919, 4_410] {
            let rate = Rate::new(session, device).unwrap();
            let mut t = Timeline::new(KEY, 1, 0, 0, rate).unwrap();
            t.change(2, Some(10_000), rate, true, None).unwrap();
            let mut history = History::default();
            let mut copy = PressCopy::default();
            run(&mut t, &mut history, None, 7_777, 256);
            copy.begin(&history);
            run(&mut t, &mut history, Some(&mut copy), 5_000, 256);
            let latch = t.next_output();
            let latch_sample = t.position().unwrap().sample;
            let pieces = lead_pieces(&published(&copy, &history), latch, latch_sample, lead, 0);
            let expected = ((lead * session + device / 2) / device) as i64;
            let sum: i64 = pieces.pieces.iter().map(|p| p.1).sum();
            assert_eq!(sum, expected, "{session} under {device}, lead {lead}: {pieces:?}");
            let (at, len) = *pieces.pieces.last().unwrap();
            assert_eq!(at + len, latch_sample, "{session} under {device}, lead {lead}: the last piece ends at the latch's sample");
            assert!(!pieces.approximate);
        }
    }
}

/// A playing segment of output frames `[first, end)` presenting session sample `at` at `first`,
/// at `session` samples per `device` frames.
fn segment(first: u64, end: u64, at: i64, session: u64, device: u64) -> LeadSegment {
    let position = crate::timeline_map::Position::from_parts(i128::from(at) * i128::from(device), device).unwrap();
    LeadSegment { first_output: first, end_output: end, session: position, rate_num: session, rate_den: device, playing: true }
}

/// Review N1 (amendment 2.4): at a converted rate, the parts of a lead no segment maps are placed
/// in session samples, not raw device frames, and the whole still comes to `Q(lead)`, ending at
/// the latch: a trailing unmapped stretch after a mapped piece, and a lead nothing maps (placed
/// linearly before the latch by the rate of the segment the latch lies in), both directions.
#[test]
fn at_a_converted_rate_unmapped_stretches_are_placed_in_session_samples() {
    for (session, device) in [(44_100u64, 48_000u64), (48_000, 44_100)] {
        let q = |n: u64| ((n * session + device / 2) / device) as i64;
        let (latch, latch_sample, lead) = (100_000u64, 500_000i64, 1_000u64);
        // The segment the latch lies in, mapping nothing of the lead.
        let after = segment(latch, latch + 4_096, latch_sample, session, device);
        let none = lead_pieces(&[after], latch, latch_sample, lead, 0);
        assert!(none.approximate);
        assert_eq!(none.pieces, vec![(latch_sample - q(lead), q(lead))], "{session} under {device}: nothing mapped");
        // The first 600 frames of the lead mapped somewhere else (a lap before), the last 400 not.
        let early = segment(latch - 1_000, latch - 400, 90_000, session, device);
        let some = lead_pieces(&[early, after], latch, latch_sample, lead, 0);
        assert!(some.approximate);
        let sum: i64 = some.pieces.iter().map(|p| p.1).sum();
        assert_eq!(sum, q(lead), "{session} under {device}: a trailing unmapped stretch: {some:?}");
        assert_eq!(some.pieces[0].0, 90_000, "{session} under {device}: the mapped piece where it was mapped: {some:?}");
        // Amendment 8.3's lengths, the first three fifths mapped: the sum is `Q(lead)` on the
        // approximate path too (the rounding correction applies to it).
        for lead in [147u64, 1_000, 1_919, 4_410] {
            let mapped = lead * 3 / 5;
            let early = segment(latch - lead, latch - lead + mapped, 90_000, session, device);
            let some = lead_pieces(&[early, after], latch, latch_sample, lead, 0);
            let sum: i64 = some.pieces.iter().map(|p| p.1).sum();
            assert_eq!(sum, q(lead), "{session} under {device}, lead {lead}: {some:?}");
            assert!(some.approximate);
        }
    }
}

/// Review N10: the rounding correction is never skipped. Swept at converted rates, both directions:
/// a lead mapped in a lap before (from a fractional position) and in a short last segment of `k` frames that runs into the
/// latch (its start presenting a fractional position), so the last piece can be a single sample
/// when the correction would take one away. The pieces always sum to `Q(lead)`, none is empty, and
/// each keeps its end: the correction cuts pieces at their start, from the last one back.
#[test]
fn the_rounding_correction_is_never_skipped_when_the_last_piece_is_too_short() {
    let mut short_last = 0;
    for (session, device) in [(44_100u64, 48_000u64), (48_000, 44_100)] {
        let q = |n: u64| ((n * session + device / 2) / device) as i64;
        let (latch, latch_sample) = (100_000u64, 500_000i64);
        for lead in 2..200u64 {
            for (k, phase) in (1..=3u64.min(lead - 1)).flat_map(|k| [0, device / 2, device - 1].map(|p| (k, p))) {
                let start =
                    crate::timeline_map::Position::from_parts(i128::from(latch_sample) * i128::from(device) - i128::from(k * session), device)
                        .unwrap();
                let last = LeadSegment {
                    first_output: latch - k,
                    end_output: latch + 64,
                    session: start,
                    rate_num: session,
                    rate_den: device,
                    playing: true,
                };
                let mut early = segment(latch - lead, latch - k, 90_000, session, device);
                early.session = crate::timeline_map::Position::from_parts(90_000 * i128::from(device) + i128::from(phase), device).unwrap();
                let unclamped = lead_pieces(&[early, last], latch, latch_sample, lead, 0);
                let sum: i64 = unclamped.pieces.iter().map(|p| p.1).sum();
                assert_eq!(sum, q(lead), "{session} under {device}, lead {lead}, last {k}, phase {phase}: {unclamped:?}");
                assert!(unclamped.pieces.iter().all(|p| p.1 > 0), "no empty piece: {unclamped:?}");
                if unclamped.pieces.len() == 1 || unclamped.pieces.last().is_some_and(|p| p.0 + p.1 != latch_sample) {
                    short_last += 1;
                }
            }
        }
    }
    assert!(short_last > 0, "the sweep reaches a last piece the correction removes");
}
