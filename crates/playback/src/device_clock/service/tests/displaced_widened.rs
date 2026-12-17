//! The WIDENED displaced-stamp population (the review of the excursion delta,
//! `coordination/codex-review-076-excursion.md`): the shapes the original generator never made,
//! judged by the same S-D oracle ([`super::displaced_sweep`]), with its two cases gained for cuts
//! (a start in a block without timing, or before one; a declared reset's fresh scope).
//! - GENERATION START: displacements beginning at blocks 0 and 1 of a fresh stream (the original
//!   generator starts them at block 2), lengths 1 to 4, 8 and 16 (C1).
//! - CUT AFTER: a one- or two-block displacement followed by an undeclared `Invalid` stamp right
//!   after it, or after exactly one more observation (C1's mirror).
//! - DECLARED AFTER: the same with a declared reset instead (C3), the start also latched well into
//!   the new scope.
//! - SPARSE PAIRS: two one-block displacements two or three blocks apart, same or opposite signs
//!   (C4's spacing), on fresh and established streams.
//!
//! Every shape is crossed with the original's kinds (capture, host, common), magnitudes (2.1, 3.1,
//! 20.1 ms), rates and the rotating block and cadence variants.
//!
//! With the original population it is the REALISTIC PLACEMENT QUALIFICATION population (the
//! maintainer's ruling of 2026-12-16): a case is generated only if its stream is one a running
//! device can produce ([`Case::stream_valid`]: every block ends by its callback, host stamps
//! strictly increase, backend stamps never decrease). Backward-timestamp streams are robustness
//! fixtures (`displaced_witness.rs`), never part of this population.
use super::contract::PLACEMENT_FROM_OBSERVATIONS;
use super::displaced::{Blocks, Cadence, Case, Shift};
use super::displaced_sweep::{KINDS, Latch, MAGNITUDES, RATES, Tally, first_displaced, latch};

/// The families, in the generator's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Family {
    GenerationStart,
    CutAfter,
    DeclaredAfter,
    SparsePairs,
}

pub(super) const FAMILIES: [Family; 4] = [Family::GenerationStart, Family::CutAfter, Family::DeclaredAfter, Family::SparsePairs];

/// Failures under the oracle per (period, family): (cases, failures, failing placements off the
/// truth), MEASURED (b076m-scratch). Before any fix (8512543f's decision, this oracle): 121, 63,
/// 357, 0 (256 frames), 116, 72, 485, 0 (1,024) and 111, 72, 330, 288 (4,096); after the scope fix
/// (C3) the declared family fell to 63, 72, 72; with the coverage check, six remain: a displacement
/// present since the generation's first block whose return lies in the start's support, absorbed
/// as supported drift by the provisional check one drain before the split at the return finalizes
/// (1,024 frames at 44.1 kHz, x16; 4,096 at 96 kHz, x8; Within; capture, host and common). The
/// strict variant (every member of the region judged) refuses them, but moves 37 design rows'
/// decision times and refuses the E1 row "Late return at 14, 13 drained alone": a finding for the
/// maintainer, not built.
/// The generation-start Exacts about 2.1 ms off the truth (three per period before the three
/// outcomes): none, since Exact reads the whole second before the start; those starts are
/// Estimated or Unplaced, measured by the census.
const GENERATION_START_FAILURES: usize = 0;

/// The case counts are those of the generator correction (b076i: only device-producible streams,
/// [`Case::stream_valid`]); before it 1,516, 606, 808, 1,570 (256 frames), 1,562, 633, 844, 1,672
/// (1,024) and 1,620, 648, 864, 1,728 (4,096), with no failure either way.
const WIDENED_FAILURES: [(u64, Family, usize, usize, usize); 12] = [
    (256, Family::GenerationStart, 874, 0, 0),
    (256, Family::CutAfter, 300, 0, 0),
    (256, Family::DeclaredAfter, 400, 0, 0),
    (256, Family::SparsePairs, 688, 0, 0),
    (1_024, Family::GenerationStart, 1_180, GENERATION_START_FAILURES, GENERATION_START_FAILURES),
    (1_024, Family::CutAfter, 453, 0, 0),
    (1_024, Family::DeclaredAfter, 604, 0, 0),
    (1_024, Family::SparsePairs, 1_076, 0, 0),
    (4_096, Family::GenerationStart, 1_350, GENERATION_START_FAILURES, GENERATION_START_FAILURES),
    (4_096, Family::CutAfter, 540, 0, 0),
    (4_096, Family::DeclaredAfter, 720, 0, 0),
    (4_096, Family::SparsePairs, 1_296, 0, 0),
];

/// One widened case.
pub(super) struct Widened {
    pub case: Case,
    pub what: String,
}

/// Every case of `family` at `period`.
pub(super) fn widened(period: u64, family: Family) -> Vec<Widened> {
    let mut all = Vec::new();
    let mut variant = 0u64;
    let mut next = |case: &mut Case| {
        if variant % 2 == 1 {
            case.blocks = Blocks::Eighths;
        }
        if variant / 2 % 2 == 1 {
            case.cadence = Cadence::EveryThird;
        }
        variant += 1;
    };
    let mut push = |case: Case, what: String, valid_through: u64| {
        if case.direction_valid(valid_through) && case.stream_valid(valid_through) {
            all.push(Widened { case, what });
        }
    };
    for rate in RATES {
        for kind in KINDS {
            for magnitude in MAGNITUDES {
                match family {
                    Family::GenerationStart => {
                        for sign in [-1, 1] {
                            for from in [0, 1] {
                                for len in [1, 2, 3, 4, 8, 16] {
                                    for at in [Latch::Before, Latch::Within, Latch::After] {
                                        if from == 0 && matches!(at, Latch::Before) {
                                            continue;
                                        }
                                        let mut case = Case::new(period, rate, 0, &[Shift::new(kind, sign * magnitude, from, len)]);
                                        next(&mut case);
                                        case.latch = latch(&case, from, len, at);
                                        let what = format!("start {kind:?} {} from {from} x{len} {at:?} {rate} {:?}", sign * magnitude, case.blocks);
                                        push(case, what, from + len + 1);
                                    }
                                }
                            }
                        }
                    }
                    Family::CutAfter | Family::DeclaredAfter => {
                        let declared = family == Family::DeclaredAfter;
                        let latches: &[Option<Latch>] = if declared {
                            &[Some(Latch::Before), Some(Latch::Within), Some(Latch::After), None]
                        } else {
                            &[Some(Latch::Before), Some(Latch::Within), Some(Latch::After)]
                        };
                        for sign in [-1, 1] {
                            for len in [1, 2] {
                                for gap in [0, 1] {
                                    for &at in latches {
                                        let mut case = Case::new(period, rate, 0, &[]);
                                        next(&mut case);
                                        let from = first_displaced(&case, true);
                                        case.shifts = vec![Shift::new(kind, sign * magnitude, from, len)];
                                        let cut = from + len + gap;
                                        if declared {
                                            case.declared = vec![cut];
                                        } else {
                                            case.unusable = vec![cut];
                                        }
                                        // None: well into the declared reset's new scope.
                                        case.latch = at.map_or_else(|| case.middle(cut + 4), |at| latch(&case, from, len, at));
                                        let what = format!(
                                            "{} {kind:?} {} x{len} cut +{gap} {at:?} {rate} {:?}",
                                            if declared { "declared" } else { "cut" },
                                            sign * magnitude,
                                            case.blocks
                                        );
                                        push(case, what, cut + 1);
                                    }
                                }
                            }
                        }
                    }
                    Family::SparsePairs => {
                        for established in [false, true] {
                            for (first_sign, second_sign) in [(-1, -1), (1, 1), (-1, 1), (1, -1)] {
                                for spacing in [2, 3] {
                                    for at in 0..4 {
                                        let mut case = Case::new(period, rate, 0, &[]);
                                        next(&mut case);
                                        let from = first_displaced(&case, established);
                                        let second = from + spacing;
                                        case.shifts = vec![
                                            Shift::new(kind, first_sign * magnitude, from, 1),
                                            Shift::new(kind, second_sign * magnitude, second, 1),
                                        ];
                                        // Before the first, between them, at the second, after it.
                                        case.latch = case.middle([from - 1, from + 1, second, second + 1][at]);
                                        let what = format!(
                                            "pair {kind:?} {} then {} spacing {spacing} latch {at} {rate} established={established} {:?}",
                                            first_sign * magnitude,
                                            second_sign * magnitude,
                                            case.blocks
                                        );
                                        push(case, what, second + 2);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    all
}

fn widened_sweep(period: u64) {
    let mut wrong = Vec::new();
    for family in FAMILIES {
        let mut tally = Tally::default();
        for w in widened(period, family) {
            tally.add(&w.case, &w.what);
        }
        tally.log(&format!("widened {period} {family:?}"));
        let measured = (tally.cases, tally.failed(), tally.off_truth.len());
        let (_, _, cases, failures, off) = WIDENED_FAILURES.iter().copied().find(|&(p, f, ..)| p == period && f == family).unwrap();
        if measured != (cases, failures, off) {
            wrong.push(format!("{family:?}: measured (cases, failures, off the truth) {measured:?}, pinned {:?}", (cases, failures, off)));
        }
    }
    const { assert!(PLACEMENT_FROM_OBSERVATIONS, "the widened population judges observed placement") };
    assert!(wrong.is_empty(), "widened {period}: {wrong:#?}");
}

#[test]
fn widened_displacements_meet_the_observed_placement_oracle_at_256_frames() {
    widened_sweep(256);
}

#[test]
fn widened_displacements_meet_the_observed_placement_oracle_at_1024_frames() {
    widened_sweep(1_024);
}

#[test]
fn widened_displacements_meet_the_observed_placement_oracle_at_4096_frames() {
    widened_sweep(4_096);
}
