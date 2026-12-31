//! The received unit's step rules at their thresholds, one nanosecond to each side: which Clock is a
//! new tempo at once, which is held until the next one, which joins the fit.
//!
//! PRESENT BEHAVIOR, recorded so that a replacement of the estimator can be compared with it. A line
//! pinned here is not a statement that the outcome is the wanted one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::baseline_unit::{In, Unit};

/// What the last Clock did to the measurement. Periods in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Did {
    /// A step: the window restarted, and this is the new period.
    Step(f64),
    /// A step that left no measurement (the new period is outside 5 to 1000 BPM, or two Clocks at one
    /// time): the period before it is held.
    StepWithoutMeasure { held: f64 },
    /// In the fit, which now gives this period.
    Joined(f64),
    /// Not in the fit: the period is the one before.
    HeldOut,
}

/// Plays exact Clocks at these times (ms) and says what the last one did.
fn last(at: &[f64]) -> Did {
    let mut unit = Unit::open(None);
    let (newest, before) = at.split_last().unwrap();
    for &ms in before {
        unit.send(In::Clock(ms));
    }
    let (estimate, steps) = (unit.unit.estimate(), unit.unit.steps());
    unit.send(In::Clock(*newest));
    // To the picosecond.
    let ms = |p: Option<f64>| (p.unwrap() * 1e3).round() / 1e9;
    match (unit.unit.steps() - steps, unit.unit.estimate()) {
        (1, None) => Did::StepWithoutMeasure { held: ms(unit.unit.period()) },
        (1, period) => Did::Step(ms(period)),
        (_, period) if period == estimate => Did::HeldOut,
        (_, period) => Did::Joined(ms(period)),
    }
}

const AT_20: [f64; 4] = [0.0, 20.0, 40.0, 60.0];
const AT_8: [f64; 4] = [0.0, 8.0, 16.0, 24.0];
const AT_5: [f64; 4] = [0.0, 5.0, 10.0, 15.0];

fn after(before: &[f64], cases: &[(&[f64], Did)]) {
    for (then, did) in cases {
        assert_eq!(last(&[before, then].concat()), *did, "{before:?} then {then:?}");
    }
}

/// At 20 ms per Clock the next is due at 80: more than 10 ms early is a step at once; more than 5 ms
/// off is held out; within 5 ms joins the fit. A Clock exactly at a threshold gets the milder rule.
#[test]
fn half_a_period_early_is_a_step_and_a_quarter_off_is_held_out() {
    after(
        &AT_20,
        &[
            (&[69.999_999], Did::Step(9.999_999)),
            (&[70.0], Did::HeldOut),
            (&[74.999_999], Did::HeldOut),
            (&[75.0], Did::Joined(19.0)),
            (&[85.0], Did::Joined(21.0)),
            (&[85.000_001], Did::HeldOut),
            (&[1_000.0], Did::HeldOut),
        ],
    );
}

/// At 8 ms per Clock (312.5 BPM; due at 32) a quarter period is 2 ms and the 3 ms floor is the
/// threshold; a step at once still needs half a period, 4 ms.
#[test]
fn below_twelve_milliseconds_per_clock_the_threshold_is_the_floor() {
    after(
        &AT_8,
        &[
            (&[27.999_999], Did::Step(3.999_999)),
            (&[28.0], Did::HeldOut),
            (&[28.999_999], Did::HeldOut),
            (&[29.0], Did::Joined(7.4)),
            (&[35.0], Did::Joined(8.6)),
            (&[35.000_001], Did::HeldOut),
        ],
    );
}

/// At 5 ms per Clock (500 BPM; due at 20) the floor is over half a period too: no early Clock is held
/// out, it joins or it is a step. The step here is faster than 1000 BPM, so there is no measurement
/// after it and the old period is held.
#[test]
fn below_six_milliseconds_per_clock_an_early_clock_is_never_held_out() {
    after(
        &AT_5,
        &[
            (&[16.999_999], Did::StepWithoutMeasure { held: 5.0 }),
            (&[17.0], Did::Joined(4.4)),
            (&[23.0], Did::Joined(5.6)),
            (&[23.000_001], Did::HeldOut),
        ],
    );
}

/// A Clock held out is judged at the next, against the line without it (due at 100): off by more
/// than a quarter period on the same side, both make a step; otherwise both join the fit, however
/// far the second is on the other side.
#[test]
fn a_second_clock_off_on_the_same_side_makes_the_step() {
    let held_early = [&AT_20[..], &[70.0]].concat();
    after(&held_early, &[(&[94.999_999], Did::Step(17.499_999_5)), (&[95.0], Did::Joined(18.428_571_429)), (&[130.0], Did::Joined(23.428_571_429))]);
    let held_late = [&AT_20[..], &[90.0]].concat();
    after(
        &held_late,
        &[
            (&[105.000_001], Did::Step(22.500_000_5)),
            (&[105.0], Did::Joined(21.571_428_571)),
            // 10 ms late, then on time: both join, and the tempo is off for as long as they are in the window.
            (&[100.0], Did::Joined(20.857_142_857)),
            (&[100.0, 120.0], Did::Joined(20.357_142_857)),
            // 15 ms late, then 10 ms early, which alone would be close to a step.
            (&[90.0], Did::Joined(19.428_571_429)),
        ],
    );
}

/// The first three Clocks of a window are not judged: any fourth Clock joins the fit.
#[test]
fn no_clock_is_judged_before_the_window_has_four() {
    after(&[0.0, 20.0], &[(&[48.0], Did::Joined(24.0)), (&[21.0], Did::Joined(10.5))]);
    after(&[0.0, 20.0, 40.0], &[(&[48.0], Did::Joined(16.4)), (&[140.0], Did::Joined(44.0))]);
}

/// Two Clocks at one time in a steady stream (delivered together): the second is a step with no
/// measurement, and the Clocks after it are measured from the pair, so the tempo reads far too fast
/// for several Clocks. One a nanosecond before the newest is counted and not measured.
#[test]
fn two_clocks_at_one_time_restart_the_measurement_from_the_pair() {
    after(
        &AT_20,
        &[
            (&[59.999_999], Did::HeldOut),
            (&[60.0], Did::StepWithoutMeasure { held: 20.0 }),
            (&[60.0, 80.0], Did::Joined(10.0)),
            (&[60.0, 80.0, 100.0], Did::Joined(14.0)),
            (&[60.0, 100.0], Did::Joined(20.0)),
            (&[60.0, 100.0, 120.0], Did::Joined(22.0)),
        ],
    );
}

/// How long one Clock stays in the measurement: it is the newest thirteen Clocks (twelve intervals).
/// The fifth Clock is 4 ms late and joins; the tempo is off, first slow and then fast, until the
/// eighteenth Clock pushes it out.
#[test]
fn a_late_clock_stays_in_the_measurement_for_twelve_more() {
    let stream: Vec<f64> = (0..18).map(|n| if n == 4 { 84.0 } else { 20.0 * f64::from(n) }).collect();
    let cases = [
        (4, Did::Joined(20.8)),
        (12, Did::Joined(19.956_043_956)),
        (13, Did::Joined(19.934_065_934)),
        (15, Did::Joined(19.890_109_89)),
        (16, Did::Joined(19.868_131_868)),
        (17, Did::Joined(20.0)),
    ];
    for (n, did) in cases {
        assert_eq!(last(&stream[..=n]), did, "Clock {n}, from 0");
    }
}
