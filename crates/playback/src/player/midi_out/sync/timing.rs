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
pub(super) const MIN_LEAD_NS: i64 = 5_000_000;
const NS: i128 = 1_000_000_000;

/// The sixteenth (from bar 1) the session position `position` is exactly at under `map`, if any:
/// the rule [`Progression::aligned`] applies to a record's position.
pub(super) fn aligned_sixteenth(map: &TempoMap, rate: SampleRate, position: Samples) -> Option<i64> {
    let sample = |n: i64| map.tick_to_samples(n.saturating_mul(SIXTEENTH), rate);
    let ticks = map.samples_to_ticks_f(position, rate);
    let n = first_not_before((ticks / SIXTEENTH as f64).floor() as i64, |n| sample(n) < position);
    (sample(n) == position).then_some(n)
}

/// A record's position, fractional part included.
pub(super) fn position_f(event: &AppliedEvent) -> f64 {
    let p = event.position;
    p.sample as f64 + if p.denominator == 0 { 0.0 } else { p.fraction as f64 / p.denominator as f64 }
}

/// One record's progression, under the tempo map of its plan.
pub(super) struct Progression<'a> {
    event: &'a AppliedEvent,
    map: &'a TempoMap,
    rate: SampleRate,
    /// The port's output delay, nanoseconds (sanitized by the caller).
    delay_ns: i64,
    /// The clock crossings' shift ([`Shift`]): none but for a run continued across a tempo edit.
    shift: Shift,
}

/// How a run continued across a tempo edit numbers its clock crossings (the next-tick rule, ADR 0043
/// section 5): crossing `k` is model tick `40 k + ticks` of the map, `samples` session samples later,
/// chosen so the next crossing keeps its session position (and so its deadline) and the new tempo
/// applies from it. Zero for every other progression.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Shift {
    pub(super) ticks: i64,
    pub(super) samples: f64,
}

impl Shift {
    /// The shift that puts crossing `k` of `map` at the session position `s` at session rate
    /// `rate`: whole model ticks to the nearest, and the remainder (less than a tick) in samples;
    /// none when `map`'s own crossing `k` is already there (within a millionth of a sample).
    pub(super) fn keeping(map: &TempoMap, rate: SampleRate, k: i64, s: f64) -> Self {
        let tick = k.saturating_mul(CLOCK_TICKS);
        let ticks = (map.samples_to_ticks_f(s.round() as Samples, rate).round() as i64).saturating_sub(tick);
        let samples = s - map.tick_to_samples_f(tick.saturating_add(ticks), rate);
        if ticks == 0 && samples.abs() < 1e-6 || !samples.is_finite() { Self::default() } else { Self { ticks, samples } }
    }
}

/// `n / d` rounded up, for any sign of `n` (`d` positive).
fn div_ceil(n: i128, d: i128) -> i128 {
    n.div_euclid(d) + i128::from(n.rem_euclid(d) != 0)
}

impl<'a> Progression<'a> {
    /// `None` when the record's rates cannot describe a progression.
    pub(super) fn new(event: &'a AppliedEvent, map: &'a TempoMap, delay_ns: i64) -> Option<Self> {
        let rate = SampleRate::new(event.sample_rate).ok()?;
        (event.device_rate > 0 && event.speed > 0).then_some(Self { event, map, rate, delay_ns, shift: Shift::default() })
    }

    /// The same progression with its clock crossings shifted by `shift`.
    pub(super) fn shifted(self, shift: Shift) -> Self {
        Self { shift, ..self }
    }

    /// The session rate.
    pub(super) fn rate(&self) -> SampleRate {
        self.rate
    }

    /// The anchor's position, fractional part included.
    pub(super) fn origin(&self) -> f64 {
        position_f(self.event)
    }

    /// The sample of sixteenth `n`.
    pub(super) fn sample(&self, n: i64) -> Samples {
        self.map.tick_to_samples(n.saturating_mul(SIXTEENTH), self.rate)
    }

    /// The first sixteenth whose sample is at or after `p`.
    pub(super) fn first_at_or_after(&self, p: f64) -> i64 {
        let ticks = self.map.samples_to_ticks_f(p.floor() as Samples, self.rate);
        first_not_before((ticks / SIXTEENTH as f64).floor() as i64, |n| (self.sample(n) as f64) < p)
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

    /// The host time of `frames` output frames after the anchor's (before it when negative), in
    /// nanoseconds, rounded up: through the fitted device clock map's time per frame when the record
    /// carries it (ADR 0043 section 1), otherwise at the nominal device rate.
    fn frames_ns(&self, frames: i128) -> i128 {
        match self.event.frame_fs {
            0 => div_ceil(frames * NS, i128::from(self.event.device_rate)),
            fs => div_ceil(frames * i128::from(fs), 1_000_000),
        }
    }

    /// The host time presenting output frame `frame` through this record's presentation mapping (a
    /// frame before the anchor's included), or `None` without one.
    pub(super) fn presented_at(&self, frame: u64) -> Option<u64> {
        let host = i128::from(self.event.host_ns?);
        let presented = host + self.frames_ns(i128::from(frame) - i128::from(self.event.output_frame));
        u64::try_from(presented).ok()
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

    /// One MIDI clock period at clock crossing `k`'s tempo, in nanoseconds, unrounded.
    pub(super) fn period_at_crossing(&self, k: i64) -> f64 {
        self.period_at_tick(self.crossing_tick(k))
    }

    /// The preparation lead before clock crossing `k`.
    pub(super) fn lead_at_crossing(&self, k: i64) -> i64 {
        self.lead_at_tick(self.crossing_tick(k))
    }

    /// The model tick of clock crossing `k` (shifted).
    fn crossing_tick(&self, k: i64) -> i64 {
        k.saturating_mul(CLOCK_TICKS).saturating_add(self.shift.ticks)
    }

    /// The session position (fractional) of MIDI clock crossing `k`: quarter `k / 24`, model tick
    /// `40 k` from bar 1, through the record's tempo map, unrounded (ADR 0043 section 5); shifted for
    /// a run continued across a tempo edit ([`Shift`]).
    pub(super) fn crossing(&self, k: i64) -> f64 {
        self.map.tick_to_samples_f(self.crossing_tick(k), self.rate) + self.shift.samples
    }

    /// The session position (fractional) of the first beat of `bar` (1-based; bars before 1 extend
    /// the first meter backwards) under the record's tempo map and meter.
    pub(super) fn bar_position(&self, bar: i64) -> f64 {
        self.map.tick_to_samples_f(self.map.bar_start_tick(bar), self.rate)
    }

    /// The first bar whose line is on or after the session position `p` ([`on_or_after`]: a line
    /// within half a sample before `p` is on it), in the session's meter, bars before 1 included.
    /// `None` when it lies more than [`BAR_SEARCH`] bars past the bar holding `p` (only a position
    /// near the limits of the arithmetic, where the bar number or its position saturates).
    pub(super) fn first_bar_on_or_after(&self, p: f64) -> Option<i64> {
        let tick = self.map.samples_to_ticks_f(p.floor() as Samples, self.rate).floor() as i64;
        self.first_bar_from(self.map.bar_beat_at_tick(tick).bar, p)
    }

    /// The first bar from `bar` on whose line is on or after `p`, looking through at most
    /// [`BAR_SEARCH`] bars after `bar` (`bar` itself and the next 64).
    pub(super) fn first_bar_from(&self, bar: i64, p: f64) -> Option<i64> {
        (0..=BAR_SEARCH as i64).map(|j| bar.saturating_add(j)).find(|&b| on_or_after(self.bar_position(b), p))
    }

    /// The first clock crossing on or after the session position `p` ([`on_or_after`]).
    pub(super) fn first_crossing_on_or_after(&self, p: f64) -> i64 {
        self.first_crossing_at_or_after(p - HALF_SAMPLE)
    }

    /// The first clock crossing at or after the session position `p`.
    pub(super) fn first_crossing_at_or_after(&self, p: f64) -> i64 {
        let ticks = self.map.samples_to_ticks_f((p - self.shift.samples).floor() as Samples, self.rate) - self.shift.ticks as f64;
        first_not_before((ticks / CLOCK_TICKS as f64).floor() as i64, |k| self.crossing(k) < p)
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
    /// session position `s` (negative before the anchor: a running span times the crossings of its
    /// progression before its own position too): the one rounding of [`Self::deadline_f`].
    fn frames_to(&self, s: f64) -> i128 {
        let frames = (s - self.origin()) * f64::from(self.event.device_rate) * 1000.0 / self.rate_milli() as f64;
        if frames.is_finite() {
            let whole = frames.round();
            (if (frames - whole).abs() < 1e-6 { whole } else { frames.ceil() }) as i128
        } else {
            0
        }
    }

    /// The device frame presenting the fractional session position `s` (rounded up, as
    /// [`Self::deadline_f`] rounds it).
    pub(super) fn frame_f(&self, s: f64) -> u64 {
        u64::try_from(i128::from(self.event.output_frame) + self.frames_to(s)).unwrap_or(0)
    }

    /// The exact (unrounded) compensated presentation instant of the fractional session position
    /// `s`, without the output delay, in units of [`FX`] per nanosecond: the shared idle grid's
    /// origin at a running-to-idle handoff (ADR 0043 section 5).
    pub(super) fn instant_fx(&self, s: f64) -> Option<i128> {
        let host = i128::from(self.event.host_ns?);
        let delta = s - self.origin();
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
        let samples = (whole as i128 * unit).div_euclid(rate) + ((delta - whole) * unit as f64 / rate as f64) as i128;
        Some(host * FX + samples + i128::from(self.event.compensation) * unit / rate)
    }

    /// The session position this progression presents at output frame `frame` (fractional; before
    /// the anchor's position for a frame before the anchor's).
    pub(super) fn position_at_frame(&self, frame: u64) -> f64 {
        self.position_at_frame_f(frame as f64)
    }

    /// [`Self::position_at_frame`] at a fractional output frame.
    pub(super) fn position_at_frame_f(&self, frame: f64) -> f64 {
        let frames = frame - self.event.output_frame as f64;
        self.origin() + frames * self.rate_milli() as f64 / (f64::from(self.event.device_rate) * 1000.0)
    }

    /// The exact (fractional, unrounded) output frame presenting session position `s`: the inverse of
    /// [`Self::position_at_frame_f`].
    pub(super) fn frame_exact(&self, s: f64) -> f64 {
        self.event.output_frame as f64 + (s - self.origin()) * f64::from(self.event.device_rate) * 1000.0 / self.rate_milli() as f64
    }
}

/// How far a bar line or clock crossing may lie before a session position and still be on it:
/// half a sample. Positions transit produces (a cycle's ends, a ruler click, a record's position) are
/// whole samples, rounded to the nearest; bar lines and crossings are exact fractional positions
/// (at 130 BPM and 48 kHz bar 3's line is 177 230.77 and a cycle snapped to it starts at 177 231).
/// Judged at sample resolution, as the sixteenth path judges its rounded samples, a bar-snapped
/// cycle starts on its bar line and holds exactly its own clocks per lap (review r1 of modes
/// installment M1, B1).
pub(super) const HALF_SAMPLE: f64 = 0.5;

/// The most bars a bar-line search looks through: past the first bar at or after a position, and
/// for one whose lead fits.
pub(super) const BAR_SEARCH: usize = 64;

/// Whether the exact position `s` (a bar line or clock crossing) is on or after the session position
/// `p`: at most half a sample before `p` counts as on it ([`HALF_SAMPLE`]). The same rule decides
/// which side of a cycle's end a crossing falls on: a crossing on the end belongs to the next lap.
pub(super) fn on_or_after(s: f64, p: f64) -> bool {
    s >= p - HALF_SAMPLE
}

/// The most steps a position search corrects its estimate by, each way. The estimate comes from the
/// inverse conversion of the same tempo map, so a search takes one or two steps; the cap only ends a
/// search at the limits of the arithmetic (where the conversions lose whole samples or saturate).
pub(super) const SEARCH_STEPS: u32 = 64;

/// The first index from the estimate `n` whose position is not before the searched one (`before`
/// says it is), the positions increasing with the index: stepped up while `n`'s is before, then down
/// while `n - 1`'s is not. Each way takes at most [`SEARCH_STEPS`] steps; at the cap the index
/// reached is the result.
pub(super) fn first_not_before(mut n: i64, before: impl Fn(i64) -> bool) -> i64 {
    for _ in 0..SEARCH_STEPS {
        if !before(n) {
            break;
        }
        n = n.saturating_add(1);
    }
    for _ in 0..SEARCH_STEPS {
        if n == i64::MIN || before(n - 1) {
            break;
        }
        n -= 1;
    }
    n
}

/// Model ticks per MIDI clock (24 per quarter).
pub(super) const CLOCK_TICKS: i64 = TICKS_PER_QUARTER / 24;
/// Fixed-point units per nanosecond of the idle grid's exact instants.
pub(super) const FX: i128 = 1_000_000_000;
