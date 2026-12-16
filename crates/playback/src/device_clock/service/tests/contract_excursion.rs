//! THE INDISTINGUISHABLE PAIR (the sweep ruling, `codex-judge-076-sweep.md` section 1): two
//! physically possible streams whose observation histories are identical, byte for byte, and whose
//! true frames at the start differ by 101 frames, more than the 97-frame limit at 48 kHz. No
//! decision can tell them apart, so whatever it gives it gives both, and design O3 ("Exact is never
//! accepted from inside or across an event ... whatever frame it gives") forbids that being Exact.
//!
//! 1,024 frames at 48 kHz, fixed blocks, an established input, the start in the middle of block 33
//! (the sweep's `Capture -2100000 x2 Within 48000 established=true Fixed`, logged Exact 34304):
//! - Stream A (the sweep's construction): capture runs on the nominal line; only blocks 32 and 33
//!   report their first frame's capture 2.1 ms early. Truth 34304.
//! - Stream B (buffered capture, then an undeclared loss): acquisition began 2.1 ms earlier and the
//!   input held 2.1 ms more buffering, so its callbacks came 2.1 ms after their audio; the backend's
//!   estimate ran 2.1 ms late until block 32, reported the truth on blocks 32 and 33, and the device
//!   then lost 2.1 ms of acquisition before block 34, consuming the extra buffering: from block 34
//!   capture is back on A's line. Truth `round(34304 + 0.0021 · 48000)` = 34405.
//!
//! Both run with a worker step after every callback, so their drains are identical too.
use super::displaced::{Cadence, Case, Kind, OPENED, Shift};
use super::displaced_stream::{Outcome, Run, record};
use crate::record::start::observed::Decision;

/// The excursion's size.
const D: i64 = 2_100_000;
/// The latch block and the first displaced block.
const LATCH_BLOCK: u64 = 33;
const FROM: u64 = 32;

fn stream_a() -> Case {
    let mut case = Case::new(1_024, 48_000, 0, &[Shift::new(Kind::Capture, -D, FROM, 2)]);
    case.cadence = Cadence::EveryCallback;
    case.latch = case.middle(LATCH_BLOCK);
    case
}

fn stream_b() -> Case {
    let a = stream_a();
    let shifts = [
        // The backend's estimate runs late by D while the input buffers D more.
        Shift::new(Kind::Capture, D, 0, FROM),
        // Every callback before the loss comes D after its audio's nominal delivery.
        Shift::new(Kind::Dispatch, D, 0, FROM + 2),
        // The undeclared loss of D before block 34: capture returns to A's line.
        Shift::gap(D, FROM + 2),
    ];
    let mut case = Case::new(1_024, 48_000, 0, &shifts);
    case.opened = OPENED - D as u64;
    case.cadence = Cadence::EveryCallback;
    case.latch = a.at() - case.opened;
    case
}

/// The pair's observations are identical, callback by callback (delivery time, frames and every
/// stamp), and the same host time latches both; only the truth differs.
fn assert_indistinguishable(a: &Case, b: &Case) {
    for callback in 0..200 {
        assert_eq!(a.stamp(callback), b.stamp(callback), "callback {callback}: delivery and stamps");
        assert_eq!((a.first_frame(callback), a.frames(callback)), (b.first_frame(callback), b.frames(callback)), "callback {callback}: frames");
    }
    assert_eq!(a.at(), b.at(), "one latch time");
    assert_eq!(a.truth(a.at()), Some(34_304));
    assert_eq!(b.truth(b.at()), Some(34_405));
}

fn runs() -> (Run, Run) {
    let (a, b) = (stream_a(), stream_b());
    assert_indistinguishable(&a, &b);
    (record(&a), record(&b))
}

/// THE PAIRED REGRESSION: the decision's outcome is the same for both streams, and it is not
/// Exact (Exact 34304 is 101 frames off stream B's truth).
#[test]
fn the_indistinguishable_pair_gets_one_outcome_and_it_is_not_exact() {
    let (a, b) = runs();
    eprintln!("stream A: {:?} (truth {:?}); stream B: {:?} (truth {:?})", a.outcome, a.truth, b.outcome, b.truth);
    assert_eq!(a.outcome, b.outcome, "identical observations give one outcome");
    assert_eq!(a.stream.shadow.decided, b.stream.shadow.decided, "and one module-level decision");
    assert!(!matches!(a.outcome, Outcome::Exact(_) | Outcome::Pending), "an excursion over 2 ms is never placed Exact: {:?}", a.outcome);
}

/// THE OUTCOME under the own-block ruling (coordinator's ruling R-A, 2026-12-16): one outcome for
/// both streams, never Exact: Estimated 34304, on stream A's truth and 101 frames (2.1 ms) before
/// stream B's. The evidence cannot tell the pair apart; an Estimated placement 2.1 ms off is the
/// usable recording the maintainer's rule asks for, labeled Estimated and never Exact.
#[test]
fn the_pair_gets_one_estimated_start_never_exact() {
    let (a, b) = runs();
    for run in [&a, &b] {
        assert_eq!(run.outcome, Outcome::Approximate(34_304), "truth {:?}", run.truth);
        assert!(matches!(run.stream.shadow.decided, Some((Decision::Estimated { frame: 34_304, .. }, _))), "{:?}", run.stream.shadow.decided);
    }
    assert_eq!((a.truth, b.truth), (Some(34_304), Some(34_405)), "errors 0 and -101 frames");
}

/// Stream A latched `blocks` after the excursion's last block.
fn after_the_excursion(blocks: u64) -> Run {
    let mut case = stream_a();
    case.latch = case.middle(FROM + 1 + blocks);
    record(&case)
}

/// Before the region and within the second before the start (the region, 320 ms after the
/// excursion, does not reach it): no comparison records the one-block excursion, so the start has
/// its basis; the second before it spans more than 2 ms: Estimated, never Exact.
#[test]
fn an_excursion_before_the_region_is_estimated_never_exact() {
    let run = after_the_excursion(15);
    let decided = run.stream.shadow.decided.map(|(d, _)| d);
    assert_eq!(decided.map(|d| d.verdict().0), Some(crate::record::start::observed::Verdict::Estimated), "{decided:?}");
}

/// A clean second after it (1.2 s): placed Exact on the stamps' line.
#[test]
fn an_excursion_settled_before_the_start_is_e5() {
    let run = after_the_excursion(56);
    let truth = run.truth.unwrap();
    assert!(matches!(run.outcome, Outcome::Exact(got) if got.abs_diff(truth) <= 1), "{:?}, truth {truth}", run.outcome);
    assert!(matches!(run.stream.shadow.decided, Some((Decision::Exact { .. }, _))), "{:?}", run.stream.shadow.decided);
}
