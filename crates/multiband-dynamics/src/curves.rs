//! The static curves (ADR 0053 decisions 3.2 to 3.4): downward compression above the upper threshold
//! and upward compression below the lower one, each with a fixed 6 dB quadratic knee, the boost capped
//! at 36 dB. Plain arithmetic on dB values: no transcendental function.

/// The fixed knee width in dB (decision 3.3).
pub const KNEE_DB: f32 = 6.0;

/// The upward ceiling in dB (decision 3.4): the boost target never exceeds it.
pub const BOOST_CAP_DB: f32 = 36.0;

const HALF_KNEE: f32 = KNEE_DB / 2.0;
const TWICE_KNEE: f32 = 2.0 * KNEE_DB;

/// `1 - 1/R` for a ratio `R` (below 1 reads as 1).
#[inline]
fn slope(ratio: f32) -> f32 {
    1.0 - 1.0 / ratio.max(1.0)
}

/// The knee's quadratic form: 0 below `-3`, `s·(d + 3)²/12` within `±3`, `s·d` above `3`, for a
/// distance `d` into the compressing side of the threshold.
#[inline]
fn kneed(d: f32, s: f32) -> f32 {
    if d < -HALF_KNEE {
        0.0
    } else if d <= HALF_KNEE {
        let t = d + HALF_KNEE;
        s * t * t / TWICE_KNEE
    } else {
        s * d
    }
}

/// Downward compression: the reduction in dB (≥ 0) at level `level_db` for the upper threshold
/// `threshold_db` and ratio `ratio` (decision 3.2 with the knee of 3.3). Above the knee the output
/// level is `Td + (L - Td)/Rd`: at 8:1 a level 8 dB above the threshold leaves 1 dB above it.
#[inline]
pub fn downward_db(level_db: f32, threshold_db: f32, ratio: f32) -> f32 {
    kneed(level_db - threshold_db, slope(ratio))
}

/// Upward compression: the boost in dB (≥ 0) at level `level_db` for the lower threshold
/// `threshold_db` and ratio `ratio`, before the cap (decision 3.2 with the knee of 3.3). Below the
/// knee the output level is `Tu - (Tu - L)/Ru`: at 3:1 a level 3 dB below the threshold leaves 1 dB
/// below it.
#[inline]
pub fn upward_db(level_db: f32, threshold_db: f32, ratio: f32) -> f32 {
    kneed(threshold_db - level_db, slope(ratio))
}

/// The boost target the ballistics follow: [`upward_db`] capped at [`BOOST_CAP_DB`] (decision 3.4).
#[inline]
pub fn boost_target_db(level_db: f32, threshold_db: f32, ratio: f32) -> f32 {
    upward_db(level_db, threshold_db, ratio).min(BOOST_CAP_DB)
}

/// The static gain change in dB at `level_db`: the capped boost minus the reduction. Each curve
/// depends on its own threshold only, so crossed thresholds need no special case (decision 3.3).
#[inline]
pub fn static_change_db(level_db: f32, down_threshold_db: f32, down_ratio: f32, up_threshold_db: f32, up_ratio: f32) -> f32 {
    boost_target_db(level_db, up_threshold_db, up_ratio) - downward_db(level_db, down_threshold_db, down_ratio)
}
