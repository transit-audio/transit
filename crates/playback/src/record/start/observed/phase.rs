//! Exact phase arithmetic (design section a, "Arithmetic"): times multiplied by the REDUCED rate
//! `r` and frames by the reduced `q` (`R / 1e9 = r / q` with their common factor divided out), in
//! signed i128, every product checked. Levels are kept DOUBLED (sums of a middle pair, sums of an
//! adjacent pair), so no division occurs before the final rounding to a frame.
use super::history::Entry;

/// The level limit `L`: abrupt displacement, agreement, group levels, residuals.
pub(crate) const L_NS: i128 = 2_000_000;
/// The scatter allowance `S`, only for support that demonstrably alternates.
pub(crate) const S_NS: i128 = 3_000_000;
/// A side is sparse when its fourth-nearest observation starts more than this from the split.
pub(crate) const SPARSE_NS: i128 = 100_000_000;
/// The drift rate cap: a slope above it in magnitude is unsupported (zero), 0.005 = 1 / 200.
const DRIFT_CAP_DEN: i128 = 200;

/// The three phases of an observation (design section a, notation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    /// `φ`: the paired capture time `h + b - c` against the first frame.
    Capture,
    /// `ψ`: the host callback time against the END ordinal.
    Callback,
    /// `β`: the backend callback time against the END ordinal (dispatch recovery only).
    Backend,
}

/// The reduced rate: `R = r·g`, `1e9 = q·g`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Scale {
    pub r: i128,
    pub q: i128,
}

impl Scale {
    pub(crate) fn new(rate: u32) -> Self {
        let rate = i128::from(rate.max(1));
        let (mut a, mut b) = (rate, 1_000_000_000i128);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        Self { r: rate / a, q: 1_000_000_000 / a }
    }
    /// A host-clock duration in scaled units.
    pub(crate) fn ns(&self, ns: i128) -> Option<i128> {
        ns.checked_mul(self.r)
    }
    /// A frame count in scaled units.
    pub(crate) fn frames(&self, frames: i128) -> Option<i128> {
        frames.checked_mul(self.q)
    }
    /// Whether `frames` frames last at most `ns` of nominal time.
    pub(crate) fn within(&self, frames: i128, ns: i128) -> bool {
        matches!((self.frames(frames), self.ns(ns)), (Some(f), Some(n)) if f <= n)
    }
    /// An entry's value in `phase`, in scaled units (None on overflow).
    pub(crate) fn value(&self, e: &Entry, phase: Phase) -> Option<i128> {
        let first = i128::from(e.first_frame);
        let end = first + i128::from(e.frames);
        let host = i128::from(e.host_ns);
        let callback = i128::from(e.backend_callback_ns);
        let capture = i128::from(e.backend_frame_ns);
        match phase {
            Phase::Capture => self.ns(host + capture - callback)?.checked_sub(self.frames(first)?),
            Phase::Callback => self.ns(host)?.checked_sub(self.frames(end)?),
            Phase::Backend => self.ns(callback)?.checked_sub(self.frames(end)?),
        }
    }
    /// A scaled doubled difference in ns, for logs.
    pub(crate) fn doubled_to_ns(&self, doubled: i128) -> f64 {
        doubled as f64 / (2.0 * self.r as f64)
    }
}

/// A slope `num / den`: the change of a scaled value per scaled frame distance (`frames·q`), so a
/// dimensionless rate. `den > 0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Slope {
    pub num: i128,
    pub den: i128,
}

impl Slope {
    pub(crate) const ZERO: Slope = Slope { num: 0, den: 1 };
    /// A SUPPORTED slope: above the 0.005 cap in magnitude (or degenerate) it is zero.
    pub(crate) fn supported(num: i128, den: i128) -> Self {
        if den <= 0 {
            return Self::ZERO;
        }
        match num.checked_abs().and_then(|n| n.checked_mul(DRIFT_CAP_DEN)) {
            Some(scaled) if scaled <= den => Self { num, den },
            _ => Self::ZERO,
        }
    }
    /// The COMMON supported slope of two groups: the one of smaller magnitude when both have the
    /// same sign, otherwise zero.
    pub(crate) fn common(a: Slope, b: Slope) -> Slope {
        if a.num.signum() != b.num.signum() || a.num == 0 {
            return Self::ZERO;
        }
        match (a.num.checked_abs().and_then(|n| n.checked_mul(b.den)), b.num.checked_abs().and_then(|n| n.checked_mul(a.den))) {
            (Some(x), Some(y)) => {
                if x <= y {
                    a
                } else {
                    b
                }
            }
            _ => Self::ZERO,
        }
    }
}

/// Whether a DOUBLED level difference `delta2`, after charging `slope` over a frame distance of
/// `dist_num / dist_den` frames, lies within `limit_ns` (`|Δ - s·d| <= limit`). None on overflow
/// (the caller treats it as not within).
pub(crate) fn residual_within(scale: Scale, delta2: i128, slope: Slope, dist_num: i128, dist_den: i128, limit_ns: i128) -> Option<bool> {
    residual_within_times(scale, 2, delta2, slope, dist_num, dist_den, limit_ns)
}

/// As [`residual_within`] for a level difference kept `times` times over (the dense comparison's
/// medians of doubled pair centers are quadrupled).
pub(crate) fn residual_within_times(
    scale: Scale,
    times: i128,
    delta: i128,
    slope: Slope,
    dist_num: i128,
    dist_den: i128,
    limit_ns: i128,
) -> Option<bool> {
    // s·d = num/den · dist_num·q / dist_den; kept `times` over the common denominator den·dist_den.
    let den = slope.den.checked_mul(dist_den)?;
    let drift = slope.num.checked_mul(dist_num)?.checked_mul(scale.q)?.checked_mul(times)?;
    let lhs = delta.checked_mul(den)?.checked_sub(drift)?.checked_abs()?;
    let rhs = scale.ns(limit_ns)?.checked_mul(times)?.checked_mul(den)?;
    Some(lhs <= rhs)
}

/// The residual `Δ - s·d` in ns (for logs and measured maxima; not used for decisions).
pub(crate) fn residual_ns(scale: Scale, delta2: i128, slope: Slope, dist_num: i128, dist_den: i128) -> f64 {
    let drift = slope.num as f64 * dist_num as f64 * scale.q as f64 / (slope.den as f64 * dist_den as f64);
    (delta2 as f64 / 2.0 - drift) / scale.r as f64
}

/// The DOUBLED even median of up to 18 values: the sum of the middle pair (twice the middle value
/// when the count is odd). None when empty.
pub(crate) fn median2(values: &[i128]) -> Option<i128> {
    let mut sorted = [0i128; 18];
    let n = values.len().min(sorted.len());
    sorted[..n].copy_from_slice(&values[..n]);
    sorted[..n].sort_unstable();
    match n {
        0 => None,
        _ if n % 2 == 0 => sorted[n / 2 - 1].checked_add(sorted[n / 2]),
        _ => sorted[n / 2].checked_mul(2),
    }
}

/// Whether `values` (scaled, in frame order) DEMONSTRABLY ALTERNATE about the doubled median
/// `med2` (design section a line 6 i): an even count; at least one member deviating by more than
/// `L`; adjacent pairs whose members deviate in opposite directions whenever either deviates by
/// more than `L`; every pair center within `L` of the median.
pub(crate) fn alternates(scale: Scale, values: &[i128], med2: i128) -> bool {
    let Some(l2) = scale.ns(L_NS).and_then(|l| l.checked_mul(2)) else {
        return false;
    };
    let deviation = |v: i128| v.checked_mul(2).and_then(|v| v.checked_sub(med2));
    if values.is_empty() || !values.len().is_multiple_of(2) {
        return false;
    }
    let mut beyond = false;
    for &[first, second] in values.as_chunks::<2>().0 {
        let (Some(a), Some(b)) = (deviation(first), deviation(second)) else {
            return false;
        };
        let (far_a, far_b) = (a.abs() > l2, b.abs() > l2);
        beyond |= far_a || far_b;
        if (far_a || far_b) && a.signum() * b.signum() >= 0 {
            return false;
        }
        match first.checked_add(second).and_then(|center| center.checked_sub(med2)) {
            Some(off) if off.abs() <= l2 => {}
            _ => return false,
        }
    }
    beyond
}

/// How many `values` lie within `limit_ns` of the doubled median.
pub(crate) fn within_count(scale: Scale, values: &[i128], med2: i128, limit_ns: i128) -> usize {
    let Some(limit2) = scale.ns(limit_ns).and_then(|l| l.checked_mul(2)) else {
        return 0;
    };
    values.iter().filter(|&&v| v.checked_mul(2).and_then(|v| v.checked_sub(med2)).is_some_and(|d| d.abs() <= limit2)).count()
}
