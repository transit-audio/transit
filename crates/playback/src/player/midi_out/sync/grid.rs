//! The idle clock's shared grid (ADR 0043 section 5, "Idle grid"): one tempo oscillator shared by
//! every port, exact fractional crossings in fixed point ([`FX`] units per domain unit), each deadline
//! rounded up once.
//!
//! **Domains** (installment 2b). With an open, advancing audio stream the grid is anchored in the
//! output device's frames D: its crossings are exact fractional device frames, `60 * Fd / (24 * B)`
//! frames apart, and a deadline is the first device frame at or after its crossing mapped to host
//! time through the newest device clock observation (the fitted map's host time and time per frame
//! at an output frame: a stopped span, or any record with a presentation mapping), so the idle clock
//! follows the device clock while transit is stopped. Without one (no stream yet, its fit not valid
//! yet, after the stream closed, or while its observations lapse) it runs in host nanoseconds H,
//! `60e9 / (24 * B)` ns apart.
//!
//! **Handovers** keep the grid: the first observation of a runtime converts the grid's next crossing
//! (the latch the caller names) from H into that runtime's frames, and a runtime's end converts it
//! from D back into H through the last observation, each time preserving that crossing's host
//! instant within one unit of the new domain, its ordinal and every port's delay (applied by the
//! caller, once). The grid is never reset, and nothing is duplicated or caught up.

use super::timing::FX;

/// Femtoseconds per nanosecond.
const FS_PER_NS: i128 = 1_000_000;
const NS: i128 = 1_000_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Segment {
    pub(super) j: i64,
    pub(super) fx: i128,
    pub(super) period: i128,
}

/// A device clock observation: the fitted device clock map at an output frame of a runtime.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Observation {
    pub(super) runtime: u64,
    pub(super) frame: u64,
    pub(super) host_ns: u64,
    /// Host femtoseconds per output frame; 0: the nominal `1 / device_rate`.
    pub(super) frame_fs: u64,
    pub(super) device_rate: u32,
    pub(super) sample_rate: u32,
    /// Its publisher promises a record at least every this many output frames (plus one block)
    /// while its stream advances with a valid fit.
    pub(super) span_frames: u32,
}

impl Observation {
    /// Host time (FX units) of `frames` output frames after the observation's (before it when
    /// negative), in FX units of a frame, rounded down.
    fn host_of(&self, frames_fx: i128) -> i128 {
        let delta = match self.frame_fs {
            0 => frames_fx * NS / i128::from(self.device_rate.max(1)),
            fs => frames_fx * i128::from(fs) / FS_PER_NS,
        };
        i128::from(self.host_ns) * FX + delta
    }

    /// Output frames (FX units of a frame) of the host instant `host_fx` relative to the
    /// observation's frame, rounded down.
    fn frames_of(&self, host_fx: i128) -> i128 {
        let delta = host_fx - i128::from(self.host_ns) * FX;
        match self.frame_fs {
            0 => (delta * i128::from(self.device_rate)).div_euclid(NS),
            fs => (delta * FS_PER_NS).div_euclid(i128::from(fs)),
        }
    }

    /// The host time of output frame `frame` in whole nanoseconds, rounded up.
    fn host_ns_of(&self, frame: i128) -> i128 {
        let frames = frame - i128::from(self.frame);
        let (num, den) = match self.frame_fs {
            0 => (frames * NS, i128::from(self.device_rate.max(1))),
            fs => (frames * i128::from(fs), FS_PER_NS),
        };
        i128::from(self.host_ns) + num.div_euclid(den) + i128::from(num.rem_euclid(den) != 0)
    }
}

/// The unit of the grid's instants and periods.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Domain {
    /// Host nanoseconds (FX units each).
    #[default]
    Host,
    /// Output frames of `runtime` at `rate` frames per second (FX units each).
    Device { runtime: u64, rate: u32 },
}

/// The shared idle grid.
#[derive(Default)]
pub(super) struct Grid {
    pub(super) seg: Option<Segment>,
    /// The segment before the latest tempo change, for a port still behind it.
    pub(super) prev: Option<Segment>,
    pub(super) bpm: Option<f64>,
    pub(super) domain: Domain,
    /// The newest device clock observation of the domain's runtime.
    pub(super) obs: Option<Observation>,
}

/// One clock period at `bpm`, in [`FX`] units of a nanosecond, rounded down (so an exact crossing
/// is never pushed past its whole nanosecond).
pub(super) fn period_fx(bpm: f64) -> Option<i128> {
    period_units(bpm, NS)
}

/// One clock period at `bpm` in FX units of a domain unit of which there are `per_second` a
/// second, rounded down.
fn period_units(bpm: f64, per_second: i128) -> Option<i128> {
    if !(bpm.is_finite() && bpm > 0.0) {
        return None;
    }
    let micro = (bpm * 1e6).round() as i128;
    (micro > 0).then(|| 60 * per_second * FX * 1_000_000 / (24 * micro))
}

impl Grid {
    /// The observation the domain reads, when it is device frames (`None` otherwise or without one).
    fn device(&self) -> Option<&Observation> {
        match self.domain {
            Domain::Device { runtime, rate } => self.obs.as_ref().filter(|o| o.runtime == runtime && o.device_rate == rate),
            Domain::Host => None,
        }
    }

    /// One period at `bpm` in the current domain's units.
    pub(super) fn period_of(&self, bpm: f64) -> Option<i128> {
        match self.domain {
            Domain::Host => period_fx(bpm),
            Domain::Device { rate, .. } => period_units(bpm, i128::from(rate)),
        }
    }

    pub(super) fn segment(&self, j: i64) -> Option<Segment> {
        match (self.seg, self.prev) {
            (Some(s), _) if j >= s.j => Some(s),
            (Some(_), Some(p)) if j >= p.j => Some(p),
            _ => None,
        }
    }

    /// Crossing `j`'s exact instant in the domain's units.
    pub(super) fn instant(&self, j: i64) -> Option<i128> {
        self.segment(j).map(|s| s.fx + i128::from(j - s.j) * s.period)
    }

    /// The domain instant `x` as a host instant (FX units of a nanosecond).
    pub(super) fn host_fx(&self, x: i128) -> Option<i128> {
        match self.domain {
            Domain::Host => Some(x),
            Domain::Device { .. } => self.device().map(|o| o.host_of(x - i128::from(o.frame) * FX)),
        }
    }

    /// The host instant `host_fx` (FX units of a nanosecond) in the domain's units.
    pub(super) fn domain_fx(&self, host_fx: i128) -> Option<i128> {
        match self.domain {
            Domain::Host => Some(host_fx),
            Domain::Device { .. } => self.device().map(|o| i128::from(o.frame) * FX + o.frames_of(host_fx)),
        }
    }

    /// Crossing `j`'s exact host instant (FX units of a nanosecond).
    pub(super) fn host_instant(&self, j: i64) -> Option<i128> {
        self.instant(j).and_then(|x| self.host_fx(x))
    }

    /// Crossing `j`'s deadline with output delay `delay_ns`: in host time, the crossing rounded up
    /// once to a nanosecond; in device frames, the crossing rounded up once to the first device frame
    /// at or after it, then that frame's host time through the newest observation (rounded up).
    pub(super) fn deadline(&self, j: i64, delay_ns: i64) -> Option<u64> {
        let at = self.instant(j)?;
        let ns = match self.domain {
            Domain::Host => at.div_euclid(FX) + i128::from(at.rem_euclid(FX) != 0),
            Domain::Device { .. } => self.device()?.host_ns_of(at.div_euclid(FX) + i128::from(at.rem_euclid(FX) != 0)),
        };
        Some(u64::try_from(ns + i128::from(delay_ns)).unwrap_or(0))
    }

    /// Crossing `j`'s device frame (rounded up), while the grid is in device frames.
    pub(super) fn frame(&self, j: i64) -> Option<u64> {
        self.device()?;
        let at = self.instant(j)?;
        u64::try_from(at.div_euclid(FX) + i128::from(at.rem_euclid(FX) != 0)).ok()
    }

    /// The local period at crossing `j`, nanoseconds (through the newest observation in device
    /// frames).
    pub(super) fn period_ns(&self, j: i64) -> f64 {
        let Some(s) = self.segment(j) else { return 0.0 };
        match self.device() {
            None if self.domain != Domain::Host => 0.0,
            None => s.period as f64 / FX as f64,
            Some(o) => match o.frame_fs {
                0 => s.period as f64 / FX as f64 * 1e9 / f64::from(o.device_rate.max(1)),
                fs => s.period as f64 / FX as f64 * fs as f64 / 1e6,
            },
        }
    }

    /// The first index of the current segment whose instant is after the domain instant `target`.
    pub(super) fn first_after(&self, target: i128) -> Option<i64> {
        let s = self.seg?;
        let n = if target < s.fx { 0 } else { (target - s.fx) / s.period + 1 };
        Some(s.j + i64::try_from(n).unwrap_or(i64::MAX - s.j))
    }

    /// The first index of the current segment whose instant is after the host instant `host_fx`.
    pub(super) fn first_after_host(&self, host_fx: i128) -> Option<i64> {
        self.domain_fx(host_fx).and_then(|x| self.first_after(x))
    }

    /// Seed the grid at the exact host instant `host_fx` (index 0), with the current tempo: `None`
    /// without one (or without the observation the domain needs), otherwise whether the grid moved.
    pub(super) fn seed(&mut self, host_fx: i128) -> Option<bool> {
        let period = self.bpm.and_then(|bpm| self.period_of(bpm))?;
        let fx = self.domain_fx(host_fx)?;
        let seg = Segment { j: 0, fx, period };
        let moved = self.seg != Some(seg);
        if moved {
            self.seg = Some(seg);
            self.prev = None;
        }
        Some(moved)
    }

    /// Seed the grid from a handed-over crossing: ordinal `j` at the exact host instant `host_fx`,
    /// at `bpm` (the previous output worker's grid, ADR 0043 section 5, "Audio-device handover").
    /// Nothing when the grid is already seeded or the domain cannot place it.
    pub(super) fn adopt(&mut self, j: i64, host_fx: i128, bpm: f64) {
        if self.seg.is_some() {
            return;
        }
        let (Some(period), Some(fx)) = (self.period_of(bpm), self.domain_fx(host_fx)) else { return };
        self.bpm = Some(bpm);
        self.seg = Some(Segment { j, fx, period });
        self.prev = None;
    }

    /// A new tempo from crossing `latch` on (the next-tick rule): that crossing keeps its instant and
    /// the new period applies from it; the segment before stays for a port still behind it.
    pub(super) fn retempo(&mut self, bpm: f64, latch: i64) {
        let Some(period) = self.period_of(bpm) else { return };
        self.bpm = Some(bpm);
        let Some(seg) = self.seg else { return };
        if seg.period == period {
            return;
        }
        let Some(fx) = self.instant(latch) else { return };
        if latch > seg.j {
            self.prev = Some(seg);
        }
        self.seg = Some(Segment { j: latch, fx, period });
    }

    /// Re-express the grid in `domain` (reading `obs` there), converting crossing `latch` (and the
    /// previous segment, when `latch` lies in it) through host time: its host instant is kept within
    /// one unit of the new domain, the periods are those of the tempo in the new unit.
    fn rebase(&mut self, domain: Domain, obs: Option<Observation>, latch: i64) {
        let old = (self.seg, self.prev, self.host_instant(latch), self.period_of(self.bpm.unwrap_or(0.0)));
        self.domain = domain;
        self.obs = obs;
        let (Some(seg), prev, Some(host), Some(old_period)) = old else {
            // Nothing to convert (an unseeded grid, or no observation to read the old instant): the
            // grid is seeded afresh at its next use.
            self.seg = None;
            self.prev = None;
            return;
        };
        let (Some(new_period), Some(fx)) = (self.period_of(self.bpm.unwrap_or(0.0)), self.domain_fx(host)) else {
            self.seg = None;
            self.prev = None;
            return;
        };
        let scale = |period: i128| if old_period == 0 { period } else { period * new_period / old_period };
        match prev.filter(|p| latch < seg.j && latch >= p.j) {
            Some(p) => {
                let p_period = scale(p.period);
                let p_new = Segment { j: latch, fx, period: p_period };
                self.prev = Some(p_new);
                self.seg = Some(Segment { j: seg.j, fx: fx + i128::from(seg.j - latch) * p_period, period: new_period });
            }
            None => {
                self.prev = None;
                self.seg = Some(Segment { j: latch.max(seg.j), fx, period: new_period });
            }
        }
    }

    /// A device clock observation: a newer fit of the domain's runtime is taken as is (the grid stays
    /// in that runtime's frames); a runtime's first observation converts the grid's crossing `latch`
    /// into its frames (from host time, or from another runtime's frames through host time).
    pub(super) fn observe(&mut self, obs: Observation, latch: i64) {
        let domain = Domain::Device { runtime: obs.runtime, rate: obs.device_rate };
        if self.domain == domain {
            if self.obs.is_none_or(|o| obs.frame >= o.frame) {
                self.obs = Some(obs);
            }
            return;
        }
        if self.domain != Domain::Host {
            self.rebase(Domain::Host, None, latch);
        }
        self.rebase(domain, Some(obs), latch);
    }

    /// The device's clock is retired (its runtime ends, or its observations lapsed while stopped):
    /// crossing `latch` is converted into host time through the last observation, and the grid runs
    /// in host time from it until the next observation converts it back.
    pub(super) fn retire_device(&mut self, latch: i64) {
        if self.domain != Domain::Host {
            self.rebase(Domain::Host, None, latch);
        }
    }

    /// While in device frames: whether output frame `frame` lies past the reach of the newest
    /// observation (`reach` intervals of its promised span, plus `ahead` frames): the observations
    /// lapsed, and the caller falls back to host time ([`Self::retire_device`]).
    pub(super) fn expired(&self, frame: u64, reach: u64, ahead: u64) -> bool {
        self.device().is_some_and(|o| {
            o.span_frames > 0 && frame > o.frame.saturating_add(u64::from(o.span_frames).saturating_mul(reach)).saturating_add(ahead)
        })
    }

    /// The domain's runtime and newest observation, while in device frames.
    pub(super) fn observation(&self) -> Option<Observation> {
        self.device().copied()
    }
}
