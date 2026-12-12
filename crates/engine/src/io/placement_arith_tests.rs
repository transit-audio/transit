//! ADR 0073 rule 3.3 at the unit level (step S1): a take's pieces from its origin `audio_lead`
//! after its first sample, with nonzero leads injected here only. Every lead 0 cuts as before.
#![allow(clippy::unwrap_used)]

use super::*;

/// A take of 48,000 frames latched at 96,000 with a shift of 2,400: its origin (file frame 2,400)
/// is placed at the latch, the 2,400 before it stay hidden in the file, and the clip is 45,600
/// long. With a lead of 0, today's piece. Negative control: `take_pieces` without `lead` (offset
/// 0, 48,000 long) fails the first assertion.
#[test]
fn a_shifted_take_places_its_origin_at_the_latch_and_keeps_the_lead_hidden() {
    let (pieces, merged, short) = take_pieces(96_000, None, None, 48_000, 45_600, 2_400);
    assert_eq!(pieces, vec![Piece { offset: 2_400, at: 96_000, len: 45_600, lap: 0 }]);
    assert_eq!((merged, short), (0, 0));
    let (today, ..) = take_pieces(96_000, None, None, 48_000, 48_000, 0);
    assert_eq!(today, vec![Piece { offset: 0, at: 96_000, len: 48_000, lap: 0 }], "lead 0: as before");
    let (empty, ..) = take_pieces(96_000, None, None, 2_000, 0, 2_400);
    assert!(empty.is_empty(), "a file holding only lead places nothing");
}

/// Laps where heard: a loop recording of 48,000-sample laps latched at 48,000 whose file holds
/// 100,000 frames, shifted by 2,400: the laps are cut over the 97,600 from the origin on, so each
/// lap's piece starts at the lap's heard start in the file (2,400 and 50,400), and the short last
/// lap holds 1,600. Negative control: laps cut over the whole file (lead 0) give offsets 0 and
/// 48,000 and a short lap of 4,000.
#[test]
fn laps_are_cut_where_heard() {
    let end = crate::take_placement::take_end(100_000, 2_400);
    let (pieces, merged, short) = take_pieces(48_000, Some(48_000), None, 100_000, end, 2_400);
    assert_eq!(pieces, vec![Piece { offset: 2_400, at: 48_000, len: 48_000, lap: 0 }, Piece { offset: 50_400, at: 48_000, len: 48_000, lap: 1 }]);
    assert_eq!((merged, short), (0, 1_600));
    // Cut at the wraps of a cycle the pass started inside, as its MIDI is (#567).
    let cycle = Range::new(48_000, 96_000);
    let (pieces, ..) = take_pieces(72_000, None, Some(cycle), 60_000, crate::take_placement::take_end(60_000, 2_400), 2_400);
    assert_eq!(pieces, vec![Piece { offset: 2_400, at: 72_000, len: 24_000, lap: 0 }, Piece { offset: 26_400, at: 48_000, len: 33_600, lap: 1 }]);
}

/// Every lead 0 cuts exactly as the base did, for straight, looped and wrapped takes alike (the
/// cut before S1 had no `lead`; these are the base's own expectations).
#[test]
fn a_zero_lead_cuts_as_before() {
    assert_eq!(take_pieces(0, None, None, 10, 10, 0).0, vec![Piece { offset: 0, at: 0, len: 10, lap: 0 }]);
    let (pieces, _, short) = take_pieces(48_000, Some(48_000), None, 100_000, 100_000, 0);
    assert_eq!(pieces, vec![Piece { offset: 0, at: 48_000, len: 48_000, lap: 0 }, Piece { offset: 48_000, at: 48_000, len: 48_000, lap: 1 }]);
    assert_eq!(short, 4_000);
}
