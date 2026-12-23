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
//! - BACKSTEP, RESTART, INVALID ZERO (b076j): a backend stamp stepping back within the admission
//!   tolerance; both backend stamps restarting far back with host time continuing (ALSA after xrun
//!   recovery); the cut with an all-zero invalid stamp (WASAPI's timestamp error).
//!
//! Every shape is crossed with the original's kinds (capture, host, common), magnitudes (2.1, 3.1,
//! 20.1 ms), rates and the rotating block and cadence variants; every fixed-block case is made
//! under both block conventions (END, and START: the capture stamp is the callback's reading, as
//! native JACK stamps).
//!
//! With the original population it is the REALISTIC PLACEMENT QUALIFICATION population (the
//! maintainer's ruling of 2026-12-16): a case is generated only if its stream is one the code's own
//! backends can deliver ([`Case::stream_valid`], whose table states each condition, the behavior
//! it admits, what it excludes and its source; redefined from the backends' conventions in b076j).
//! Streams a driver may report against them are robustness fixtures (`displaced_witness.rs`), never
//! part of this population.
use super::contract::PLACEMENT_FROM_OBSERVATIONS;
use super::displaced::{Blocks, Cadence, Case, Convention, Kind, Shift};
use super::displaced_census::assert_census;
use super::displaced_sweep::{KINDS, Latch, MAGNITUDES, RATES, Tally, first_displaced, latch};

/// The families, in the generator's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Family {
    GenerationStart,
    CutAfter,
    DeclaredAfter,
    SparsePairs,
    /// b076j: a backend stamp stepping back by at most the admission tolerance (the recorded
    /// Focusrite tick, 1 ms, 2 ms), one stamp alone or both, for one block or onward.
    Backstep,
    /// b076j: both backend stamps restart far back (ALSA's trigger timestamp after xrun recovery),
    /// host time continuing, nothing declared, with or without the frames lost to the xrun.
    Restart,
    /// b076j: [`Family::CutAfter`] with the invalid stamp all zeros (WASAPI's timestamp error after
    /// a valid packet).
    InvalidZero,
}

pub(super) const FAMILIES: [Family; 7] =
    [Family::GenerationStart, Family::CutAfter, Family::DeclaredAfter, Family::SparsePairs, Family::Backstep, Family::Restart, Family::InvalidZero];

/// The backward steps of [`Family::Backstep`]: the recorded Focusrite ASIO tick
/// (`device_clock/tests/focusrite_asio_trace.csv` 60-61), 1 ms, and the admission tolerance itself.
const BACKSTEPS: [i64; 3] = [155_424, 1_000_000, 2_000_000];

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

/// The case counts are those of the conventions-based population (b076j, [`Case::stream_valid`]:
/// small backsteps and restarts admitted, the START convention added for fixed blocks, three new
/// families); b076i's idealized filter gave 874, 300, 400, 688 (256 frames), 1,180, 453, 604, 1,076
/// (1,024) and 1,350, 540, 720, 1,296 (4,096); before any filter 1,516, 606, 808, 1,570, 1,562,
/// 633, 844, 1,672 and 1,620, 648, 864, 1,728; no failure in any.
const WIDENED_FAILURES: [(u64, Family, usize, usize, usize); 21] = [
    (256, Family::GenerationStart, 1_246, 0, 0),
    (256, Family::CutAfter, 512, 0, 0),
    (256, Family::DeclaredAfter, 672, 0, 0),
    (256, Family::SparsePairs, 1_040, 0, 0),
    (256, Family::Backstep, 270, 0, 0),
    (256, Family::Restart, 72, 0, 0),
    (256, Family::InvalidZero, 512, 0, 0),
    (1_024, Family::GenerationStart, 1_676, GENERATION_START_FAILURES, GENERATION_START_FAILURES),
    (1_024, Family::CutAfter, 670, 0, 0),
    (1_024, Family::DeclaredAfter, 894, 0, 0),
    (1_024, Family::SparsePairs, 1_596, 0, 0),
    (1_024, Family::Backstep, 270, 0, 0),
    (1_024, Family::Restart, 72, 0, 0),
    (1_024, Family::InvalidZero, 670, 0, 0),
    (4_096, Family::GenerationStart, 1_890, GENERATION_START_FAILURES, GENERATION_START_FAILURES),
    (4_096, Family::CutAfter, 756, 0, 0),
    (4_096, Family::DeclaredAfter, 1_008, 0, 0),
    (4_096, Family::SparsePairs, 1_872, 0, 0),
    (4_096, Family::Backstep, 270, 0, 0),
    (4_096, Family::Restart, 72, 0, 0),
    (4_096, Family::InvalidZero, 756, 0, 0),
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
    // Every case under the END convention, and a fixed-block one under START too (b076j).
    let mut push = |case: Case, what: String, valid_through: u64| {
        // The same block's start on the START evidence line, which lags by `lag`.
        let start = (case.blocks == Blocks::Fixed).then(|| {
            let mut start = Case { convention: Convention::Start, ..case.clone() };
            start.latch += start.lag();
            (start, format!("{what} START"))
        });
        for (case, what) in std::iter::once((case, what)).chain(start) {
            if case.direction_valid(valid_through) && case.stream_valid(valid_through) {
                all.push(Widened { case, what });
            }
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
                    Family::CutAfter | Family::DeclaredAfter | Family::InvalidZero => {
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
                                        case.zero_invalid = family == Family::InvalidZero;
                                        // None: well into the declared reset's new scope.
                                        case.latch = at.map_or_else(|| case.middle(cut + 4), |at| latch(&case, from, len, at));
                                        let what = format!(
                                            "{} {kind:?} {} x{len} cut +{gap} {at:?} {rate} {:?}",
                                            match family {
                                                Family::DeclaredAfter => "declared",
                                                Family::InvalidZero => "zeroed",
                                                _ => "cut",
                                            },
                                            sign * magnitude,
                                            case.blocks
                                        );
                                        push(case, what, cut + 1);
                                    }
                                }
                            }
                        }
                    }
                    // Once per rate: these families choose their own kinds and sizes.
                    Family::Backstep | Family::Restart if kind != KINDS[0] || magnitude != MAGNITUDES[0] => {}
                    Family::Backstep => {
                        for established in [false, true] {
                            for target in [Kind::Backend, Kind::Capture] {
                                for back in BACKSTEPS {
                                    for len in [1, u64::MAX] {
                                        for at in [Latch::Before, Latch::Within, Latch::After] {
                                            let mut case = Case::new(period, rate, 0, &[]);
                                            next(&mut case);
                                            let from = first_displaced(&case, established);
                                            // The stamp(s) of block `from` land `back` before block
                                            // `from - 1`'s: displaced by the smaller advance plus it.
                                            let (p, c) = (case.stamp(from - 1).1, case.stamp(from).1);
                                            let advance =
                                                (c.backend_callback_ns - p.backend_callback_ns).min(c.backend_frame_ns - p.backend_frame_ns);
                                            let advance = if target == Kind::Capture { c.backend_frame_ns - p.backend_frame_ns } else { advance };
                                            case.shifts = vec![Shift::new(target, -(advance + back), from, len)];
                                            case.latch = latch(&case, from, len.min(4), at);
                                            let what = format!(
                                                "backstep {target:?} {back} {} {at:?} {rate} established={established} {:?}",
                                                if len == 1 { "x1" } else { "onward" },
                                                case.blocks
                                            );
                                            push(case, what, from + len.min(4) + 2);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Family::Restart => {
                        for lost in [false, true] {
                            for back in [None, Some(500_000_000)] {
                                for at in [Some(Latch::Before), Some(Latch::Within), Some(Latch::After), None] {
                                    let mut case = Case::new(period, rate, 0, &[]);
                                    next(&mut case);
                                    let from = first_displaced(&case, true);
                                    // None: the backend timeline restarts at its origin.
                                    let back = back.unwrap_or_else(|| case.true_ns(case.first_frame(from)) - case.opened);
                                    case.shifts = vec![Shift::onward(Kind::Backend, -(back as i64), from)];
                                    if lost {
                                        case.shifts.push(Shift::gap(MAGNITUDES[2], from));
                                    }
                                    // None: 1.5 s after the restart (past the settling second).
                                    case.latch = at.map_or_else(
                                        || case.middle(case.callback_at(case.middle(from) + 1_500_000_000)),
                                        |at| latch(&case, from, 4, at),
                                    );
                                    let what = format!("restart {back} lost={lost} {at:?} {rate} {:?}", case.blocks);
                                    push(case, what, from + 6);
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
    let mut every = Tally::default();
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
        every.append(tally);
    }
    const { assert!(PLACEMENT_FROM_OBSERVATIONS, "the widened population judges observed placement") };
    assert!(wrong.is_empty(), "widened {period}: {wrong:#?}");
    assert_census("widened", period, &every);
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
