//! The three outcomes of a recording start (the maintainer's ruling of 2026-12-16; design note
//! b076e): EXACT only where all the timing evidence of the second before the start through the
//! decision agrees within 2 ms; ESTIMATED where the start has its positive timing basis; UNPLACED
//! otherwise. Each test names the check it holds. While [`THREE_OUTCOMES`] is off (the decision
//! before the ruling) each asserts that the decision still fails it.
use super::contract::ms;
use super::displaced::{Case, Kind, Shift};
use super::displaced_stream::record;
use super::observed_feed::{KEY, feed};
use crate::record::start::observed::{Decision, History, Refusal, THREE_OUTCOMES, Verdict};

/// Hold `verdict` (the three-outcome requirement) once the ruling is built; red before it.
fn three_outcomes(name: &str, decided: Option<Decision>, verdict: bool) {
    eprintln!("three outcomes \"{name}\": decided {decided:?}, meets {verdict}");
    if THREE_OUTCOMES {
        assert!(verdict, "{name}: {decided:?}");
    } else {
        assert!(!verdict, "{name} meets the three-outcome requirement before the ruling is built: {decided:?}");
    }
}

fn exact(decided: Option<Decision>, truth: u64) -> bool {
    matches!(decided.map(|d| d.verdict()), Some((Verdict::Exact, Some(frame))) if frame.abs_diff(truth) <= 1)
}

fn estimated(decided: Option<Decision>) -> Option<u64> {
    match decided.map(|d| d.verdict()) {
        Some((Verdict::Estimated, frame)) => frame,
        _ => None,
    }
}

fn unstable(decided: Option<Decision>) -> bool {
    matches!(decided, Some(Decision::Refused(Refusal::Unstable(_))))
}

/// EXACT AT 2 MS (Exact's range): 256 frames at 48 kHz, one block about half a second before the
/// start displaced by 2.05 ms in its capture stamp alone. No comparison records it (one block in a
/// group of four, one in eighteen), so the start has its basis; but the second before it holds two
/// capture phases 2.05 ms apart: Estimated on the level (the truth), never Exact.
#[test]
fn a_second_before_the_start_spanning_more_than_2_ms_is_estimated() {
    let mut case = Case::new(256, 48_000, 0, &[]);
    case.shifts = vec![Shift::new(Kind::Capture, 2_050_000, 100, 1)];
    case.latch = case.middle(190);
    let run = record(&case);
    let decided = run.stream.shadow.decided.map(|(d, _)| d);
    let truth = run.truth.expect("captured");
    three_outcomes("2.05 ms in the second before", decided, estimated(decided) == Some(truth));
}

/// The same stream with the block displaced by 1.95 ms: Exact on the truth.
#[test]
fn a_second_before_the_start_within_2_ms_is_exact() {
    let mut case = Case::new(256, 48_000, 0, &[]);
    case.shifts = vec![Shift::new(Kind::Capture, 1_950_000, 100, 1)];
    case.latch = case.middle(190);
    let run = record(&case);
    let decided = run.stream.shadow.decided.map(|(d, _)| d);
    assert!(exact(decided, run.truth.expect("captured")), "{decided:?}");
}

/// CHECK 1 (enough observations): 4096 frames at 48 kHz, the start in block 0 and block 2's stamp
/// Invalid: the basis span holds blocks 0 and 1 only. Unplaced, never placed.
#[test]
fn a_basis_of_two_observations_is_unplaced() {
    let mut case = Case::new(4_096, 48_000, 0, &[]);
    case.latch = case.middle(0);
    case.invalid = Some(|k| k == 2);
    let run = record(&case);
    let decided = run.stream.shadow.decided.map(|(d, _)| d);
    three_outcomes("two observations", decided, unstable(decided));
}

/// CHECK 2 (the span read through to the frontier): 256 frames at 48 kHz, the start in block 300,
/// and a worker that drains 40 blocks at once with block 330's stamp Invalid: the evidence
/// boundary lies after the region, delivered before the decision. The start has its basis on its
/// own segment (Estimated); Exact never reads past a boundary it was shown.
#[test]
fn a_boundary_after_the_region_delivered_before_the_decision_is_not_exact() {
    let mut case = Case::new(256, 48_000, 0, &[]);
    case.latch = case.middle(300);
    case.invalid = Some(|k| k == 330);
    let mut history = History::new(KEY, 48_000);
    feed(&mut history, &case, 0..341);
    let now = case.stamp(340).0;
    let decision = history.decide(case.at(), Some(now), now + 1_000_000_000);
    let truth = case.truth(case.at()).expect("captured");
    three_outcomes("boundary after the region", Some(decision), estimated(Some(decision)) == Some(truth));
}

/// A clean stream is Exact on its truth at every period (the Exact rate on healthy input).
#[test]
fn a_clean_stream_is_exact() {
    for period in [256, 1_024, 4_096] {
        let run = record(&Case::new(period, 48_000, ms(700), &[]));
        let decided = run.stream.shadow.decided.map(|(d, _)| d);
        assert!(exact(decided, run.truth.expect("captured")), "{period}: {decided:?}");
    }
}
