//! The tempo estimator of ADR 0043 amendment 2026-12-10 (2), item 2: a robust fit of the arrival
//! stamps against the count, with its ordered restart rules (item 2.4), count uncertainty (item
//! 2.5), consistent beats and lock (item 2.6, without 3b's phase condition), the displayed tempo
//! (item 2.7), the counting runs and their epochs and revisions (item 1.6), the cold-start
//! provisional timeline and the re-anchor of a clock resumed after a source Stop (item 1.4).
//!
//! It runs on the MIDI ingress worker, never on the audio callback. Time comes only from the stamps
//! it is given; it never reads a clock. Its storage is reserved when it is made (when the port
//! attaches): pushing a stamp allocates nothing, takes no lock and does a bounded amount of work.

use super::display::{Display, DisplayState};
use super::fit::{Fit, MAX_BPM, MIN_BPM, MS, bpm_of, line, median, quadratic_curvature};

/// Points in the control window (item 2.1).
pub const WINDOW: usize = 25;
/// The length at which an unclassified run of rejected points always meets rule 2 or 3.
const RUN_MAX: usize = 8;
/// Points per beat at 24 ticks a quarter.
const BEAT: u64 = 24;
/// Consecutive consistent beats that lock (section 3).
const LOCK_BEATS: u32 = 4;
/// The period of the slowest valid tempo, used for the expiry before any fit exists.
const SLOWEST_PERIOD: f64 = 60e9 / (24.0 * MIN_BPM);

/// Whose clock this is, which decides what count uncertainty does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Policy {
    /// A port read only for the MIDI Monitor (every attached port in installment 3a): a sync-lane
    /// loss or a decreasing stamp restarts the port's readout as a new counting run (item 1.2: "on
    /// any other port only that port's readout restarts").
    #[default]
    Readout,
    /// The effective sync source (installment 3b): a sync-lane loss or a decreasing stamp sets count
    /// uncertainty (item 2.5), which only [`Estimator::clear_uncertainty`] clears.
    Source,
}

/// The lock states the estimator decides (item 3.1). Freewheel is the audio callback's (3b).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lock {
    /// No valid estimate in the current counting run.
    #[default]
    Waiting,
    /// A valid estimate, not Locked.
    Acquiring,
    /// Four consecutive consistent beats (section 3, item 2.6).
    Locked,
}

/// Counts of what item 2.4's rules did, since the port opened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Restarts {
    /// Fast or slow step restarts (rule 1).
    pub step: u32,
    /// Latency-shift restarts (rule 2, not a whole number of periods).
    pub latency: u32,
    /// Drift restarts (rule 3).
    pub drift: u32,
    /// Count corrections (rule 2, a whole number of periods).
    pub corrections: u32,
}

impl Restarts {
    /// Window restarts of any rule (count corrections are not restarts).
    #[must_use]
    pub fn total(&self) -> u32 {
        self.step + self.latency + self.drift
    }
}

/// What item 2.4 decided for the newest point, for diagnostics and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rule {
    /// The point was accepted, or a run is still open.
    #[default]
    None,
    /// Rule 1: the window restarted at the first of the newest three (fast) or five (slow) points.
    Step(u8),
    /// Rule 2: the run renumbered by this many ticks.
    Correction(i64),
    /// Rule 2: the window restarted at the run's first point.
    LatencyShift,
    /// Rule 3: the window restarted at the run's first point.
    Drift,
}

/// The Copy record the worker publishes after every F8 (item 1.5), without the 3b fields (the
/// running anchor) that need the source port's transport lane.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// The port opening generation (the ingress input id).
    pub opening: u64,
    /// Increments at each new counting run, and only there (item 1.6).
    pub epoch: u64,
    /// Increases with every snapshot computed; never repeats while the port stays open (item 1.6).
    pub revision: u64,
    /// The last valid fit of the current counting run; `None` before one exists (Waiting).
    pub fit: Option<Fit>,
    /// The period of the provisional rate (item 1.4): the last valid fit's period on this port in
    /// this session, or the old fit's at a re-anchor. 3b may replace it with the saved tempo map's.
    pub provisional_b: Option<f64>,
    /// The counting run's first point (its count and stamp): the provisional timeline's anchor.
    pub first_count: i64,
    pub first_stamp: u64,
    /// The newest point's count (estimator bookkeeping and diagnostics: no position uses it).
    pub count: i64,
    /// F8 received since the port opened.
    pub received: u64,
    /// The newest F8's stamp.
    pub last_stamp: u64,
    /// Points the latest seed accepted, and the RMS of their residuals against the latest fit.
    pub accepted: u32,
    pub rms_ns: f64,
    pub lock: Lock,
    /// Count uncertainty (item 2.5).
    pub uncertain: bool,
    pub restarts: Restarts,
    /// The shown tempo (0.1 BPM) and where it came from (item 2.7).
    pub shown: Option<f64>,
    pub display: DisplayState,
}

impl Snapshot {
    /// The timeline at host time `t` (the caller subtracts any input delay first): the fit's while a
    /// valid fit exists, otherwise the provisional timeline through the run's first clock,
    /// `first_count + (t - first_stamp)/T_prov` (item 1.4). `None` with neither.
    #[must_use]
    pub fn phi(&self, t: f64) -> Option<f64> {
        if let Some(fit) = self.fit {
            return Some(fit.phi(t));
        }
        let period = self.provisional_b.filter(|b| *b > 0.0)?;
        (self.received > 0).then(|| self.first_count as f64 + (t - self.first_stamp as f64) / period)
    }

    /// The host time after which the clock counts as lost (item 1.8): the newest stamp plus one
    /// beat of the period in force. `None` before any F8.
    #[must_use]
    pub fn expires_at(&self) -> Option<u64> {
        if self.received == 0 {
            return None;
        }
        let period = self.fit.map(|f| f.b).or(self.provisional_b).unwrap_or(SLOWEST_PERIOD);
        Some(self.last_stamp.saturating_add((24.0 * period).round() as u64))
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Point {
    c: i64,
    h: u64,
    /// The point's index in the counting run, from 1.
    arrival: u64,
}

pub struct Estimator {
    policy: Policy,
    epoch: u64,
    revision: u64,
    running: bool,
    restart_pending: bool,
    count: i64,
    received: u64,
    run_points: u64,
    last_stamp: Option<u64>,
    first_count: i64,
    first_stamp: u64,
    provisional_b: Option<f64>,
    /// The control window, oldest first.
    window: [Point; WINDOW],
    len: usize,
    /// Whether each window point was accepted by the latest seed.
    accepted: [bool; WINDOW],
    n_accepted: usize,
    rms: f64,
    /// The open run of rejected points (the newest `run_len` window points), its sign and residuals.
    run_len: usize,
    run_positive: bool,
    run_residuals: [f64; RUN_MAX],
    fit: Option<Fit>,
    /// The acceptance band `R` of the seed that produced the fit in force.
    fit_band: f64,
    /// The latest seed's slope `s0`.
    seed_slope: Option<f64>,
    /// Whether the latest refit produced a valid estimate.
    estimate_valid: bool,
    /// The slope-trend history: `(count, b_line)` of the last seven refits.
    trend: [(i64, f64); 7],
    trend_len: usize,
    trend_carry: f64,
    beats_ok: u32,
    locked: bool,
    restarted_in_beat: bool,
    uncertain: bool,
    restarts: Restarts,
    last_valid_b: Option<f64>,
    /// Item 1.4: a source Stop was seen, and since it a source Start or Continue.
    stop_seen: bool,
    start_after_stop: bool,
    last_rule: Rule,
    display: Display,
    /// Beats that failed after lock in this port's life (diagnostics and tests).
    beats_failed_after_lock: u32,
    locked_once: bool,
}

impl Default for Estimator {
    fn default() -> Self {
        Self::new(Policy::Readout)
    }
}

impl Estimator {
    /// A port's estimator; all its storage is reserved here.
    #[must_use]
    pub fn new(policy: Policy) -> Self {
        Self {
            policy,
            epoch: 0,
            revision: 0,
            running: false,
            restart_pending: false,
            count: 0,
            received: 0,
            run_points: 0,
            last_stamp: None,
            first_count: 0,
            first_stamp: 0,
            provisional_b: None,
            window: [Point::default(); WINDOW],
            len: 0,
            accepted: [false; WINDOW],
            n_accepted: 0,
            rms: 0.0,
            run_len: 0,
            run_positive: false,
            run_residuals: [0.0; RUN_MAX],
            fit: None,
            fit_band: 0.0,
            seed_slope: None,
            estimate_valid: false,
            trend: [(0, 0.0); 7],
            trend_len: 0,
            trend_carry: 0.0,
            beats_ok: 0,
            locked: false,
            restarted_in_beat: false,
            uncertain: false,
            restarts: Restarts::default(),
            last_valid_b: None,
            stop_seen: false,
            start_after_stop: false,
            last_rule: Rule::None,
            display: Display::default(),
            beats_failed_after_lock: 0,
            locked_once: false,
        }
    }

    /// What item 2.4 decided for the newest point.
    #[must_use]
    pub fn last_rule(&self) -> Rule {
        self.last_rule
    }

    /// Beats that failed after the first lock (diagnostics and tests).
    #[must_use]
    pub fn beats_failed_after_lock(&self) -> u32 {
        self.beats_failed_after_lock
    }

    /// Points in the control window.
    #[must_use]
    pub fn window_len(&self) -> usize {
        self.len
    }

    /// Whether the newest point was accepted by the latest seed.
    #[must_use]
    pub fn newest_accepted(&self) -> bool {
        self.len > 0 && self.accepted.get(self.len - 1).copied().unwrap_or(false)
    }

    /// The sync lane lost F8 (a gap in the clock ordinals or the lane's sticky flag, item 1.2).
    pub fn lane_loss(&mut self) {
        match self.policy {
            Policy::Readout => self.restart_pending = true,
            Policy::Source => self.uncertain = true,
        }
    }

    /// Sets count uncertainty from outside: 3b's return of clock after Freewheel (item 3.3).
    pub fn mark_uncertain(&mut self) {
        self.uncertain = true;
    }

    /// An admitted source Start, Continue or Song Position clears count uncertainty (item 2.5); so
    /// does Clock only's re-anchoring (item 5A.4). Called by 3b.
    pub fn clear_uncertainty(&mut self) {
        self.uncertain = false;
    }

    /// A source Stop, in `seq` order with the F8 (item 1.4). Called by 3b's worker.
    pub fn note_source_stop(&mut self) {
        self.stop_seen = true;
        self.start_after_stop = false;
    }

    /// A source Start or Continue, in `seq` order with the F8 (item 1.4). Called by 3b's worker.
    pub fn note_source_start(&mut self) {
        if self.stop_seen {
            self.start_after_stop = true;
        }
    }

    /// The period the expiry and the re-anchor test measure with: the fit in force, else the
    /// provisional rate.
    fn period(&self) -> Option<f64> {
        self.fit.map(|f| f.b).or(self.provisional_b)
    }

    /// A new counting run (item 1.6: a cold start, a clock lost and returned, a re-anchor after a
    /// source Stop, a readout restart), beginning at the next point.
    fn begin_run(&mut self, provisional_b: Option<f64>) {
        self.epoch += 1;
        self.running = true;
        self.restart_pending = false;
        self.count = 0;
        self.run_points = 0;
        self.len = 0;
        self.accepted = [false; WINDOW];
        self.n_accepted = 0;
        self.rms = 0.0;
        self.run_len = 0;
        self.fit = None;
        self.fit_band = 0.0;
        self.seed_slope = None;
        self.estimate_valid = false;
        self.trend_len = 0;
        self.trend_carry = 0.0;
        self.beats_ok = 0;
        self.locked = false;
        self.restarted_in_beat = false;
        self.provisional_b = provisional_b;
        self.stop_seen = false;
        self.start_after_stop = false;
        if self.policy == Policy::Readout {
            self.uncertain = false;
        }
        self.display.reset_run();
    }

    /// One F8 with its host arrival stamp. Returns the snapshot computed for it.
    pub fn push(&mut self, h: u64, opening: u64) -> Snapshot {
        self.received += 1;
        self.last_rule = Rule::None;
        let mut fresh: Option<Option<f64>> = None;
        if let Some(last) = self.last_stamp.filter(|_| self.running) {
            if h < last {
                // Item 2.5: a decreasing stamp.
                match self.policy {
                    Policy::Readout => fresh = Some(self.last_valid_b),
                    Policy::Source => self.uncertain = true,
                }
            } else {
                let gap = (h - last) as f64;
                let period = self.period().unwrap_or(SLOWEST_PERIOD);
                if gap > 24.0 * period {
                    // Item 1.8: strictly more than one beat without an F8 is clock loss; the clock
                    // that returns starts a fresh counting run (item 3.3).
                    fresh = Some(self.last_valid_b);
                } else if self.stop_seen && self.start_after_stop {
                    // Item 1.4: the first F8 after a source Start or Continue that follows a source
                    // Stop re-anchors when it arrives more than 1.5 periods after the previous F8;
                    // the old fit's rate is the provisional rate of the new run.
                    if self.period().is_some_and(|period| gap > 1.5 * period) {
                        fresh = Some(self.fit.map(|f| f.b).or(self.provisional_b));
                    }
                    self.stop_seen = false;
                    self.start_after_stop = false;
                }
            }
        }
        if self.restart_pending {
            fresh = Some(fresh.unwrap_or(self.last_valid_b));
        }
        if !self.running {
            fresh = Some(self.last_valid_b);
        }
        if let Some(provisional) = fresh {
            self.begin_run(provisional);
        }
        self.add_point(h);
        self.last_stamp = Some(h);
        self.revision += 1;
        self.snapshot(opening)
    }

    fn add_point(&mut self, h: u64) {
        self.count += 1;
        self.run_points += 1;
        if self.run_points == 1 {
            self.first_count = self.count;
            self.first_stamp = h;
        }
        let point = Point { c: self.count, h, arrival: self.run_points };
        // Item 2.4: the residual against the previous fit's prediction.
        if let Some(fit) = self.fit {
            let r = h as f64 - fit.predict(self.count as f64);
            if r.abs() > self.fit_band {
                if self.run_len > 0 && self.run_positive != (r > 0.0) {
                    self.run_len = 0;
                }
                self.run_positive = r > 0.0;
                if let Some(slot) = self.run_residuals.get_mut(self.run_len) {
                    *slot = r;
                }
                self.run_len = (self.run_len + 1).min(RUN_MAX);
            } else {
                self.run_len = 0;
            }
        }
        if self.len == WINDOW {
            self.window.copy_within(1.., 0);
            self.accepted.copy_within(1.., 0);
            self.len -= 1;
        }
        if let Some(slot) = self.window.get_mut(self.len) {
            *slot = point;
        }
        if let Some(slot) = self.accepted.get_mut(self.len) {
            *slot = false;
        }
        self.len += 1;
        if self.run_len > 0
            && let Some(fit) = self.fit
        {
            let rule = self.classify(fit);
            self.apply(rule);
        }
        self.refit();
        self.beat();
        let line_bpm = self.fit.map(|fit| self.line_bpm().unwrap_or_else(|| fit.bpm()));
        for i in 0..self.len {
            if self.accepted.get(i).copied().unwrap_or(false)
                && let Some(p) = self.window.get(i)
            {
                self.display.add(p.arrival, p.c, p.h);
            }
        }
        self.display.update(h, line_bpm);
    }

    /// The run's points: the newest `run_len` window points.
    fn run_slice(&self) -> &[Point] {
        self.window.get(self.len - self.run_len..self.len).unwrap_or(&[])
    }

    /// Item 2.4's rules for the open run, in their order; the first that matches acts.
    fn classify(&self, fit: Fit) -> Rule {
        let n = self.run_len;
        let points = self.run_slice();
        let residuals = self.run_residuals.get(..n).unwrap_or(&[]);
        let s0 = self.seed_slope.unwrap_or(fit.b);
        let slope_of = |pts: &[Point]| {
            let newest = pts.last().copied().unwrap_or_default();
            line(pts.iter().map(|p| ((p.c - newest.c) as f64, p.h as f64 - newest.h as f64))).map(|(slope, _)| slope)
        };
        // Rule 1, fast: three rejected points whose magnitudes grow by at least 1.5 ms each, the
        // second growth within half of the first, the newest above 5.5 ms, at a rate at least 1.2 ms
        // a tick from the seed's.
        if n >= 3 {
            let m: [f64; 3] = std::array::from_fn(|i| residuals.get(n - 3 + i).map_or(0.0, |r| r.abs()));
            let (g1, g2) = (m[1] - m[0], m[2] - m[1]);
            if g1 >= 1.5 * MS
                && g2 >= 1.5 * MS
                && (g2 - g1).abs() <= 0.5 * g1
                && m[2] > 5.5 * MS
                && slope_of(points.get(n - 3..).unwrap_or(&[])).is_some_and(|s| (s - s0).abs() >= 1.2 * MS)
            {
                return Rule::Step(3);
            }
        }
        // Rule 1, slow: five rejected points growing by at least 0.5 ms each, the four growths within
        // 0.5 ms of each other, at a rate at least 0.4 ms a tick from the seed's.
        if n >= 5 {
            let m: [f64; 5] = std::array::from_fn(|i| residuals.get(n - 5 + i).map_or(0.0, |r| r.abs()));
            let g: [f64; 4] = std::array::from_fn(|i| m[i + 1] - m[i]);
            let (lo, hi) = g.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| (lo.min(*x), hi.max(*x)));
            if lo >= 0.5 * MS && hi - lo <= 0.5 * MS && slope_of(points.get(n - 5..).unwrap_or(&[])).is_some_and(|s| (s - s0).abs() >= 0.4 * MS) {
                return Rule::Step(5);
            }
        }
        if n < RUN_MAX {
            return Rule::None;
        }
        // Rule 2: eight on-rate arrivals at one offset.
        let b = fit.b;
        let (lo, hi) = residuals.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), r| (lo.min(*r), hi.max(*r)));
        if slope_of(points).is_some_and(|s| (s - b).abs() <= 0.01 * b) && hi - lo <= 0.25 * b {
            let mean = residuals.iter().sum::<f64>() / n as f64;
            let k = (mean / b).round();
            if k != 0.0 && (mean - k * b).abs() <= 0.25 * b {
                return Rule::Correction(k as i64);
            }
            return Rule::LatencyShift;
        }
        // Rule 3.
        Rule::Drift
    }

    fn apply(&mut self, rule: Rule) {
        self.last_rule = rule;
        let keep = match rule {
            Rule::None => return,
            Rule::Correction(k) => {
                let from = self.len - self.run_len;
                for p in self.window.get_mut(from..self.len).unwrap_or(&mut []) {
                    p.c += k;
                }
                self.count += k;
                self.run_len = 0;
                self.restarts.corrections += 1;
                return;
            }
            Rule::Step(n) => {
                self.restarts.step += 1;
                self.trend_len = 0;
                usize::from(n)
            }
            Rule::LatencyShift => {
                self.restarts.latency += 1;
                self.run_len
            }
            Rule::Drift => {
                self.restarts.drift += 1;
                self.run_len
            }
        };
        // The window restarts at the first of the kept points.
        let from = self.len - keep.min(self.len);
        self.window.copy_within(from..self.len, 0);
        self.len -= from;
        self.accepted = [false; WINDOW];
        self.run_len = 0;
        self.restarted_in_beat = true;
        self.display.clear_window();
    }

    /// The carried slope trend `k0` (item 2.2): from the refits six consecutive counts apart, before
    /// this refit's line is added.
    fn slope_trend(&mut self) -> f64 {
        if self.trend_len == 7
            && let (Some(old), Some(new)) = (self.trend.first(), self.trend.last())
            && new.0 - old.0 == 6
        {
            self.trend_carry = (new.1 - old.1) / 12.0;
        }
        self.trend_carry
    }

    fn push_trend(&mut self, c: i64, b_line: f64) {
        if self.trend_len == 7 {
            self.trend.copy_within(1.., 0);
            self.trend_len = 6;
        }
        if let Some(slot) = self.trend.get_mut(self.trend_len) {
            *slot = (c, b_line);
        }
        self.trend_len += 1;
    }

    /// Items 2.2 and 2.3 on the window, the open run held out.
    fn refit(&mut self) {
        let seeded = self.len - self.run_len;
        for slot in self.accepted.iter_mut().skip(seeded) {
            *slot = false;
        }
        if seeded < 3 {
            return;
        }
        let newest = self.window.get(seeded - 1).copied().unwrap_or_default();
        let mut x = [0.0f64; WINDOW];
        let mut y = [0.0f64; WINDOW];
        for (i, p) in self.window.iter().take(seeded).enumerate() {
            if let (Some(xi), Some(yi)) = (x.get_mut(i), y.get_mut(i)) {
                *xi = (p.c - newest.c) as f64;
                *yi = p.h as f64 - newest.h as f64;
            }
        }
        let (x, y) = (x.get(..seeded).unwrap_or(&[]), y.get(..seeded).unwrap_or(&[]));
        let k0 = self.slope_trend();
        let mut hd = [0.0f64; WINDOW];
        for (i, slot) in hd.iter_mut().take(seeded).enumerate() {
            let (xi, yi) = (x.get(i).copied().unwrap_or(0.0), y.get(i).copied().unwrap_or(0.0));
            *slot = yi - k0 * xi * xi;
        }
        let hd = hd.get(..seeded).unwrap_or(&[]);
        // The seed slope: the median of the slopes `m = floor(n/2)` points apart.
        let gap = (seeded / 2).max(1);
        let mut slopes = [0.0f64; WINDOW];
        let mut n_slopes = 0;
        for j in gap..seeded {
            let (Some(xj), Some(xi), Some(hj), Some(hi)) = (x.get(j), x.get(j - gap), hd.get(j), hd.get(j - gap)) else { continue };
            if xj != xi
                && let Some(slot) = slopes.get_mut(n_slopes)
            {
                *slot = (hj - hi) / (xj - xi);
                n_slopes += 1;
            }
        }
        let Some(s0) = median(slopes.get_mut(..n_slopes).unwrap_or(&mut [])) else { return };
        let mut intercepts = [0.0f64; WINDOW];
        for (i, slot) in intercepts.iter_mut().take(seeded).enumerate() {
            *slot = hd.get(i).copied().unwrap_or(0.0) - s0 * x.get(i).copied().unwrap_or(0.0);
        }
        let Some(a0) = median(intercepts.get_mut(..seeded).unwrap_or(&mut [])) else { return };
        self.seed_slope = Some(s0);
        let band = (1.5 * MS).max(0.08 * s0);
        let mut n_accepted = 0;
        for i in 0..seeded {
            let residual = hd.get(i).copied().unwrap_or(0.0) - a0 - s0 * x.get(i).copied().unwrap_or(0.0);
            let ok = residual.abs() <= band;
            if let Some(slot) = self.accepted.get_mut(i) {
                *slot = ok;
            }
            n_accepted += usize::from(ok);
        }
        self.n_accepted = n_accepted;
        if n_accepted < 3 {
            // Item 2.3: the previous fit is kept and extrapolated.
            return;
        }
        let accepted = self.accepted;
        let points = (0..seeded)
            .filter(move |i| accepted.get(*i).copied().unwrap_or(false))
            .map(|i| (x.get(i).copied().unwrap_or(0.0), y.get(i).copied().unwrap_or(0.0)));
        let Some((b_line, _)) = line(points.clone()) else { return };
        self.push_trend(self.count, b_line);
        let mut k = k0;
        if n_accepted >= 12
            && let Some(kf) = quadratic_curvature(points.clone())
            && kf * k0 > 0.0
            && k0.abs() >= 0.25 * kf.abs()
            && k0.abs() * 144.0 >= MS
        {
            k = kf;
        }
        let Some((b, a)) = line(points.clone().map(|(xi, yi)| (xi, yi - k * xi * xi))) else { return };
        let (mut sum, mut count) = (0.0, 0.0);
        for (xi, yi) in points {
            let r = yi - (a + b * xi + k * xi * xi);
            sum += r * r;
            count += 1.0;
        }
        self.rms = (sum / count).sqrt();
        let fit = Fit { c_ref: newest.c, a: newest.h as f64 + a, b, k };
        self.estimate_valid = fit.valid();
        if self.estimate_valid {
            self.fit = Some(fit);
            self.fit_band = band;
            self.last_valid_b = Some(b);
        }
    }

    /// Item 2.6 at every 24 points of the counting run (24 new intervals: points 25, 49, ...).
    fn beat(&mut self) {
        if self.run_points <= 1 || !(self.run_points - 1).is_multiple_of(BEAT) {
            return;
        }
        let rms_limit = self.fit.map_or(0.0, |f| (0.6 * MS).max(0.03 * f.b));
        let consistent = self.len == WINDOW
            && self.n_accepted >= 20
            && self.fit.is_some()
            && self.estimate_valid
            && self.rms <= rms_limit
            && !self.restarted_in_beat
            && !self.uncertain;
        self.restarted_in_beat = false;
        if consistent {
            self.beats_ok = self.beats_ok.saturating_add(1);
            if self.beats_ok >= LOCK_BEATS {
                self.locked = true;
                self.locked_once = true;
            }
        } else {
            if self.locked_once {
                self.beats_failed_after_lock += 1;
            }
            self.beats_ok = 0;
            self.locked = false;
        }
    }

    /// `B_line`: a least-squares line over the control window's accepted points.
    fn line_bpm(&self) -> Option<f64> {
        let newest = self.window.get(self.len.checked_sub(1)?).copied()?;
        let points = (0..self.len)
            .filter(|i| self.accepted.get(*i).copied().unwrap_or(false))
            .filter_map(|i| self.window.get(i))
            .map(move |p| ((p.c - newest.c) as f64, p.h as f64 - newest.h as f64));
        let (slope, _) = line(points)?;
        let bpm = bpm_of(slope);
        (slope > 0.0 && (MIN_BPM..=MAX_BPM).contains(&bpm)).then_some(bpm)
    }

    /// The lock state (item 3.1, without Freewheel).
    #[must_use]
    pub fn lock(&self) -> Lock {
        match (self.fit, self.locked) {
            (None, _) => Lock::Waiting,
            (Some(_), true) => Lock::Locked,
            (Some(_), false) => Lock::Acquiring,
        }
    }

    /// The record of the newest point (item 1.5).
    #[must_use]
    pub fn snapshot(&self, opening: u64) -> Snapshot {
        let (shown, display) = self.display.view();
        Snapshot {
            opening,
            epoch: self.epoch,
            revision: self.revision,
            fit: self.fit,
            provisional_b: self.provisional_b,
            first_count: self.first_count,
            first_stamp: self.first_stamp,
            count: self.count,
            received: self.received,
            last_stamp: self.last_stamp.unwrap_or(0),
            accepted: self.n_accepted as u32,
            rms_ns: self.rms,
            lock: self.lock(),
            uncertain: self.uncertain,
            restarts: self.restarts,
            shown,
            display,
        }
    }
}
