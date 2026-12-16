//! Contract rows: dropouts (frames lost, ordinals continuous, nothing declared), missing evidence
//! (invalid stamps and lost publications), declared resets and settlement after them.
use super::contract::{Exclusion::*, Reason::*, base, estimated, exact, ms, refused, row, row_at, row_changed, stamps};
use super::displaced::{Cadence, Case, Kind, MS, OPENED, Shift};
use super::displaced_stream::{record, record_at};

fn at_middle(mut case: Case, callback: u64) -> Case {
    case.latch = case.middle(callback);
    case
}

fn with(mut case: Case, shifts: &[Shift]) -> Case {
    case.shifts.extend_from_slice(shifts);
    case
}

#[test]
fn f3b_dropout_latch_at_resumption() {
    let case = with(base(770_100_000), &[Shift::gap(2_100_000, 9)]);
    row("F3b dropout, latch at resumption", &record(&case), Some(36_864), refused(Unstable));
}

#[test]
fn b1_dropout() {
    let case = with(base(702_666_667), &[Shift::gap(20 * MS, 8)]);
    row("B1 dropout", &record(&case), Some(32_768), refused(Unstable));
}

#[test]
fn latch_inside_a_dropout() {
    let case = with(base(ms(690)), &[Shift::gap(20 * MS, 8)]);
    row("Latch inside a dropout", &record(&case), None, refused(Unstable));
}

#[test]
fn b3_small() {
    let mut case = with(base(1_068_766_667), &[Shift::gap(2_100_000, 9)]);
    case.cadence = Cadence::EveryThird;
    let at = case.stamp(17).0;
    assert_eq!(at, OPENED + 1_538_600_000, "the every-third worker drains block 15 with 17");
    row_at("B3 small", &record(&case), Some(51_200), refused(Changed), Some(at));
}

#[test]
fn b3_large() {
    let case = with(base(ms(1_096)), &[Shift::new(Kind::Dispatch, 4 * MS, 4, 1), Shift::gap(200 * MS, 8)]);
    row("B3 large", &record(&case), Some(43_008), refused(Unstable));
}

#[test]
fn concealed_gap() {
    let case = at_middle(with(base(0), &[Shift::new(Kind::Capture, 1_500_000, 0, 1), Shift::gap(3 * MS, 1)]), 0);
    row("Concealed gap", &record(&case), Some(2_048), refused(Unstable));
}

#[test]
fn gap_with_latency_change() {
    let case = with(base(ms(1_096)), &[Shift::gap(200 * MS, 8), Shift::onward(Kind::Capture, -5 * MS, 8)]);
    row("Gap with latency change", &record(&case), Some(43_008), refused(Unstable));
}

fn dense_clean_gap(gap: i64, later: u64) -> Case {
    let mut case = Case::new(256, 48_000, 0, &[Shift::gap(gap, 100)]);
    // Block 100's paired capture time is its true capture time (its stamps are clean).
    case.latch = case.true_ns(case.first_frame(100)) - case.opened + later;
    case
}

#[test]
fn dense_clean_gaps_2_1_ms_at_the_resumption() {
    row("Dense clean gaps, 2.1 ms, at the resumption", &record(&dense_clean_gap(2_100_000, 0)), Some(25_600), refused(Unstable));
}

/// The record holding the resumption (RULING 1: the dense comparison's union is kept whole, so a
/// start 100 ms later still touches it): its frames, and its earliest E5 eligibility after the
/// resumption (one nominal second after the union's final end), in µs.
fn dense_union(run: &super::displaced_stream::Run) -> ((u64, u64), u64) {
    let records = run.stream.shadow.history.store().records();
    let union = records.iter().find(|r| r.start_frame <= 25_600 && r.end_frame > 25_600).expect("a record holds the resumption");
    ((union.start_frame, union.end_frame), 1_000_000 + (union.end_frame - 25_600) * 1_000_000 / 48_000)
}

#[test]
fn dense_clean_gaps_2_1_ms_100_ms_later() {
    let run = record(&dense_clean_gap(2_100_000, ms(100)));
    assert_eq!(dense_union(&run), ((22_528, 28_672), 1_064_000), "the 2.1 ms union and its earliest E5 eligibility");
    row("Dense clean gaps, 2.1 ms, 100 ms later", &run, Some(30_400), refused(Unstable));
}

#[test]
fn dense_clean_gaps_20_ms_at_the_resumption() {
    row("Dense clean gaps, 20 ms, at the resumption", &record(&dense_clean_gap(20 * MS, 0)), Some(25_600), refused(Unstable));
}

#[test]
fn dense_clean_gaps_20_ms_100_ms_later() {
    let run = record(&dense_clean_gap(20 * MS, ms(100)));
    assert_eq!(dense_union(&run), ((22_016, 29_184), 1_074_666), "the 20 ms union and its earliest E5 eligibility");
    row("Dense clean gaps, 20 ms, 100 ms later", &run, Some(30_400), refused(Unstable));
}

#[test]
fn two_carrying_pairs() {
    let mut case = Case::new(256, 48_000, 0, &[Shift::new(Kind::Common, 6 * MS, 98, 1), Shift::gap(6 * MS, 100)]);
    // Block 98's paired capture time: its stamps all moved 6 ms.
    case.latch = case.true_ns(case.first_frame(98)) - case.opened + ms(6);
    row("Two carrying pairs", &record(&case), Some(25_376), refused(Unstable));
}

#[test]
fn round_4_a_1024() {
    let case = Case::new(1_024, 48_000, ms(2_142), &[Shift::gap(8 * MS, 100), Shift::gap(20 * MS, 102)]);
    row("Round-4 A, 1024", &record(&case), Some(102_432), refused(Unstable));
}

#[test]
fn round_4_a_4096() {
    let case = at_middle(with(base(0), &[Shift::gap(8 * MS, 10), Shift::gap(20 * MS, 12)]), 11);
    row("Round-4 A, 4096", &record(&case), Some(47_104), refused(Unstable));
}

#[test]
fn round_4_b() {
    let case = at_middle(Case::new(1_024, 48_000, 0, &[Shift::gap(5 * MS, 101), Shift::new(Kind::Host, 2_600_000, 100, 1)]), 100);
    row("Round-4 B", &record(&case), Some(102_912), refused(Unstable));
}

#[test]
fn round_4_b_second_form() {
    let case = at_middle(Case::new(1_024, 48_000, 0, &[Shift::gap(20 * MS, 101), Shift::new(Kind::Capture, 5 * MS, 101, 2)]), 103);
    row("Round-4 B, second form", &record(&case), Some(105_984), refused(Unstable));
}

fn nested(latch_middle_of: u64) -> Case {
    at_middle(with(base(0), &[Shift::gap(20 * MS, 8), Shift::new(Kind::Capture, -20 * MS, 10, 3)]), latch_middle_of)
}

#[test]
fn nested_transitions_latch_middle_of_11() {
    row("Nested transitions, middle of 11", &record(&nested(11)), Some(47_104), refused(Unstable));
}

#[test]
fn nested_transitions_latch_middle_of_16() {
    row("Nested transitions, middle of 16", &record(&nested(16)), Some(67_584), refused(Unstable));
}

#[test]
fn a_gap_return() {
    let case = at_middle(with(base(0), &[Shift::gap(20 * MS, 8), Shift::onward(Kind::Capture, -20 * MS, 12)]), 16);
    row("A-gap-return", &record(&case), Some(67_584), refused(Changed));
}

#[test]
fn long_unestablished_start() {
    let mut case = at_middle(base(0), 15);
    case.patterns = vec![(Kind::Capture, |k| match k {
        0..=11 if k.is_multiple_of(2) => -3_100_000,
        0..=11 => 3_100_000,
        _ => 0,
    })];
    row("Long unestablished start", &record(&case), Some(63_488), refused(Changed));
}

fn displaced_from_8() -> Case {
    at_middle(with(base(0), &[Shift::onward(Kind::Capture, -20 * MS, 8)]), 10)
}

#[test]
fn invalid_then_displaced() {
    let mut case = displaced_from_8();
    case.invalid = Some(|k| k == 7);
    row("Invalid then displaced", &record(&case), Some(43_008), refused(Unstable));
}

#[test]
fn dropped_then_displaced() {
    let mut case = displaced_from_8();
    case.dropped = Some(|k| k == 7);
    row("Dropped then displaced", &record(&case), Some(43_008), refused(Unstable));
}

#[test]
fn displaced_before_invalid_at_12() {
    let mut case = at_middle(with(base(0), &[Shift::new(Kind::Capture, -20 * MS, 10, 3)]), 10);
    case.invalid = Some(|k| k == 12);
    row("Displaced before Invalid at 12", &record(&case), Some(43_008), refused(Unstable));
}

#[test]
fn declared_reset_then_displaced() {
    let mut case = displaced_from_8();
    case.declared = vec![7];
    row("Declared reset then displaced", &record(&case), Some(43_008), stamps(43_968, 1, E1));
}

/// A cpal-shaped separate input whose backend callback and frame times restart about 60 s back
/// (an ALSA trigger reset after a recovered xrun) at the first block captured after 60 s; host
/// times and ordinals continue, nothing is declared.
fn alsa_restart(after_restart: u64) -> Case {
    let mut case = Case::new(1_024, 48_000, 0, &[]);
    let restart = (60 * 48_000u64).div_ceil(1_024);
    case.shifts = vec![Shift::onward(Kind::Backend, -60_000 * MS, restart)];
    case.latch = case.middle(restart) + after_restart;
    case
}

#[test]
fn alsa_backend_time_restart_in_the_rejected_block() {
    let case = alsa_restart(0);
    row("ALSA backend time restart, in the rejected block", &record(&case), case.truth(case.at()), refused(Unstable));
}

#[test]
fn alsa_backend_time_restart_500_ms_after() {
    let case = alsa_restart(ms(500));
    row("ALSA backend time restart, 500 ms after", &record(&case), case.truth(case.at()), refused(Changed));
}

#[test]
fn alsa_backend_time_restart_1_2_s_after() {
    let case = alsa_restart(ms(1_200));
    let truth = case.truth(case.at());
    row("ALSA backend time restart, 1.2 s after", &record(&case), truth, exact(truth.unwrap(), 1));
}

fn e5(latch: u64) -> Case {
    Case::new(1_024, 48_000, latch, &[Shift::onward(Kind::Capture, -20 * MS, 2)])
}

#[test]
fn e5_hole() {
    let mut case = e5(ms(1_200));
    case.dropped = Some(|k| k == 28);
    row("E5-hole", &record(&case), Some(57_600), refused(Changed));
}

#[test]
fn e5_hole_later_latch() {
    let mut case = e5(ms(1_700));
    case.dropped = Some(|k| k == 28);
    row("E5-hole, later latch", &record(&case), Some(81_600), stamps(82_560, 1, E5));
}

#[test]
fn e5_invalid() {
    let mut case = e5(ms(1_200));
    case.invalid = Some(|k| k == 28 || k == 29);
    row("E5-invalid", &record(&case), Some(57_600), refused(Changed));
}

#[test]
fn e5_invalid_later_latch() {
    let mut case = e5(ms(1_700));
    case.invalid = Some(|k| k == 28 || k == 29);
    row("E5-invalid, later latch", &record(&case), Some(81_600), stamps(82_560, 1, E5));
}

#[test]
fn drops_around_a_transition() {
    let mut case = with(base(ms(250)), &[Shift::new(Kind::Capture, -20 * MS, 2, 4)]);
    case.dropped = Some(|k| k == 3);
    // Ruling R-B (2026-12-16, the excursion judgment removed): still Unplaced, audio kept. The
    // row's only record, [8192, 16384), was found by the veto comparison AND excursion detection;
    // without excursion detection nothing records it, so the start waits and is refused at 2255 ms
    // because the dropped block left its timing unavailable (Capacity, Dropped), where it was
    // refused at 1515 ms as unstable (Unstable, Touching).
    row_changed(
        "Drops around a transition",
        &record(&case),
        Some(12_000),
        refused(CapacityDropped),
        None,
        "the timing information needed to place the take was unavailable (decided at 2255 ms; was Unstable at 1515 ms, its record found by the veto and excursion detection)",
    );
}

#[test]
fn containing_block_dropped() {
    let mut case = base(ms(250));
    case.dropped = Some(|k| k == 2);
    row("Containing block dropped", &record(&case), Some(12_000), refused(CapacityDropped));
}

#[test]
fn containing_block_invalid() {
    let mut case = base(ms(250));
    case.invalid = Some(|k| k == 2);
    row("Containing block invalid", &record(&case), Some(12_000), refused(NoTiming));
}

#[test]
fn b5_invalid_startup() {
    let mut case = base(ms(250));
    case.invalid = Some(|k| k == 0);
    row_changed(
        "B5 invalid startup",
        &record(&case),
        Some(12_000),
        estimated(12_000, 1),
        None,
        "an Invalid stamp in the second before the start: its basis holds, Exact does not (Span)",
    );
}

#[test]
fn input_opened_after_t() {
    let mut case = base(0);
    case.opened = OPENED + ms(50);
    row("Input opened after T", &record_at(&case, OPENED), None, refused(NotCaptured));
}

#[test]
fn silent_input() {
    let mut case = base(ms(250));
    case.callbacks = Some(0);
    row("Silent input", &record(&case), None, refused(NoAudio));
}

#[test]
fn all_invalid() {
    let mut case = base(ms(250));
    case.invalid = Some(|_| true);
    row("All invalid", &record(&case), Some(12_000), refused(NoTiming));
}
