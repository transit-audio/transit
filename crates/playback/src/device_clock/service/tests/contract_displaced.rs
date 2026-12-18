//! Contract rows: displaced stamps (capture, host, common and backend-clock displacements, steps,
//! ramps, plateaus and returns) on a continuous stream.
use super::contract::{Exclusion::*, Reason::*, Required, base, ms, refused, row, row_changed, stamps};
use super::displaced::{Cadence, Case, Kind, MS, OPENED, Shape, Shift};
use super::displaced_stream::{record, record_latched};

fn at_middle(mut case: Case, callback: u64) -> Case {
    case.latch = case.middle(callback);
    case
}

fn with(mut case: Case, shifts: &[Shift]) -> Case {
    case.shifts.extend_from_slice(shifts);
    case
}

fn four_displaced(shape: Shape) -> Case {
    let mut case = with(base(ms(250)), &[Shift::new(Kind::Capture, -20 * MS, 2, 4)]);
    case.shape = shape;
    case
}

#[test]
fn original_four_displaced() {
    row("Original four displaced", &record(&four_displaced(Shape::Separate)), Some(12_000), refused(Unstable));
}

#[test]
fn original_four_displaced_duplex() {
    let run = record(&four_displaced(Shape::Eligible));
    row("Original four displaced, duplex", &run, Some(12_000), Required::Ordinal(run.ordinal.unwrap()));
}

#[test]
fn original_four_displaced_paired_wasapi_shape() {
    row("Original four displaced, paired-WASAPI shape", &record(&four_displaced(Shape::PairedWasapi)), Some(12_000), refused(Unstable));
}

#[test]
fn three_displaced() {
    let case = with(base(ms(250)), &[Shift::new(Kind::Capture, -20 * MS, 2, 3)]);
    row("Three displaced", &record(&case), Some(12_000), refused(Unstable));
}

#[test]
fn five_displaced() {
    let case = with(base(ms(250)), &[Shift::new(Kind::Capture, -20 * MS, 2, 5)]);
    row("Five displaced", &record(&case), Some(12_000), refused(Unstable));
}

#[test]
fn common_minus_20_ms() {
    let case = with(base(ms(250)), &[Shift::new(Kind::Common, -20 * MS, 2, 4)]);
    row("Common -20 ms", &record(&case), Some(12_000), refused(Unstable));
}

#[test]
fn hard_reset() {
    let case = Case::new(1_024, 96_000, ms(50), &[Shift::new(Kind::Capture, -20 * MS, 2, 12)]);
    row("Hard reset", &record(&case), Some(4_800), refused(Unstable));
}

#[test]
fn reset_then_displaced() {
    let case = at_middle(Case::new(1_024, 96_000, 0, &[Shift::new(Kind::Capture, -20 * MS, 2, 30)]), 22);
    row("Reset then displaced", &record(&case), Some(23_040), refused(Changed));
}

#[test]
fn full_fit_bypass() {
    let case = with(base(725_333_334), &[Shift::new(Kind::Capture, -3 * MS, 2, 7)]);
    row("Full-fit bypass", &record(&case), Some(34_816), refused(Unstable));
}

#[test]
fn f2_transition_across_an_unsupported_group() {
    let case = at_middle(with(base(0), &[Shift::new(Kind::Capture, -10 * MS, 8, 1), Shift::onward(Kind::Capture, -20 * MS, 9)]), 11);
    row("F2 transition across an unsupported group", &record(&case), Some(47_104), refused(Unstable));
}

#[test]
fn f3a_abrupt_step() {
    let case = with(base(725_333_334), &[Shift::new(Kind::Capture, -2_500_000, 2, 7)]);
    row("F3a abrupt step", &record(&case), Some(34_816), refused(Unstable));
}

#[test]
fn b2_constant() {
    let case = with(base(725_333_334), &[Shift::new(Kind::Capture, -1_900_000, 2, 6)]);
    row("B2 constant", &record(&case), Some(34_816), stamps(34_816, 97, E3));
}

#[test]
fn b2_biased_alternation() {
    let mut case = base(725_333_334);
    case.patterns = vec![(Kind::Capture, |k| match k {
        2..=7 if k.is_multiple_of(2) => -3_250_000,
        2..=7 => -1_150_000,
        _ => 0,
    })];
    row("B2 biased alternation", &record(&case), Some(34_816), refused(Unstable));
}

#[test]
fn b2_ramp() {
    let mut case = base(725_333_334);
    case.patterns = vec![(Kind::Capture, |k| if k <= 7 { -(2_730_000 * k as i64) / 7 } else { 0 })];
    row("B2 ramp", &record(&case), Some(34_816), refused(Unstable));
}

#[test]
fn b2_sawtooth() {
    const SAW: [i64; 8] = [0, -700_000, -600_000, -1_300_000, -1_200_000, -1_900_000, -1_800_000, -2_500_000];
    let mut case = base(725_333_334);
    case.patterns = vec![(Kind::Capture, |k| SAW.get(k as usize).copied().unwrap_or(0))];
    row("B2 sawtooth", &record(&case), Some(34_816), refused(Unstable));
}

#[test]
fn b2_observed_interval() {
    let mut case = with(base(ms(640)), &[Shift::new(Kind::Capture, -1_900_000, 2, 7)]);
    case.cadence = Cadence::EveryThird;
    row("B2 observed interval", &record(&case), Some(30_720), stamps(30_720, 97, E3));
}

#[test]
fn f7_host_only_persistent_step() {
    let case = at_middle(with(base(0), &[Shift::onward(Kind::Host, 20 * MS, 8)]), 10);
    row("F7 host-only persistent step", &record(&case), Some(43_008), refused(Unstable));
}

#[test]
fn f7b_host_only_step_settled() {
    let case = at_middle(with(base(0), &[Shift::onward(Kind::Host, 20 * MS, 8)]), 30);
    row("F7b host-only step, settled", &record(&case), Some(124_928), stamps(123_968, 1, E5));
}

#[test]
fn b_skew() {
    let mut case = at_middle(with(base(0), &[Shift::onward(Kind::Host, 3 * MS, 8)]), 10);
    case.backend_scale = Some((10_005, 10_000));
    row("B-skew", &record(&case), Some(43_008), refused(Unstable));
}

fn c_drift() -> Case {
    let mut case = Case::new(4_096, 16_000, ms(5_000), &[]);
    case.line_scale = Some((10_045, 10_000));
    case
}

#[test]
fn c_drift_truthful_slow_line() {
    row_changed(
        "C-drift",
        &record(&c_drift()),
        Some(79_642),
        refused(Unstable),
        None,
        "no drift allowance: the 0.5 percent drift moves the level beyond B_LEVEL over the basis span (Unstable, Level)",
    );
}

#[test]
fn c_step() {
    let case = at_middle(with(c_drift(), &[Shift::onward(Kind::Capture, -2_500_000, 12)]), 13);
    let truth = case.truth(case.at());
    row("C-step", &record(&case), truth, refused(Unstable));
}

fn r3(latch_middle_of: u64) -> Case {
    at_middle(with(base(0), &[Shift::onward(Kind::Capture, -20 * MS, 8)]), latch_middle_of)
}

#[test]
fn r3_early() {
    row("R3 early", &record(&r3(10)), Some(43_008), refused(Unstable));
}

#[test]
fn r3_early_later_latch() {
    row("R3 early, later latch", &record(&r3(14)), Some(59_392), refused(Changed));
}

#[test]
fn r3_latch_middle_of_22() {
    row("R3, latch middle of 22", &record(&r3(22)), Some(92_160), stamps(93_120, 1, E5));
}

#[test]
fn r3_later_second_take() {
    row("R3 later", &record(&r3(90)), Some(370_688), stamps(371_648, 1, E5));
}

#[test]
fn r3_later_after_jitter() {
    let mut case = at_middle(with(base(0), &[Shift::new(Kind::Capture, -20 * MS, 70, 30)]), 90);
    case.patterns = vec![(Kind::Capture, |k| if k < 70 { super::displaced::bursty(k) } else { 0 })];
    row("R3 later after jitter", &record(&case), Some(370_688), stamps(371_648, 1, E5));
}

fn settling_reset(latch_middle_of: u64) -> Case {
    with(r3(latch_middle_of), &[Shift::new(Kind::Capture, 3 * MS, 20, 2)])
}

#[test]
fn r3_settling_reset() {
    row("R3 settling reset", &record(&settling_reset(22)), Some(92_160), refused(Unstable));
}

#[test]
fn r3_settling_reset_later_latch() {
    row("R3 settling reset, later latch", &record(&settling_reset(26)), Some(108_544), refused(Changed));
}

fn f1(plateau: i64) -> Case {
    with(base(ms(250)), &[Shift::new(Kind::Common, plateau, 2, 11)])
}

#[test]
fn f1_reversal_before_commitment() {
    row("F1 reversal before commitment", &record(&f1(20 * MS)), Some(12_000), refused(Unstable));
}

#[test]
fn f1_reversal_before_commitment_worker_every_50_ms() {
    let mut case = f1(20 * MS);
    case.cadence = Cadence::Every50MsOverflow;
    row("F1 reversal before commitment, worker every 50 ms", &record(&case), Some(12_000), refused(Unstable));
}

#[test]
fn f1_reversal_before_commitment_duplex() {
    let mut case = f1(20 * MS);
    case.shape = Shape::Eligible;
    let run = record(&case);
    row("F1 reversal before commitment, duplex", &run, Some(12_000), Required::Ordinal(run.ordinal.unwrap()));
}

#[test]
fn f1_small_plateau() {
    row("F1 small plateau", &record(&f1(2_500_000)), Some(12_000), refused(Unstable));
}

/// The deadline-edge schedule: the worker every 5 ms to the latch, once just after it (the start
/// seen Started: the deadline is set), then, with `deadline_step` only at the deadline before the
/// step that drains block 14, else only at block 14's delivery.
fn deadline_edge(plateau: i64, deadline_step: bool) -> (Case, u64) {
    let mut case = f1(plateau);
    let t = case.at();
    let mut steps: Vec<u64> = (1..=50).map(|k| OPENED + k * 5_000_000).collect();
    steps.push(t + 1);
    if deadline_step {
        steps.push(t + 1 + crate::record::start::mapping::WAIT_NS);
    }
    steps.push(case.stamp(14).0);
    case.cadence = Cadence::Steps(steps);
    (case, t)
}

fn deadline_edge_row(name: &'static str, plateau: i64, deadline_step: bool) {
    let (case, t) = deadline_edge(plateau, deadline_step);
    row(name, &record_latched(&case, t, t), Some(12_000), refused(Unstable));
}

#[test]
fn deadline_edge_reversal_14_in_the_deadline_step() {
    deadline_edge_row("Deadline-edge reversal, F1, 14 in the deadline's step", 20 * MS, false);
}

#[test]
fn deadline_edge_reversal_14_one_step_after() {
    deadline_edge_row("Deadline-edge reversal, F1, 14 one step after", 20 * MS, true);
}

#[test]
fn deadline_edge_reversal_small_plateau_14_in_the_deadline_step() {
    deadline_edge_row("Deadline-edge reversal, F1 small plateau, 14 in the deadline's step", 2_500_000, false);
}

#[test]
fn deadline_edge_reversal_small_plateau_14_one_step_after() {
    deadline_edge_row("Deadline-edge reversal, F1 small plateau, 14 one step after", 2_500_000, true);
}

#[test]
fn r2_plateau_reversing() {
    let case = Case::new(2_048, 48_000, ms(250), &[Shift::new(Kind::Common, 20 * MS, 2, 17)]);
    row("R2 plateau reversing", &record(&case), Some(12_000), refused(Unstable));
}

#[test]
fn r2_long_plateau() {
    let case = Case::new(2_048, 48_000, ms(250), &[Shift::new(Kind::Common, 20 * MS, 2, 79)]);
    row("R2 long plateau", &record(&case), Some(12_000), refused(Unstable));
}

#[test]
fn dip_during_the_hold() {
    let case = Case::new(2_048, 48_000, ms(250), &[Shift::new(Kind::Common, 20 * MS, 2, 17), Shift::onward(Kind::Common, 20 * MS, 23)]);
    row("Dip during the hold", &record(&case), Some(12_000), refused(Unstable));
}

#[test]
fn partial_return() {
    let mut case = with(base(ms(250)), &[Shift::new(Kind::Common, 10 * MS, 2, 11), Shift::onward(Kind::Common, 5_400_000, 13)]);
    case.patterns = vec![(Kind::Common, |k| if k.is_multiple_of(2) { -2_100_000 } else { 2_100_000 })];
    row("Partial return", &record(&case), Some(12_000), refused(Unstable));
}

#[test]
fn c_plateau() {
    let case = with(base(ms(1_152)), &[Shift::new(Kind::Common, 20 * MS, 8, 4)]);
    row("C plateau", &record(&case), Some(55_296), refused(Unstable));
}

fn late_return(plateau: i64, returns_at: u64) -> Case {
    at_middle(with(base(0), &[Shift::new(Kind::Common, plateau, 0, returns_at)]), 10)
}

#[test]
fn late_return_at_13() {
    row("Late return at 13", &record(&late_return(20 * MS, 13)), Some(43_008), refused(Unstable));
}

#[test]
fn late_small_return_at_13() {
    row("Late small return at 13", &record(&late_return(2_500_000, 13)), Some(43_008), refused(Unstable));
}

#[test]
fn late_return_at_14_committed_before_the_return_is_e1() {
    // The 5 ms worker drains 13 (1195.17 ms) in a step of its own, before 14 (1280.5 ms).
    row("Late return at 14, 13 drained alone", &record(&late_return(20 * MS, 14)), Some(43_008), stamps(42_048, 1, E1));
}

#[test]
fn late_return_at_14_drained_with_its_return() {
    // A worker every third callback drains 12, 13 and 14 in one step.
    let mut case = late_return(20 * MS, 14);
    case.cadence = Cadence::EveryThird;
    row("Late return at 14, drained with 14", &record(&case), Some(43_008), refused(Unstable));
}

#[test]
fn interval_counterexample() {
    let case = Case::new(1_024, 48_000, ms(2_400), &[Shift::new(Kind::Common, 20 * MS, 100, 3), Shift::onward(Kind::Common, 8 * MS, 103)]);
    row("Interval counterexample", &record(&case), Some(115_200), refused(Unstable));
}
