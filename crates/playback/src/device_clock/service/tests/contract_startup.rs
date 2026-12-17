//! Contract rows: a stream's startup and #810's freshly opened separate inputs (fresh histories,
//! alternating stamps, singletons, long blocks, undeclared and declared gaps near the open, block
//! shapes, skew and extreme arithmetic).
use super::contract::{Reason::*, base, estimated, exact, ms, refused, row, row_at, row_changed};
use super::displaced::{Blocks, Case, Kind, MS, OPENED, Shift, bursty};
use super::displaced_stream::{RESOLVE_NS, Run, Stream, record};

fn alternating(callback: u64, ns: i64) -> i64 {
    if callback.is_multiple_of(2) { -ns } else { ns }
}

#[test]
fn reopened_generation() {
    // Generation 1 runs 2 s with every stamp 200 ms late, then closes.
    let old = Case::new(256, 48_000, 0, &[Shift::onward(Kind::Common, 200 * MS, 0)]);
    let mut first = Stream::open_generation(&old, 8_451);
    first.run_until(OPENED + ms(2_000));
    drop(first);
    // Generation 2 opens clean; the start is 20 ms after its open.
    let mut case = Case::new(256, 48_000, ms(20), &[]);
    case.opened = OPENED + ms(2_100);
    let mut stream = Stream::open_generation(&case, 8_452);
    let mut take = stream.arm();
    stream.run_until(case.at());
    take.latch(case.at(), None);
    stream.shadow.latched = Some(case.at());
    let (outcome, resolved_at) = stream.resolve(&take, RESOLVE_NS);
    stream.settle_shadow(RESOLVE_NS);
    let run = Run { outcome, resolved_at, truth: case.truth(case.at()), ordinal: None, latched: None, stream };
    row("Reopened generation", &run, Some(960), exact(960, 1));
}

#[test]
fn f4_asymmetric_startup() {
    let mut case = Case::new(256, 48_000, ms(20), &[]);
    case.patterns = vec![(Kind::Capture, |k| alternating(k, 1_500_000))];
    row_changed(
        "F4 asymmetric startup",
        &record(&case),
        Some(960),
        estimated(960, 1),
        None,
        "the support's capture phases span more than 2 ms (Range): no alternation or scatter allowance for Exact",
    );
}

fn singleton_alternation() -> Case {
    let mut case = base(ms(20));
    case.patterns = vec![(Kind::Capture, bursty)];
    case
}

#[test]
fn singleton_alternation_places() {
    row_changed(
        "Singleton alternation",
        &record(&singleton_alternation()),
        Some(960),
        estimated(960, 0),
        None,
        "Range: the support's capture phases span more than 2 ms; the start's own block within the 3 ms scatter limit of the level around it (the own-block ruling)",
    );
}

#[test]
fn singleton_alternation_callback_step() {
    let mut case = singleton_alternation();
    case.shifts = vec![Shift::onward(Kind::Dispatch, 3 * MS, 1)];
    row("Singleton alternation, callback step", &record(&case), Some(960), refused(Unstable));
}

#[test]
fn singleton_step_control() {
    let case = Case::new(4_096, 48_000, ms(20), &[Shift::new(Kind::Capture, 3 * MS, 0, 1)]);
    // 72 frames (1.5 ms) early: the isolated 3 ms capture-stamp displacement of the start's own
    // block, with no physical gap and no callback contradiction, moves the level; within the 3 ms
    // own-block limit, an honest Estimated.
    row_changed(
        "Singleton step control",
        &record(&case),
        Some(960),
        estimated(888, 0),
        None,
        "the start's own block 3 ms from the level around it, within the own-block limit (3 ms plus 1 ns); placed on the level it moves, 72 frames early",
    );
}

#[test]
fn fresh_open_810_256() {
    let case = Case::new(256, 48_000, ms(20), &[]);
    let at = case.stamp(12).0;
    row_at("#810 fresh open 256", &record(&case), Some(960), exact(960, 1), Some(at));
}

#[test]
fn fresh_open_810_4096_clean() {
    let case = base(ms(250));
    let at = case.stamp(5).0;
    row_at("#810 fresh open 4096, clean", &record(&case), Some(12_000), exact(12_000, 1), Some(at));
}

#[test]
fn fresh_open_810_4096_bursty() {
    let mut case = base(ms(250));
    case.patterns = vec![(Kind::Capture, bursty)];
    let at = case.stamp(5).0;
    row_changed(
        "#810 fresh open 4096, bursty",
        &record(&case),
        Some(12_000),
        estimated(12_000, 0),
        Some(at),
        "Range: the support's capture phases span more than 2 ms; the start's own block within the 3 ms scatter limit of the level around it (the own-block ruling)",
    );
}

#[test]
fn fresh_open_810_1024_clean() {
    let case = Case::new(1_024, 48_000, ms(100), &[]);
    let at = case.stamp(13).0;
    row_at("#810 fresh open 1024, clean", &record(&case), Some(4_800), exact(4_800, 1), Some(at));
}

#[test]
fn fresh_open_810_1024_alternating() {
    let mut case = Case::new(1_024, 48_000, ms(100), &[]);
    case.patterns = vec![(Kind::Capture, |k| alternating(k, 1_500_000))];
    let at = case.stamp(13).0;
    row_changed(
        "#810 fresh open 1024, alternating",
        &record(&case),
        Some(4_800),
        estimated(4_800, 1),
        Some(at),
        "the support's capture phases span more than 2 ms (Range): no alternation or scatter allowance for Exact",
    );
}

#[test]
fn long_blocks_at_16_khz() {
    let case = Case::new(4_096, 16_000, ms(20), &[]);
    let at = case.stamp(2).0;
    row_at("Long blocks at 16 kHz", &record(&case), Some(320), exact(320, 1), Some(at));
}

#[test]
fn t2_actual_bursty() {
    let mut case = Case::new(256, 48_000, ms(500), &[Shift::gap(200 * MS, 100)]);
    case.patterns = vec![(Kind::Capture, |k| if k < 100 { bursty(k) } else { 0 })];
    case.invalid = Some(|k| k == 100);
    let at = case.stamp(100).0;
    row_changed(
        "T2 actual bursty",
        &record(&case),
        Some(24_000),
        estimated(24_000, 0),
        Some(at),
        "Range: the support's capture phases span more than 2 ms; the start's own block within the 3 ms scatter limit of the level around it (the own-block ruling)",
    );
}

#[test]
fn t2_undeclared() {
    let case = Case::new(256, 48_000, ms(500), &[Shift::gap(200 * MS, 100)]);
    row("T2 undeclared", &record(&case), Some(24_000), refused(Unstable));
}

fn gap_after(block: u64) -> Case {
    Case::new(2_048, 48_000, ms(500), &[Shift::gap(200 * MS, block)])
}

#[test]
fn gap_after_one_810() {
    row("#810 gap-after-one", &record(&gap_after(1)), Some(14_400), refused(Unstable));
}

#[test]
fn gap_after_two_810() {
    let case = gap_after(2);
    let at = case.stamp(7).0;
    row_at("#810 gap-after-two", &record(&case), Some(14_400), refused(Unstable), Some(at));
}

#[test]
fn gap_after_three_810() {
    row("#810 gap-after-three", &record(&gap_after(3)), Some(14_400), refused(Unstable));
}

fn declared_gap_after(block: u64) -> Case {
    let mut case = gap_after(block);
    case.declared = vec![block];
    case
}

#[test]
fn gap_after_one_declared() {
    row("Gap-after-one, declared", &record(&declared_gap_after(1)), Some(14_400), exact(14_400, 1));
}

#[test]
fn gap_after_two_declared() {
    row("Gap-after-two, declared", &record(&declared_gap_after(2)), Some(14_400), exact(14_400, 1));
}

#[test]
fn gap_after_three_declared() {
    row("Gap-after-three, declared", &record(&declared_gap_after(3)), Some(14_400), exact(14_400, 1));
}

fn map_late(period: u64) -> Case {
    let mut case = Case::new(period, 48_000, 0, &[]);
    case.patterns = vec![(Kind::Capture, |k| if k < 20 { bursty(k) } else { 0 })];
    case.latch = case.middle(20);
    case
}

#[test]
fn map_late_810_740() {
    row_changed(
        "#810 map_late 740",
        &record(&map_late(740)),
        Some(15_170),
        estimated(15_170, 1),
        None,
        "the support's capture phases span more than 2 ms (Range): no alternation or scatter allowance for Exact",
    );
}

#[test]
fn map_late_810_800() {
    row_changed(
        "#810 map_late 800",
        &record(&map_late(800)),
        Some(16_400),
        estimated(16_400, 1),
        None,
        "the support's capture phases span more than 2 ms (Range): no alternation or scatter allowance for Exact",
    );
}

#[test]
fn control_810_5_8_ms() {
    let mut case = base(ms(250));
    case.patterns = vec![(Kind::Capture, |k| alternating(k, 2_900_000))];
    row_changed(
        "#810 5.8 ms control",
        &record(&case),
        Some(12_000),
        estimated(12_000, 0),
        None,
        "Range: the support's capture phases span more than 2 ms; the start's own block within the 3 ms scatter limit of the level around it (the own-block ruling)",
    );
}

#[test]
fn control_810_6_2_ms() {
    let mut case = base(ms(250));
    case.patterns = vec![(Kind::Capture, |k| alternating(k, 3_100_000))];
    row("#810 6.2 ms control", &record(&case), Some(12_000), refused(Unstable));
}

fn healthy(period: u64) -> Case {
    let mut case = Case::new(period, 48_000, ms(250), &[]);
    case.patterns = vec![(Kind::Capture, |k| alternating(k, 1_500_000))];
    case
}

#[test]
fn healthy_1_5_ms_at_256() {
    row_changed(
        "Healthy ±1.5 at 256",
        &record(&healthy(256)),
        Some(12_000),
        estimated(12_000, 1),
        None,
        "the support's capture phases span more than 2 ms (Range): no alternation or scatter allowance for Exact",
    );
}

#[test]
fn healthy_1_5_ms_at_4096() {
    row_changed(
        "Healthy ±1.5 at 4096",
        &record(&healthy(4_096)),
        Some(12_000),
        estimated(12_000, 1),
        None,
        "the support's capture phases span more than 2 ms (Range): no alternation or scatter allowance for Exact",
    );
}

#[test]
fn b5_late_first() {
    let case = Case::new(4_096, 48_000, ms(500), &[Shift::new(Kind::Dispatch, 4 * MS, 0, 1)]);
    row("B5 late first", &record(&case), Some(24_000), exact(24_000, 1));
}

#[test]
fn b5_variable_blocks() {
    let mut case = Case::new(512, 48_000, ms(1_000), &[]);
    case.blocks = Blocks::Alternate(384, 640);
    case.patterns = vec![(Kind::Capture, |k| alternating(k, 300_000))];
    row("B5 variable blocks", &record(&case), Some(48_000), exact(48_000, 97));
}

#[test]
fn r4_skew() {
    let mut case = base(ms(5_000));
    case.backend_scale = Some((9_995, 10_000));
    row("R4 skew", &record(&case), Some(240_000), exact(239_998, 3));
}

/// Device ordinals near the end of `u64` and host times near 2^63, the backend clock on its own
/// origin.
fn extreme(period: u64, rate: u64, latch: u64) -> Case {
    let mut case = Case::new(period, rate, latch, &[]);
    case.base_frame = u64::MAX - (1 << 20);
    case.opened = (1 << 63) - 100_000_000_000;
    case.backend_offset = i64::try_from(case.opened).unwrap() - 1_000_000_000;
    case
}

#[test]
fn extreme_arithmetic_8_khz() {
    let case = extreme(1_024, 8_000, ms(5_000));
    let truth = case.truth(case.at());
    assert_eq!(truth, Some(u64::MAX - (1 << 20) + 40_000));
    row("Extreme arithmetic, 8 kHz", &record(&case), truth, exact(truth.unwrap(), 1));
}

#[test]
fn extreme_arithmetic_768_khz() {
    let case = extreme(1_024, 768_000, ms(300));
    let truth = case.truth(case.at());
    assert_eq!(truth, Some(u64::MAX - (1 << 20) + 230_400));
    row("Extreme arithmetic, 768 kHz", &record(&case), truth, exact(truth.unwrap(), 1));
}
