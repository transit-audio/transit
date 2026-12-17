//! The transcendental functions of the device (ADR 0053 decision 7), in f32 apart from the exact gain
//! conversion and the ballistics' `exp`, and only these: `log2` and the per-sample gain conversion on
//! the signal path; `tan`, `exp2` and `exp` at control rate and when a parameter is set. The six
//! attack and release coefficients use the f64 `exp` (a deviation from the record's f32 list: an f32
//! coefficient near 1 cannot hold a long time constant to within one sample). Every one forwards to the portable
//! math seam on every build, `std` or not (ADR 0055, 2.6), so desktop and bare metal run the same code.
//!
//! The dry/processed transition's table (#816, ADR 0053 M1) is computed in `prepare` only, with the
//! f64 `cos`; nothing in the render, the setters or `reset` calls it.
//!
//! The per-sample gain conversion takes the seam's exact path (ADR 0055, 2.9: `exp2` in f64, rounded
//! once), the choice ADR 0055 proposes for this device unless it is over its CPU budget.

/// Decibels per doubling of amplitude, `20·log10(2)`, as the literal the record names (`6.020_6`).
pub(crate) const LOG2_TO_DB: f32 = transit_math::consts::LOG2_TO_DB;
/// pi.
pub(crate) const PI: f32 = core::f32::consts::PI;

/// Base-2 logarithm.
#[inline]
pub(crate) fn log2(x: f32) -> f32 {
    transit_math::f32::log2(x)
}

/// `2^x`.
#[inline]
pub(crate) fn exp2(x: f32) -> f32 {
    transit_math::f32::exp2(x)
}

/// `e^x`.
#[inline]
pub(crate) fn exp(x: f32) -> f32 {
    transit_math::f32::exp(x)
}

/// `e^x` in f64: the ballistics' coefficients only (control rate; see `processor::time_coef_f64`).
#[inline]
pub(crate) fn exp_f64(x: f64) -> f64 {
    transit_math::f64::exp(x)
}

/// Cosine in radians, in f64: the transition table only (`prepare`).
#[inline]
pub(crate) fn cos_f64(x: f64) -> f64 {
    transit_math::f64::cos(x)
}

/// Tangent in radians.
#[inline]
pub(crate) fn tan(x: f32) -> f32 {
    transit_math::f32::tan(x)
}

/// A gain in dB as a linear amplitude factor (exact: ADR 0055, 2.9). At or below -144 dB, and NaN,
/// it is exactly 0; 0 dB is exactly 1.
#[inline]
pub(crate) fn db_to_gain(db: f32) -> f32 {
    transit_math::gain::db_to_gain(db)
}
