//! Position and deadline arithmetic for the transport sender (ADR 0043 section 5).
//!
//! A record is an anchor of the applied progression: at output frame `output_frame` the transport
//! presents `position` (host time `host_ns`), advancing `sample_rate * speed / (device_rate * 1000)`
//! session samples per output frame. A later position `s` of the same lap is presented at the first
//! device frame at or after its exact fractional frame (the one rounding), whose host time follows
//! from the presentation mapping. Its sync deadline is the audible Main reference
//! `H = P(R(s)) + A / r + output_delay` (ADR 0043 section 5; ADR 0020's bare-output convention),
//! where A is the record's compensation in session samples and r the session samples per second at
//! the record's speed.
//!
//! Sixteenths are those of the record's tempo map: sixteenth `n` is at tick `240 n` from bar 1, and
//! its sample is the map's rounded sample of that tick. A position is aligned to sixteenth `n` when it
//! is exactly that sample with no fractional part.

use crate::player::applied::AppliedEvent;
use transit_time::{SampleRate, Samples, TICKS_PER_QUARTER, TempoMap};

/// Ticks per sixteenth.
const SIXTEENTH: i64 = TICKS_PER_QUARTER / 4;
/// The largest Song Position MIDI represents.
pub(super) const MAX_SPP: i64 = 16_383;
/// The preparation lead's minimum: 5 ms (ADR 0043 section 5).
const MIN_LEAD_NS: i64 = 5_000_000;
const NS: i128 = 1_000_000_000;

/// The sixteenth (from bar 1) the session position `position` is exactly at under `map`, if any:
/// the rule [`Progression::aligned`] applies to a record's position.
pub(super) fn aligned_sixteenth(map: &TempoMap, rate: SampleRate, position: Samples) -> Option<i64> {
    let sample = |n: i64| map.tick_to_samples(n.saturating_mul(SIXTEENTH), rate);
    let ticks = map.samples_to_ticks_f(position, rate);
    let mut n = (ticks / SIXTEENTH as f64).floor() as i64;
    while sample(n) < position {
        n = n.saturating_add(1);
    }
    while n > i64::MIN && sample(n - 1) >= position {
        n -= 1;
    }
    (sample(n) == position).then_some(n)
}

/// One record's progression, under the tempo map of its plan.
pub(super) struct Progression<'a> {
    event: &'a AppliedEvent,
    map: &'a TempoMap,
    rate: SampleRate,
    /// The port's output delay, nanoseconds (sanitized by the caller).
    delay_ns: i64,
}

impl<'a> Progression<'a> {
    /// `None` when the record's rates cannot describe a progression.
    pub(super) fn new(event: &'a AppliedEvent, map: &'a TempoMap, delay_ns: i64) -> Option<Self> {
        let rate = SampleRate::new(event.sample_rate).ok()?;
        (event.device_rate > 0 && event.speed > 0).then_some(Self { event, map, rate, delay_ns })
    }

    /// The anchor's position, fractional part included.
    pub(super) fn origin(&self) -> f64 {
        let p = self.event.position;
        p.sample as f64 + if p.denominator == 0 { 0.0 } else { p.fraction as f64 / p.denominator as f64 }
    }

    /// The sample of sixteenth `n`.
    pub(super) fn sample(&self, n: i64) -> Samples {
        self.map.tick_to_samples(n.saturating_mul(SIXTEENTH), self.rate)
    }

    /// The first sixteenth whose sample is at or after `p`.
    pub(super) fn first_at_or_after(&self, p: f64) -> i64 {
        let ticks = self.map.samples_to_ticks_f(p.floor() as Samples, self.rate);
        let mut n = (ticks / SIXTEENTH as f64).floor() as i64;
        while (self.sample(n) as f64) < p {
            n = n.saturating_add(1);
        }
        while n > i64::MIN && (self.sample(n - 1) as f64) >= p {
            n -= 1;
        }
        n
    }

    /// The sixteenth the anchor's position is exactly aligned to, if any.
    pub(super) fn aligned(&self) -> Option<i64> {
        let p = self.event.position;
        if p.fraction != 0 {
            return None;
        }
        let n = self.first_at_or_after(p.sample as f64);
        (self.sample(n) == p.sample).then_some(n)
    }

    /// The first position this lap does not reach: the loop end when the anchor is before it, so the
    /// progression wraps there; otherwise none.
    pub(super) fn lap_end(&self) -> Samples {
        match self.event.looped {
            Some(range) if self.event.position.sample < range.end => range.end,
            _ => Samples::MAX,
        }
    }

    /// Session samples per second at the record's speed, times 1000 (exact).
    fn rate_milli(&self) -> i128 {
        i128::from(self.event.sample_rate) * i128::from(self.event.speed)
    }

    /// Main's compensation A as time at the record's speed, rounded up: A session samples are
    /// `A * device_rate * 1000 / rate_milli` output frames, timed like any frames
    /// ([`Self::frames_ns`]).
    fn compensation_ns(&self) -> i128 {
        let a = i128::from(self.event.compensation);
        let (num, den) = match self.event.frame_fs {
            0 => (a * NS * 1000, self.rate_milli()),
            fs => (a * i128::from(self.event.device_rate) * 1000 * i128::from(fs), self.rate_milli() * 1_000_000),
        };
        (num + den - 1) / den
    }

    /// The host time of `frames` (at least 0) output frames after the anchor's, in nanoseconds,
    /// rounded up: through the fitted device clock map's time per frame when the record carries it
    /// (ADR 0043 section 1), otherwise at the nominal device rate.
    fn frames_ns(&self, frames: i128) -> i128 {
        match self.event.frame_fs {
            0 => {
                let dr = i128::from(self.event.device_rate);
                (frames * NS + dr - 1) / dr
            }
            fs => (frames * i128::from(fs) + 999_999) / 1_000_000,
        }
    }

    /// The sync deadline of position `s` (at or after the anchor in this lap), or `None` without a
    /// valid presentation mapping.
    pub(super) fn deadline(&self, s: Samples) -> Option<i64> {
        let host = i128::from(self.event.host_ns?);
        let frames = (s as f64 - self.origin()) * f64::from(self.event.device_rate) * 1000.0 / self.rate_milli() as f64;
        let frames = if frames.is_finite() && frames > 0.0 { frames.ceil() as i128 } else { 0 };
        let presented = host + self.frames_ns(frames);
        i64::try_from(presented + self.compensation_ns() + i128::from(self.delay_ns)).ok()
    }

    /// The deadline of the anchor itself: where a Stop for this discontinuity is due.
    pub(super) fn boundary(&self) -> Option<i64> {
        let host = i128::from(self.event.host_ns?);
        i64::try_from(host + self.compensation_ns() + i128::from(self.delay_ns)).ok()
    }

    /// The position presented at sync deadline `deadline`, approximately (to start a search near it).
    pub(super) fn position_at(&self, deadline: i64) -> Option<f64> {
        let base = self.boundary()?;
        let ns = (deadline - base).max(0) as f64;
        Some(self.origin() + ns * self.rate_milli() as f64 / (1e9 * 1000.0))
    }

    /// The preparation lead before sixteenth `n`: `max(one tick period, 5 ms)` at that point's tempo
    /// and the record's speed, rounded up.
    pub(super) fn lead_ns(&self, n: i64) -> i64 {
        self.lead_at_tick(n.saturating_mul(SIXTEENTH))
    }

    /// The preparation lead before model tick `tick`: `max(one tick period, 5 ms)`, rounded up.
    pub(super) fn lead_at_tick(&self, tick: i64) -> i64 {
        let period = self.period_at_tick(tick);
        let period = if period.is_finite() && period > 0.0 { period.ceil() as i64 } else { 0 };
        period.max(MIN_LEAD_NS)
    }

    /// One MIDI clock period (a 24th of a quarter) at model tick `tick`'s tempo and the record's
    /// speed, in nanoseconds, unrounded.
    pub(super) fn period_at_tick(&self, tick: i64) -> f64 {
        let bpm = self.map.tempo_at_tick(tick);
        60e9 / (24.0 * bpm) * 1000.0 / f64::from(self.event.speed)
    }

    /// The session position (fractional) of MIDI clock crossing `k`: quarter `k / 24`, model tick
    /// `40 k` from bar 1, through the record's tempo map, unrounded (ADR 0043 section 5).
    pub(super) fn crossing(&self, k: i64) -> f64 {
        self.map.tick_to_samples_f(k.saturating_mul(CLOCK_TICKS), self.rate)
    }

    /// The first clock crossing at or after the session position `p`.
    pub(super) fn first_crossing_at_or_after(&self, p: f64) -> i64 {
        let ticks = self.map.samples_to_ticks_f(p.floor() as Samples, self.rate);
        let mut k = (ticks / CLOCK_TICKS as f64).floor() as i64;
        while self.crossing(k) < p {
            k = k.saturating_add(1);
        }
        while k > i64::MIN && self.crossing(k - 1) >= p {
            k -= 1;
        }
        k
    }

    /// The sync deadline of the fractional session position `s` (at or after the anchor in this
    /// lap): the first device frame at or after its exact fractional frame (the one rounding; a
    /// value within a millionth of a frame of a whole frame counts as that frame, so floating-point
    /// noise never adds a frame), then the presentation mapping, compensation and output delay as
    /// [`Self::deadline`]. `None` without a valid presentation mapping.
    pub(super) fn deadline_f(&self, s: f64) -> Option<i64> {
        let host = i128::from(self.event.host_ns?);
        let presented = host + self.frames_ns(self.frames_to(s));
        i64::try_from(presented + self.compensation_ns() + i128::from(self.delay_ns)).ok()
    }

    /// The output frames from the anchor's to the first device frame at or after the fractional
    /// session position `s` (0 at or before the anchor): the one rounding of [`Self::deadline_f`].
    fn frames_to(&self, s: f64) -> i128 {
        let frames = (s - self.origin()) * f64::from(self.event.device_rate) * 1000.0 / self.rate_milli() as f64;
        if frames.is_finite() && frames > 0.0 {
            let whole = frames.round();
            (if (frames - whole).abs() < 1e-6 { whole } else { frames.ceil() }) as i128
        } else {
            0
        }
    }

    /// The device frame presenting the fractional session position `s` (rounded up, as
    /// [`Self::deadline_f`] rounds it).
    pub(super) fn frame_f(&self, s: f64) -> u64 {
        self.event.output_frame.saturating_add(u64::try_from(self.frames_to(s)).unwrap_or(u64::MAX))
    }

    /// The exact (unrounded) compensated presentation instant of the fractional session position
    /// `s`, without the output delay, in units of [`FX`] per nanosecond: the shared idle grid's
    /// origin at a running-to-idle handoff (ADR 0043 section 5).
    pub(super) fn instant_fx(&self, s: f64) -> Option<i128> {
        let host = i128::from(self.event.host_ns?);
        let delta = (s - self.origin()).max(0.0);
        if !delta.is_finite() {
            return None;
        }
        // Whole samples in exact integer arithmetic (rounded down), the fraction in floating point.
        // One session sample is `unit / rate` FX: at the nominal device rate, or `device_rate * 1000
        // / rate` frames of the fitted map's `frame_fs` femtoseconds (one femtosecond is 1000 FX).
        let whole = delta.floor();
        let rate = self.rate_milli();
        let unit = match self.event.frame_fs {
            0 => NS * 1000 * FX,
            fs => i128::from(self.event.device_rate) * 1000 * i128::from(fs) * 1000,
        };
        let samples = whole as i128 * unit / rate + ((delta - whole) * unit as f64 / rate as f64) as i128;
        Some(host * FX + samples + i128::from(self.event.compensation) * unit / rate)
    }

    /// The session position this progression presents at output frame `frame` (fractional; a
    /// frame before the anchor gives the anchor's position).
    pub(super) fn position_at_frame(&self, frame: u64) -> f64 {
        let frames = frame.saturating_sub(self.event.output_frame) as f64;
        self.origin() + frames * self.rate_milli() as f64 / (f64::from(self.event.device_rate) * 1000.0)
    }
}

/// Model ticks per MIDI clock (24 per quarter).
pub(super) const CLOCK_TICKS: i64 = TICKS_PER_QUARTER / 24;
/// Fixed-point units per nanosecond of the idle grid's exact instants.
pub(super) const FX: i128 = 1_000_000_000;
