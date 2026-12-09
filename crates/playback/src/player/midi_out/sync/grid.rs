//! The idle clock's shared grid (ADR 0043 section 5, "Idle grid"): one tempo oscillator shared by
//! every port, exact fractional crossings in fixed point ([`FX`] units per nanosecond), each deadline
//! rounded up once.

use super::timing::FX;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Segment {
    pub(super) j: i64,
    pub(super) fx: i128,
    pub(super) period: i128,
}

/// The shared idle grid.
#[derive(Default)]
pub(super) struct Grid {
    pub(super) seg: Option<Segment>,
    /// The segment before the latest tempo change, for a port still behind it.
    pub(super) prev: Option<Segment>,
    pub(super) bpm: Option<f64>,
}

/// One clock period at `bpm`, in [`FX`] units, rounded down (so an exact crossing is never pushed
/// past its whole nanosecond).
pub(super) fn period_fx(bpm: f64) -> Option<i128> {
    if !(bpm.is_finite() && bpm > 0.0) {
        return None;
    }
    let micro = (bpm * 1e6).round() as i128;
    (micro > 0).then(|| 60 * 1_000_000_000 * FX * 1_000_000 / (24 * micro))
}

impl Grid {
    pub(super) fn segment(&self, j: i64) -> Option<Segment> {
        match (self.seg, self.prev) {
            (Some(s), _) if j >= s.j => Some(s),
            (Some(_), Some(p)) if j >= p.j => Some(p),
            _ => None,
        }
    }

    pub(super) fn instant(&self, j: i64) -> Option<i128> {
        self.segment(j).map(|s| s.fx + i128::from(j - s.j) * s.period)
    }

    pub(super) fn deadline(&self, j: i64, delay_ns: i64) -> Option<u64> {
        let at = self.instant(j)?;
        let ns = at.div_euclid(FX) + i128::from(at.rem_euclid(FX) != 0) + i128::from(delay_ns);
        Some(u64::try_from(ns).unwrap_or(0))
    }

    pub(super) fn period_ns(&self, j: i64) -> f64 {
        self.segment(j).map_or(0.0, |s| s.period as f64 / FX as f64)
    }

    /// The first index of the current segment whose instant is after `target`.
    pub(super) fn first_after(&self, target: i128) -> Option<i64> {
        let s = self.seg?;
        let n = if target < s.fx { 0 } else { (target - s.fx) / s.period + 1 };
        Some(s.j + i64::try_from(n).unwrap_or(i64::MAX - s.j))
    }

    /// Seed the grid at the exact instant `fx` (index 0), with the current tempo: `None` without
    /// one, otherwise whether the grid moved.
    pub(super) fn seed(&mut self, fx: i128) -> Option<bool> {
        let period = self.bpm.and_then(period_fx)?;
        let seg = Segment { j: 0, fx, period };
        let moved = self.seg != Some(seg);
        if moved {
            self.seg = Some(seg);
            self.prev = None;
        }
        Some(moved)
    }
}
