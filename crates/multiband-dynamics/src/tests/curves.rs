//! The static curves (decisions 3.2 to 3.4 and 14), on given dB inputs: plain arithmetic, so exact
//! values where the arithmetic is exact. Negative control in process: the inverted upward readings
//! give other values than the record's 2 dB.

use crate::curves::{BOOST_CAP_DB, KNEE_DB, boost_target_db, downward_db, static_change_db, upward_db};

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() <= 4.0 * f32::EPSILON * b.abs().max(1.0)
}

#[test]
fn downward_eight_to_one_leaves_one_db_above_the_threshold() {
    // 8 dB above at 8:1: 7 dB reduction (exact: 1 - 1/8 = 0.875, 0.875·8 = 7).
    assert_eq!(downward_db(-12.0, -20.0, 8.0), 7.0);
    // The record's worked example: Td = -20 dB, 8:1, L = -8 dB gives 10.5 dB, output -18.5 dB.
    assert_eq!(downward_db(-8.0, -20.0, 8.0), 10.5);
    // Above the knee the output level is Td + (L - Td)/Rd, for every ratio.
    for ratio in [1.0f32, 2.0, 4.0, 8.0, 100.0] {
        for over in [3.5f32, 6.0, 12.0, 40.0] {
            let out = -20.0 + over - downward_db(-20.0 + over, -20.0, ratio);
            assert!(close(out, -20.0 + over / ratio), "{ratio}:1, {over} dB over: {out}");
        }
    }
    // Below the knee nothing; at 1:1 nothing anywhere.
    assert_eq!(downward_db(-23.5, -20.0, 8.0), 0.0);
    assert_eq!(downward_db(0.0, -20.0, 1.0), 0.0);
}

#[test]
fn upward_three_to_one_lifts_three_db_below_to_one_db_below() {
    // Settled point 5: Tu = -40 dB at 3:1, L = -43 dB (the knee's edge) gives 2 dB, output -41 dB.
    let s = 1.0f32 - 1.0 / 3.0;
    assert_eq!(upward_db(-43.0, -40.0, 3.0), s * 36.0 / 12.0);
    assert!(close(upward_db(-43.0, -40.0, 3.0), 2.0));
    // L = -49 dB gives 6 dB, output -43 dB.
    assert!(close(upward_db(-49.0, -40.0, 3.0), 6.0));
    // Below the knee the output level is Tu - (Tu - L)/Ru.
    for ratio in [1.5f32, 3.0, 20.0] {
        for under in [3.5f32, 9.0, 30.0] {
            let out = -40.0 - under + upward_db(-40.0 - under, -40.0, ratio);
            assert!(close(out, -40.0 - under / ratio), "{ratio}:1, {under} dB under: {out}");
        }
    }
    assert_eq!(upward_db(-36.5, -40.0, 3.0), 0.0);
    // Negative control: the inverted readings (3 dB below lifted to 9 dB below, or lifted by 3 dB)
    // would give -6 dB or 3 dB of boost, not the record's 2 dB.
    let lifted = upward_db(-43.0, -40.0, 3.0);
    assert!(!close(lifted, -6.0) && !close(lifted, 3.0));
}

#[test]
fn between_the_thresholds_nothing_and_crossed_thresholds_give_boost_minus_reduction() {
    for l in [-36.0f32, -30.0, -24.0] {
        assert_eq!(static_change_db(l, -20.0, 8.0, -40.0, 3.0), 0.0, "{l}");
    }
    // Crossed: Tu = -10 above Td = -30. At L = -20 both act: boost (10)(2/3), reduction (10)(7/8).
    let change = static_change_db(-20.0, -30.0, 8.0, -10.0, 3.0);
    assert!(close(change, 10.0 * (2.0 / 3.0) - 10.0 * 0.875), "{change}");
    assert_eq!(change, boost_target_db(-20.0, -10.0, 3.0) - downward_db(-20.0, -30.0, 8.0));
}

#[test]
fn the_knee_is_continuous_in_value_and_slope_at_both_edges() {
    let h = KNEE_DB / 2.0;
    let e = 1.0e-3f32;
    for (curve, thr, sign) in [(downward_db as fn(f32, f32, f32) -> f32, -20.0f32, 1.0f32), (upward_db, -40.0, -1.0)] {
        for edge in [-h, h] {
            let at = thr + sign * edge;
            let lo = curve(at - e, thr, 8.0);
            let mid = curve(at, thr, 8.0);
            let hi = curve(at + e, thr, 8.0);
            // Value: the two sides meet within the step's change.
            assert!((hi - lo).abs() <= 2.0 * e, "value jumps at {at}: {lo} {mid} {hi}");
            // Slope: the one-sided slopes agree within the quadratic's curvature over the step.
            let left = (mid - lo) / e;
            let right = (hi - mid) / e;
            assert!((left - right).abs() <= 2e-2, "slope jumps at {at}: {left} vs {right}");
        }
    }
    // Inside the knee: the quadratic at its center is s·3²/12.
    assert_eq!(downward_db(-20.0, -20.0, 8.0), 0.875 * 9.0 / 12.0);
}

#[test]
fn the_boost_is_capped_at_36_db() {
    assert_eq!(BOOST_CAP_DB, 36.0);
    // Low band defaults (Tu = -40, 3:1): the cap is reached at -94 dBFS (54 dB under · 2/3 = 36).
    assert!(close(upward_db(-94.0, -40.0, 3.0), 36.0));
    assert_eq!(boost_target_db(-144.0, -40.0, 3.0), 36.0);
    assert_eq!(boost_target_db(-200.0, -40.0, 20.0), 36.0);
    assert!(boost_target_db(-80.0, -40.0, 3.0) < 36.0);
}
