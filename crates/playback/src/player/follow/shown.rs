//! The shown tempo (clock follow slice 1; the maintainer at the rig, 2026-12-16: "BPM is always
//! adjusting REAL fast - should probably be some smoothing on it"): what the tempo field, EXT's
//! Tempo row and `midi.sync`'s `clock.bpm` show while following. Display only: playback keeps the
//! received unit's estimate untouched.
//!
//! The rule: the tempo over the most recent one second of received Clocks (the least-squares
//! slope of arrival stamp against the Clock's ordinal, which is steadier under arrival jitter than
//! the plain mean interval), refreshed at most four times a second of Clock arrival time. With
//! fewer than [`SHOWN_MIN_INTERVALS`] intervals in the window the unit's estimate is shown. No
//! hysteresis and no rounding: the surfaces print two decimals.
//!
//! Storage is reserved when control makes the follower; a Clock allocates nothing.

/// The Clock arrival time the window covers.
pub const SHOWN_SPAN_NS: u64 = 1_000_000_000;
/// Clock arrival time between two refreshes of the shown value.
pub const SHOWN_REFRESH_NS: u64 = 250_000_000;
/// Intervals the window needs before its own line is shown (30 BPM gives exactly this many).
pub const SHOWN_MIN_INTERVALS: usize = 12;
/// Points the window holds at most (one second at 300 BPM is 120 Clocks).
const POINTS: usize = 256;

#[derive(Clone, Copy, Debug, Default)]
struct Point {
    ordinal: u64,
    stamp: u64,
}

/// The window of the last second's Clocks and the value last shown.
pub(crate) struct ShownTempo {
    points: Box<[Point]>,
    /// Index of the oldest point and the number held.
    start: usize,
    len: usize,
    /// The Clock stamp of the last refresh that showed a value.
    refreshed_at: Option<u64>,
    /// The shown period (nanoseconds per tick).
    shown: Option<f64>,
}

impl Default for ShownTempo {
    fn default() -> Self {
        Self { points: vec![Point::default(); POINTS].into_boxed_slice(), start: 0, len: 0, refreshed_at: None, shown: None }
    }
}

impl ShownTempo {
    fn point(&self, i: usize) -> Point {
        self.points.get((self.start + i) % POINTS).copied().unwrap_or_default()
    }

    /// One received Clock (its sync-lane ordinal and arrival stamp) and the unit's estimate after
    /// it; returns the shown period.
    pub(crate) fn clock(&mut self, ordinal: u64, stamp: u64, estimate: Option<f64>) -> Option<f64> {
        if self.len > 0 && ordinal <= self.point(self.len - 1).ordinal {
            // Not after the newest: a new count; the old window says nothing about it.
            self.len = 0;
        }
        if self.len == POINTS {
            self.start = (self.start + 1) % POINTS;
            self.len -= 1;
        }
        if let Some(slot) = self.points.get_mut((self.start + self.len) % POINTS) {
            *slot = Point { ordinal, stamp };
            self.len += 1;
        }
        while self.len > 1 && stamp.saturating_sub(self.point(0).stamp) > SHOWN_SPAN_NS {
            self.start = (self.start + 1) % POINTS;
            self.len -= 1;
        }
        if self.refreshed_at.is_none_or(|t| stamp.saturating_sub(t) >= SHOWN_REFRESH_NS) {
            let value = if self.len > SHOWN_MIN_INTERVALS { self.line() } else { estimate };
            if value.is_some() {
                self.shown = value;
                self.refreshed_at = Some(stamp);
            }
        }
        self.shown
    }

    /// The least-squares slope of stamp against ordinal over the window (nanoseconds per tick).
    fn line(&self) -> Option<f64> {
        let newest = self.point(self.len.checked_sub(1)?);
        let n = self.len as f64;
        let xy = |i: usize| {
            let p = self.point(i);
            ((p.ordinal as f64) - (newest.ordinal as f64), (p.stamp as f64) - (newest.stamp as f64))
        };
        let (sx, sy) = (0..self.len).map(xy).fold((0.0, 0.0), |(a, b), (x, y)| (a + x, b + y));
        let (mx, my) = (sx / n, sy / n);
        let (sxx, sxy) = (0..self.len).map(xy).fold((0.0, 0.0), |(a, b), (x, y)| (a + (x - mx) * (x - mx), b + (x - mx) * (y - my)));
        let slope = sxy / sxx;
        (sxx > 0.0 && slope.is_finite() && slope > 0.0).then_some(slope)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::player::follow::received::bpm_of_period;

    /// The rig's Digitakt: arrival stamps with a Gaussian error of 0.212 ms (the interval sd the
    /// rig measured, 0.30 ms), from a fixed seed.
    struct Script {
        at: f64,
        seed: u64,
        ordinal: u64,
    }

    impl Script {
        fn new() -> Self {
            Self { at: 5e9, seed: 0x9e37_79b9_7f4a_7c15, ordinal: 0 }
        }

        fn unit(&mut self) -> f64 {
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 7;
            self.seed ^= self.seed << 17;
            ((self.seed >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        }

        fn next(&mut self, bpm: f64) -> (u64, u64) {
            self.at += 60e9 / (24.0 * bpm);
            let (u, v) = (self.unit(), self.unit());
            let gauss = (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos();
            self.ordinal += 1;
            (self.ordinal, (self.at + gauss * 212_000.0).round() as u64)
        }
    }

    /// The unit's estimate as the test stands it in: a deliberately rough per-Clock value, so the
    /// window's own line is what the assertions see.
    fn rough(bpm: f64, ordinal: u64) -> Option<f64> {
        let wobble = if ordinal.is_multiple_of(2) { 1.01 } else { 0.99 };
        Some(60e9 / (24.0 * bpm) * wobble)
    }

    /// Runs `seconds` at `bpm`, returning (stamp, shown BPM) per Clock.
    fn run(shown: &mut ShownTempo, script: &mut Script, bpm: f64, seconds: f64) -> Vec<(u64, f64)> {
        let clocks = (seconds * bpm * 24.0 / 60.0).round() as usize;
        (0..clocks)
            .map(|_| {
                let (ordinal, stamp) = script.next(bpm);
                (stamp, bpm_of_period(shown.clock(ordinal, stamp, rough(bpm, ordinal)).unwrap()))
            })
            .collect()
    }

    /// Steady 133 BPM with the rig's arrival jitter for a minute: the shown value changes at most
    /// four times a second (never twice within 250 ms) and by no more than 0.05 BPM at a time.
    #[test]
    fn a_steady_jittered_133_is_shown_steady_and_refreshed_at_most_four_times_a_second() {
        let (mut shown, mut script) = (ShownTempo::default(), Script::new());
        let reads = run(&mut shown, &mut script, 133.0, 60.0);
        let settled: Vec<(u64, f64)> = reads.into_iter().skip(60).collect();
        let changes: Vec<(u64, f64)> = settled.windows(2).filter(|w| w[1].1 != w[0].1).map(|w| w[1]).collect();
        assert!(changes.len() > 100, "it refreshes: {} changes", changes.len());
        let mut worst_step: f64 = 0.0;
        let mut closest: u64 = u64::MAX;
        for w in changes.windows(2) {
            worst_step = worst_step.max((w[1].1 - w[0].1).abs());
            closest = closest.min(w[1].0 - w[0].0);
        }
        eprintln!("133 BPM: {} refreshes changed the value, closest {closest} ns apart, worst step {worst_step} BPM", changes.len());
        assert!(closest >= SHOWN_REFRESH_NS, "two refreshes {closest} ns apart");
        assert!(worst_step <= 0.05, "the shown value moved {worst_step} BPM between refreshes");
        let worst = settled.iter().map(|(_, b)| (b - 133.0).abs()).fold(0.0, f64::max);
        assert!(worst <= 0.1, "shown within 0.1 BPM of 133: worst {worst}");
    }

    /// A step from 120 to 180: the shown value reads within 0.5 BPM of 180 within 1.5 s of the
    /// first Clock at 180, and stays there.
    #[test]
    fn a_step_from_120_to_180_is_shown_within_a_second_and_a_half() {
        let (mut shown, mut script) = (ShownTempo::default(), Script::new());
        run(&mut shown, &mut script, 120.0, 5.0);
        let after = run(&mut shown, &mut script, 180.0, 5.0);
        let step_at = after[0].0;
        let last_off = after.iter().rev().find(|(_, b)| (b - 180.0).abs() > 0.5).map_or(step_at, |(t, _)| *t);
        let took = last_off.saturating_sub(step_at);
        eprintln!("120 -> 180: within 0.5 BPM of 180 after {took} ns");
        assert!(took <= 1_500_000_000, "within 0.5 BPM of 180 only {took} ns after the step");
    }

    /// 30 BPM (12 Clocks a second: exactly the minimum window) and 300 BPM (120 a second) still
    /// read within 0.5 BPM.
    #[test]
    fn thirty_and_three_hundred_bpm_read_within_half_a_bpm() {
        for bpm in [30.0, 300.0] {
            let (mut shown, mut script) = (ShownTempo::default(), Script::new());
            let reads = run(&mut shown, &mut script, bpm, 20.0);
            let from = reads[0].0 + 1_500_000_000;
            let worst = reads.iter().filter(|(t, _)| *t >= from).map(|(_, b)| (b - bpm).abs()).fold(0.0, f64::max);
            eprintln!("{bpm} BPM: worst {worst} BPM after 1.5 s");
            assert!(worst <= 0.5, "{bpm} BPM shown within 0.5: worst {worst}");
        }
    }

    /// Fewer than twelve intervals in the window: the unit's estimate is shown; none yet: nothing.
    #[test]
    fn a_short_window_shows_the_units_estimate() {
        let mut shown = ShownTempo::default();
        assert_eq!(shown.clock(1, 1_000_000_000, None), None, "no estimate, no window: nothing shown");
        assert_eq!(shown.clock(2, 1_020_000_000, Some(20_000_000.0)), Some(20_000_000.0), "the estimate");
        assert_eq!(shown.clock(3, 1_040_000_000, Some(21_000_000.0)), Some(20_000_000.0), "not refreshed within 250 ms");
    }
}
