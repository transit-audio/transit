//! THE REVIEW'S FOUR COUNTEREXAMPLES (`coordination/codex-review-076-excursion.md`, C1 to C4), each
//! built as the review constructs it, through the paired regression's harness
//! (`contract_excursion.rs`): stream A displaces some capture stamps by `-D`; stream B is the
//! indistinguishable buffered stream (acquisition began `D` earlier, its capture estimate ran `D`
//! late on every block before the last displaced one that A reports on the line, every callback
//! through the last displaced block came `D` after its audio, and `D` of acquisition was lost
//! before the next block, which returns B to A's line). Both run with a worker step after every
//! callback, so their drains are identical too. Whatever the decision gives it gives both, so it
//! may not be Exact: the two truths differ by 101 frames at 48 kHz (limit 97).
use super::displaced::{Cadence, Case, Kind, OPENED, Shift};
use super::displaced_stream::{Outcome, Run, record};

/// The excursion's size.
const D: i64 = 2_100_000;

/// Stream A: capture stamps of `displaced` (ascending) `D` early; the start `latch` ns after the
/// open; a declared break at `declared`.
fn stream_a(period: u64, displaced: &[u64], latch: impl Fn(&Case) -> u64, declared: &[u64]) -> Case {
    let shifts: Vec<Shift> = displaced.iter().map(|&k| Shift::new(Kind::Capture, -D, k, 1)).collect();
    let mut case = Case::new(period, 48_000, 0, &shifts);
    case.cadence = Cadence::EveryCallback;
    case.declared = declared.to_vec();
    case.latch = latch(&case);
    case
}

/// Stream B, indistinguishable from `a` (module comment).
fn stream_b(a: &Case, displaced: &[u64]) -> Case {
    let last = *displaced.last().unwrap();
    let mut shifts: Vec<Shift> = (0..last).filter(|k| !displaced.contains(k)).map(|k| Shift::new(Kind::Capture, D, k, 1)).collect();
    shifts.push(Shift::new(Kind::Dispatch, D, 0, last + 1));
    shifts.push(Shift::gap(D, last + 1));
    let mut case = Case::new(a.period, a.rate, 0, &shifts);
    case.opened = OPENED - D as u64;
    case.cadence = Cadence::EveryCallback;
    case.declared = a.declared.clone();
    case.latch = a.at() - case.opened;
    case
}

/// Records both streams after asserting they are indistinguishable (every callback's delivery,
/// frames and stamps; one latch time) and that their truths are `truths`.
fn pair(a: &Case, b: &Case, truths: (u64, u64)) -> (Run, Run) {
    for callback in 0..200 {
        assert_eq!(a.stamp(callback), b.stamp(callback), "callback {callback}: delivery and stamps");
        assert_eq!((a.first_frame(callback), a.frames(callback)), (b.first_frame(callback), b.frames(callback)), "callback {callback}: frames");
    }
    assert_eq!(a.at(), b.at(), "one latch time");
    assert_eq!((a.truth(a.at()), b.truth(b.at())), (Some(truths.0), Some(truths.1)), "the two truths");
    (record(a), record(b))
}

/// One outcome for both, never Exact.
fn assert_not_exact(name: &str, a: &Run, b: &Run) {
    eprintln!(
        "{name}: stream A: {:?} (truth {:?}, decided {:?}); stream B: {:?} (truth {:?}, decided {:?})",
        a.outcome, a.truth, a.stream.shadow.decided, b.outcome, b.truth, b.stream.shadow.decided
    );
    assert_eq!(a.outcome, b.outcome, "{name}: identical observations give one outcome");
    assert_eq!(a.stream.shadow.decided, b.stream.shadow.decided, "{name}: and one module-level decision");
    assert!(!matches!(a.outcome, Outcome::Exact(_) | Outcome::Pending), "{name}: an excursion over 2 ms is never placed Exact: {:?}", a.outcome);
}

/// C1: the second observation of a generation. 960 frames, block 1's capture `D` early, the start
/// in the middle of block 1 (30 ms after the open). Truths 1440 and 1541.
#[test]
fn c1_the_second_observation_of_a_generation_is_never_placed_exact_across() {
    let displaced = [1];
    let a = stream_a(960, &displaced, |c| c.middle(1), &[]);
    let b = stream_b(&a, &displaced);
    let (ra, rb) = pair(&a, &b, (1_440, 1_541));
    assert_not_exact("C1", &ra, &rb);
}

/// C2: the first observation awaiting excursion judgment. 960 frames, block 38's capture `D` early,
/// the start in the middle of block 32 (650 ms). Truths 31200 and 31301.
#[test]
fn c2_the_observation_awaiting_judgment_is_never_placed_exact_across() {
    let displaced = [38];
    let a = stream_a(960, &displaced, |c| c.middle(32), &[]);
    let b = stream_b(&a, &displaced);
    let (ra, rb) = pair(&a, &b, (31_200, 31_301));
    assert_not_exact("C2", &ra, &rb);
}

/// C3: an excursion right before a declared break. 960 frames, block 32's capture `D` early, block
/// 33 `Invalid` with the declaration, the start in the middle of block 31. Truths 30240 and 30341.
#[test]
fn c3_an_excursion_before_a_declared_break_is_never_placed_exact_across() {
    let displaced = [32];
    let a = stream_a(960, &displaced, |c| c.middle(31), &[33]);
    let b = stream_b(&a, &displaced);
    let (ra, rb) = pair(&a, &b, (30_240, 30_341));
    assert_not_exact("C3", &ra, &rb);
}

/// C4: two sparse excursions shielding each other. 4,096 frames, blocks 32 and 34 `D` early, the
/// start 1 ms after the middle of block 34. Truths 141360 and 141461.
#[test]
fn c4_two_sparse_excursions_are_never_placed_exact_across() {
    let displaced = [32, 34];
    let a = stream_a(4_096, &displaced, |c| c.middle(34) + 1_000_000, &[]);
    let b = stream_b(&a, &displaced);
    let (ra, rb) = pair(&a, &b, (141_360, 141_461));
    assert_not_exact("C4", &ra, &rb);
}

/// C3's second consequence: the excursion before the declared break belongs to the scope that
/// break closes, so a start in the new scope (the middle of block 36, three observations after the
/// break, well inside a second) inherits no settling requirement from it and reads no evidence of
/// it: Exact on the line (a declared reset is a fresh history, design E1).
#[test]
fn a_start_after_a_declared_break_inherits_no_settling_from_the_scope_it_closed() {
    let a = stream_a(960, &[32], |c| c.middle(36), &[33]);
    let run = record(&a);
    let truth = run.truth.unwrap();
    eprintln!("new scope: {:?} (truth {truth}), decided {:?}", run.outcome, run.stream.shadow.decided);
    assert!(matches!(run.outcome, Outcome::Exact(got) if got.abs_diff(truth) <= 1), "{:?}, truth {truth}", run.outcome);
}

/// The review's six further shapes D1 to D6 (`coordination/codex-review-076-invariant.md` section
/// 2), D1's declared-reset variant and the review's above-cap drift control.
fn d_shapes() -> Vec<(&'static str, Case)> {
    let every = |period: u64, shifts: Vec<Shift>, latch_block: u64| {
        let mut case = Case::new(period, 48_000, 0, &shifts);
        case.cadence = Cadence::EveryCallback;
        case.latch = case.middle(latch_block);
        case
    };
    let mut shapes: Vec<(&str, Case)> = Vec::new();
    // D1: 960 frames, block 41 alone -2.1 ms, latch mid 32; and with a declared reset at 27.
    let d1 = every(960, vec![Shift::new(Kind::Capture, -D, 41, 1)], 32);
    let mut d1r = d1.clone();
    d1r.declared = vec![27];
    shapes.push(("D1 block 41 alone", d1));
    shapes.push(("D1 with a declared reset at 27", d1r));
    // D2: 240 frames, latch mid 32, a service through 31 then one draining 32 to 107; 107 -2.1 ms.
    let mut d2 = Case::new(240, 48_000, 0, &[Shift::new(Kind::Capture, -D, 107, 1)]);
    d2.latch = d2.middle(32);
    d2.cadence = Cadence::Steps(vec![d2.stamp(31).0, d2.stamp(107).0]);
    shapes.push(("D2 one drain of 76, block 107 displaced", d2));
    // D3: 768 frames, blocks 0 to 43 -2.1 ms, 48 declared, latch mid 32; services through 31, then 48.
    let mut d3 = Case::new(768, 48_000, 0, &[Shift::new(Kind::Capture, -D, 0, 44)]);
    d3.declared = vec![48];
    d3.latch = d3.middle(32);
    d3.cadence = Cadence::Steps(vec![d3.stamp(31).0, d3.stamp(48).0]);
    shapes.push(("D3 displaced from block 0, return outside the support", d3));
    // D4: 960, every callback, latch mid 32: 32 -2.1 ms, 33 to 36 -0.2 ms.
    shapes.push((
        "D4 sharp departure then a shallow plateau",
        every(960, vec![Shift::new(Kind::Capture, -D, 32, 1), Shift::new(Kind::Capture, -200_000, 33, 4)], 32),
    ));
    // D5: 4096, fresh, 1 and 3 -2.1 ms, 5 declared, latch mid 2, one service after block 5.
    let mut d5 = Case::new(4_096, 48_000, 0, &[Shift::new(Kind::Capture, -D, 1, 1), Shift::new(Kind::Capture, -D, 3, 1)]);
    d5.declared = vec![5];
    d5.latch = d5.middle(2);
    d5.cadence = Cadence::Steps(vec![d5.stamp(5).0]);
    shapes.push(("D5 two sparse excursions in a short segment", d5));
    // D6: 960, latch mid 32: 32 -2.2, 33 +2.9, 34 and 35 -1.9 ms.
    shapes.push((
        "D6 centered pair then a disagreeing pair",
        every(
            960,
            vec![
                Shift::new(Kind::Capture, -2_200_000, 32, 1),
                Shift::new(Kind::Capture, 2_900_000, 33, 1),
                Shift::new(Kind::Capture, -1_900_000, 34, 2),
            ],
            32,
        ),
    ));
    // The review's above-cap drift control: 0.15 ms per callback at 960 frames.
    let mut drift = every(960, vec![], 32);
    drift.patterns = vec![(Kind::Capture, |k| -(k as i64) * 150_000)];
    shapes.push(("drift 0.15 ms per callback", drift));
    shapes
}

/// The D shapes and the drift control under the three outcomes: none is Exact. Each outcome is
/// printed with its error against the rig's truth in frames (an Estimated start's error is
/// measured, not bounded: the maintainer's ruling).
#[test]
fn the_review_s_d_shapes_and_the_drift_control_are_never_exact() {
    let mut exact = Vec::new();
    for (name, case) in &d_shapes() {
        let run = record(case);
        let error = match (run.outcome, run.truth) {
            (Outcome::Exact(got) | Outcome::Approximate(got), Some(truth)) => Some(got as i64 - truth as i64),
            _ => None,
        };
        println!("shape {name}: {:?}, truth {:?}, error {error:?} frames, decided {:?}", run.outcome, run.truth, run.stream.shadow.decided);
        if matches!(run.outcome, Outcome::Exact(_) | Outcome::Pending) {
            exact.push(*name);
        }
    }
    assert!(exact.is_empty(), "never Exact: {exact:?}");
}

/// The second stream of a D shape (`a` displaces capture stamps only): indistinguishable from it,
/// with its truth `delta` later at the start. Acquisition began `delta` earlier and every capture
/// estimate through the last displaced block read `delta` later than A's (so B's stamps are A's),
/// every callback through that block came `delta` after its audio, and `delta` of acquisition was
/// lost before the next block, which returns B to A's line (the module's stream B, generalized to
/// a shape's own displacements).
fn twin(a: &Case, delta: i64) -> Case {
    let displaced = |k: u64| a.shifts.iter().filter(|s| s.kind == Kind::Capture && k >= s.from && k - s.from < s.len).map(|s| s.ns).sum::<i64>();
    let last = a.shifts.iter().map(|s| s.from + s.len - 1).max().expect("a displaced shape");
    let mut shifts: Vec<Shift> =
        (0..=last).filter(|&k| displaced(k) + delta != 0).map(|k| Shift::new(Kind::Capture, displaced(k) + delta, k, 1)).collect();
    shifts.push(Shift::new(Kind::Dispatch, delta, 0, last + 1));
    shifts.push(Shift::gap(delta, last + 1));
    let mut b = a.clone();
    b.shifts = shifts;
    b.opened = a.opened - delta.unsigned_abs();
    b.latch = a.at() - b.opened;
    b
}

/// The D shapes' twins: each shape (not the drift control, which displaces no block) beside a
/// second stream whose every callback, frame count and stamp is the shape's and whose truth lies
/// the start block's displacement later: one outcome for both, never Exact, each error printed.
#[test]
fn each_d_shape_and_its_twin_get_one_outcome_never_exact() {
    for (name, a) in d_shapes().into_iter().filter(|(_, case)| !case.shifts.is_empty()) {
        let delta = -a.shifts[0].ns;
        let b = twin(&a, delta);
        for callback in 0..200 {
            assert_eq!(a.stamp(callback), b.stamp(callback), "{name}, callback {callback}: delivery and stamps");
        }
        assert!(a.direction_valid(200) && b.direction_valid(200), "{name}: stamps a backend can report");
        let step = (delta as u64 * a.rate).div_ceil(1_000_000_000);
        assert_eq!(b.truth(b.at()).zip(a.truth(a.at())).map(|(tb, ta)| tb.abs_diff(ta)), Some(step), "{name}: the truths differ by {step} frames");
        let (ra, rb) = (record(&a), record(&b));
        let error = |run: &Run| match (run.outcome, run.truth) {
            (Outcome::Exact(got) | Outcome::Approximate(got), Some(truth)) => Some(got as i64 - truth as i64),
            _ => None,
        };
        println!(
            "twin {name}: {:?}, decided {:?}; error A {:?}, error B {:?} frames (truths {:?} and {:?})",
            ra.outcome,
            ra.stream.shadow.decided,
            error(&ra),
            error(&rb),
            ra.truth,
            rb.truth
        );
        assert_not_exact(name, &ra, &rb);
    }
}
