//! The band split's magnitude responses for the panel's frequency strip (ADR 0053 amendment
//! 2026-12-10, D5): display only, never called by the render.

use crate::{math, sane_rate};

/// The lowest value a response reads, in dB.
pub const RESPONSE_FLOOR_DB: f32 = -144.0;

/// The magnitude in dB of the Low, Mid and High bands at `freq_hz` for the used crossovers `low_hz`
/// and `high_hz` ([`crate::used_crossovers`]): the digital response of the device's own split, the
/// bilinear transform with its prewarp. With `r(f, fc) = tan(π·f/fs) / tan(π·fc/fs)`,
/// `|LP4(fc)| = 1 / (1 + r⁴)`, `|HP4(fc)| = r⁴ / (1 + r⁴)` and the low band's allpass at 1:
/// Low = `|LP4(f1)|`, Mid = `|HP4(f1)|·|LP4(f2)|`, High = `|HP4(f1)|·|HP4(f2)|`. Every frequency is
/// clamped below Nyquist (0.49 of the rate) and the result floored at [`RESPONSE_FLOOR_DB`].
#[must_use]
pub fn band_response_db(low_hz: f32, high_hz: f32, sample_rate: f32, freq_hz: f32) -> [f32; 3] {
    let sr = sane_rate(sample_rate);
    let warp = |f: f32| math::tan(math::PI * f.max(1.0).min(crate::NYQUIST_FRACTION * sr) / sr);
    let at = warp(freq_hz);
    // `r⁴` of a crossover, and the two sides' magnitudes.
    let sides = |fc: f32| {
        let r = at / warp(fc);
        let r4 = (r * r) * (r * r);
        (1.0 / (1.0 + r4), r4 / (1.0 + r4))
    };
    let ((lp1, hp1), (lp2, hp2)) = (sides(low_hz), sides(high_hz));
    let db = |m: f32| (math::LOG2_TO_DB * math::log2(m.max(f32::MIN_POSITIVE))).max(RESPONSE_FLOOR_DB);
    [db(lp1), db(hp1 * lp2), db(hp1 * hp2)]
}
