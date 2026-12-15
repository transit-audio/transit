#![allow(clippy::unwrap_used, clippy::panic)]
use super::phase::{L_NS, Scale, Slope, alternates, median2, residual_within};

const RATE: u32 = 48_000;

/// `ms` milliseconds as a scaled value at 48 kHz.
fn v(ms: f64) -> i128 {
    Scale::new(RATE).ns((ms * 1e6).round() as i128).unwrap()
}

fn alt(values: &[f64]) -> bool {
    let scaled: Vec<i128> = values.iter().map(|&ms| v(ms)).collect();
    alternates(Scale::new(RATE), &scaled, median2(&scaled).unwrap())
}

#[test]
fn the_rate_is_reduced_against_a_second_before_any_product() {
    assert_eq!(Scale::new(48_000), Scale { r: 3, q: 62_500 });
    assert_eq!(Scale::new(44_100), Scale { r: 441, q: 10_000_000 });
    assert_eq!(Scale::new(8_000), Scale { r: 1, q: 125_000 });
    assert_eq!(Scale::new(768_000), Scale { r: 12, q: 15_625 });
}

#[test]
fn the_even_median_is_the_doubled_middle_pair() {
    assert_eq!(median2(&[4, 1, 3, 2]), Some(5));
    assert_eq!(median2(&[7, 1, 3]), Some(6));
    assert_eq!(median2(&[]), None);
}

#[test]
fn centered_alternation_demonstrably_alternates() {
    assert!(alt(&[-2.5, 2.5, -2.5, 2.5]));
    assert!(alt(&[2.9, -2.9]));
}

/// Each predicate of demonstrated alternation, violated alone (design mutation list: "each scatter
/// predicate", "paired-center requirement", "exhibited alternation").
#[test]
fn each_alternation_predicate_alone_refuses() {
    // An odd count whose one pair alternates and whose extra member sits on the median.
    assert!(!alt(&[-2.5, 2.5, 0.0]), "even count");
    // Flat support: nothing deviates beyond L (never alternating vacuously).
    assert!(!alt(&[-1.0, 1.0, -1.0, 1.0]), "an actual deviation beyond L");
    // Pairs (2.5, 0.5) and (-2.5, -0.5): centers within L, members on one side.
    assert!(!alt(&[2.5, 0.5, -2.5, -0.5]), "opposite-direction adjacent pairs");
    // Opposite pairs whose centers sit 2.25 ms either side of the median.
    assert!(!alt(&[-3.0, 3.0, 1.5, 7.5]), "pair centers within L of the median");
}

#[test]
fn a_slope_above_the_cap_is_unsupported_and_opposite_slopes_charge_nothing() {
    assert_eq!(Slope::supported(1, 200), Slope { num: 1, den: 200 });
    assert_eq!(Slope::supported(2, 399), Slope::ZERO);
    assert_eq!(Slope::supported(-1, 200), Slope { num: -1, den: 200 });
    let small = Slope { num: 1, den: 1_000 };
    let large = Slope { num: 4, den: 1_000 };
    assert_eq!(Slope::common(small, large), small);
    assert_eq!(Slope::common(large, small), small);
    assert_eq!(Slope::common(small, Slope { num: -1, den: 1_000 }), Slope::ZERO);
    assert_eq!(Slope::common(small, Slope::ZERO), Slope::ZERO);
}

#[test]
fn the_residual_charges_the_slope_over_the_distance() {
    let scale = Scale::new(RATE);
    // 2.5 ms over 96 000 frames (2 s) at a slope of 0.001 (2 ms): 0.5 ms residual.
    let delta2 = 2 * v(2.5);
    let slope = Slope { num: 1, den: 1_000 };
    assert_eq!(residual_within(scale, delta2, slope, 96_000, 1, L_NS), Some(true));
    assert_eq!(residual_within(scale, delta2, Slope::ZERO, 96_000, 1, L_NS), Some(false));
    assert_eq!(residual_within(scale, i128::MAX, slope, 96_000, 1, L_NS), None, "overflow is never within");
}

/// Dense slope (design mutation list): a side whose first and last pair centers rise faster than
/// 0.005 has an UNSUPPORTED slope, which charges zero drift (never the cap).
#[test]
fn a_dense_side_steeper_than_the_cap_charges_no_drift() {
    use super::dense::{DenseSide, SIDE, dense};
    let scale = Scale::new(RATE);
    let frames: [i128; SIDE] = std::array::from_fn(|i| 256 * i as i128);
    // Before: flat at 0. After: +2.5 ms level, rising 0.01 (twice the cap) across its nine.
    let flat = [0i128; SIDE];
    let steep: [i128; SIDE] = std::array::from_fn(|i| v(2.5) + scale.frames(256 * i as i128).unwrap() / 100);
    let before = DenseSide::of(scale, &flat, &frames).unwrap();
    let after_frames: [i128; SIDE] = std::array::from_fn(|i| 256 * (SIDE + i) as i128);
    let after = DenseSide::of(scale, &steep, &after_frames).unwrap();
    assert_eq!(after.slope, Slope::ZERO, "above 0.005: unsupported");
    let result = dense(scale, &before, &after);
    assert!(result.displaced, "nothing charged: the medians differ by more than L ({} ns)", result.residual_ns);
    // A supported slope on both sides is charged over the distance.
    let gentle: [i128; SIDE] = std::array::from_fn(|i| scale.frames(256 * i as i128).unwrap() / 1_000);
    let gentle_after: [i128; SIDE] = std::array::from_fn(|i| scale.frames(256 * (SIDE + i) as i128).unwrap() / 1_000);
    let (b, a) = (DenseSide::of(scale, &gentle, &frames).unwrap(), DenseSide::of(scale, &gentle_after, &after_frames).unwrap());
    assert_ne!(b.slope, Slope::ZERO);
    let charged = dense(scale, &b, &a);
    assert!(!charged.displaced && charged.residual_ns.abs() < 1.0, "{}", charged.residual_ns);
}
