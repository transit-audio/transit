//! The receive trace fixtures of ADR 0043 amendment 2026-12-10 (2), item 11, on stamps alone
//! (installment 3a: no audio callback, so no phase columns). They reproduce the record's simulation
//! (`est.py`, `run.py`, `run2.py`, `run3.py`, kept with the coordination note) operation for
//! operation: source times in milliseconds from 1000 ms, the 1 ms grid `floor(t + phase) - phase`,
//! the USB, DIN and adversarial deliveries, and Python's own random generator (MT19937 with
//! Python's seeding, `random`, `randint` and `uniform`) so the adversarial deliveries are the
//! simulation's own.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::estimator::{Estimator, Lock, Policy, Restarts, Rule, Snapshot, WINDOW};

/// The twenty grid phases of item 2's tables, `k/20` ms.
pub fn phases() -> Vec<f64> {
    (0..20).map(|k| f64::from(k) / 20.0).collect()
}

/// `n` ticks at a constant tempo from 1000 ms, in milliseconds (`pulses_const`).
pub fn pulses_const(bpm: f64, n: usize) -> Vec<f64> {
    let period = 60000.0 / (24.0 * bpm);
    (0..n).map(|i| 1000.0 + i as f64 * period).collect()
}

/// Ticks through tempo segments `(quarters, bpm of the segment's own quarter position)`,
/// integrated with eight substeps a tick (`pulses_tempo_fn`).
pub fn pulses_tempo(segments: &[(f64, &dyn Fn(f64) -> f64)]) -> Vec<f64> {
    let mut out = vec![1000.0];
    let mut t = 1000.0;
    for (quarters, bpm) in segments {
        // Python's round() rounds half to even.
        let ticks = (quarters * 24.0).round_ties_even() as usize;
        for j in 0..ticks {
            let dq = 1.0 / 24.0 / 8.0;
            for s in 0..8 {
                let local = (j as f64 + (f64::from(s) + 0.5) / 8.0) / 24.0;
                t += 60000.0 / bpm(local) * dq;
            }
            out.push(t);
        }
    }
    out
}

/// The 1 ms delivery grid at `phase` ms (`grid`).
pub fn grid(source: &[f64], phase: f64) -> Vec<f64> {
    source.iter().map(|t| (t + phase).floor() - phase).collect()
}

/// The USB fixture (`run3.py` steady): the grid, a two-clock burst every 37 ticks (the 37th takes
/// the next tick's stamp), a 3 ms late delivery every 101 ticks, deliveries kept in order.
pub fn usb(source: &[f64], phase: f64) -> Vec<f64> {
    let mut h = grid(source, phase);
    let n = h.len();
    let mut i = 36;
    while i + 1 < n {
        h[i] = h[i + 1];
        i += 37;
    }
    let mut i = 100;
    while i < n {
        h[i] = (source[i] + phase + 3.0).floor() - phase;
        i += 101;
    }
    for i in 1..n {
        h[i] = h[i].max(h[i - 1]);
    }
    h
}

/// The DIN fixture: every stamp off by an alternating 250 us.
pub fn din(source: &[f64]) -> Vec<f64> {
    source.iter().enumerate().map(|(i, t)| t + if i % 2 == 1 { 0.25 } else { -0.25 }).collect()
}

/// Adversarial delivery (`run3.py`): from tick 60, a run of 2 to 4 ticks each delayed by a uniform
/// 0 to 4 ms on the grid, one run every 30 to 60 ticks, deliveries kept in order.
pub fn adversarial(source: &[f64], phase: f64, rng: &mut PyRandom) -> Vec<f64> {
    let mut h = grid(source, phase);
    let mut i = 60;
    while i + 10 < source.len() {
        let length = rng.randint(2, 4) as usize;
        for j in 0..length {
            let d = rng.uniform(0.0, 4.0);
            h[i + j] = (source[i + j] + phase + d).floor() - phase;
        }
        for j in 1..=length {
            h[i + j] = h[i + j].max(h[i + j - 1]);
        }
        i += rng.randint(30, 60) as usize;
    }
    h
}

/// Milliseconds to integer host nanoseconds.
pub fn ns(ms: f64) -> u64 {
    (ms * 1e6).round() as u64
}

/// Python's `random.Random(seed)`: MT19937 seeded by `init_by_array` with the seed's 32-bit words.
pub struct PyRandom {
    mt: [u32; 624],
    index: usize,
}

impl PyRandom {
    pub fn new(seed: u64) -> Self {
        let mut key = Vec::new();
        let mut n = seed;
        while n > 0 {
            key.push(n as u32);
            n >>= 32;
        }
        if key.is_empty() {
            key.push(0);
        }
        let mut mt = [0u32; 624];
        mt[0] = 19_650_218;
        for i in 1..624 {
            mt[i] = 1_812_433_253u32.wrapping_mul(mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_add(i as u32);
        }
        let (mut i, mut j) = (1usize, 0usize);
        for _ in 0..624.max(key.len()) {
            mt[i] = (mt[i] ^ (mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_mul(1_664_525)).wrapping_add(key[j]).wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= 624 {
                mt[0] = mt[623];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
        }
        for _ in 0..623 {
            mt[i] = (mt[i] ^ (mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_mul(1_566_083_941)).wrapping_sub(i as u32);
            i += 1;
            if i >= 624 {
                mt[0] = mt[623];
                i = 1;
            }
        }
        mt[0] = 0x8000_0000;
        Self { mt, index: 624 }
    }

    fn next_u32(&mut self) -> u32 {
        if self.index >= 624 {
            for k in 0..624 {
                let y = (self.mt[k] & 0x8000_0000) | (self.mt[(k + 1) % 624] & 0x7fff_ffff);
                self.mt[k] = self.mt[(k + 397) % 624] ^ (y >> 1) ^ if y & 1 == 1 { 0x9908_b0df } else { 0 };
            }
            self.index = 0;
        }
        let mut y = self.mt[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^ (y >> 18)
    }

    /// `random()`: 53 bits from two words.
    pub fn random(&mut self) -> f64 {
        let a = f64::from(self.next_u32() >> 5);
        let b = f64::from(self.next_u32() >> 6);
        (a * 67_108_864.0 + b) * (1.0 / 9_007_199_254_740_992.0)
    }

    /// `randint(a, b)`: `a + _randbelow(b - a + 1)` by rejection on `getrandbits`.
    pub fn randint(&mut self, a: u32, b: u32) -> u32 {
        let n = b - a + 1;
        let bits = 32 - n.leading_zeros();
        loop {
            let r = self.next_u32() >> (32 - bits);
            if r < n {
                return a + r;
            }
        }
    }

    /// `uniform(a, b)`.
    pub fn uniform(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.random()
    }
}

/// What a fixture did, on stamps alone (the columns of item 2's tables that installment 3a owns).
#[derive(Debug, Default)]
pub struct Trace {
    /// The point (1-based, within the first counting run) at which the state first read Locked.
    pub locked_at: Option<u64>,
    /// Beats that failed after the first lock.
    pub beats_failed_after_lock: u32,
    /// The fewest points accepted by a seed from the 26th point on.
    pub fewest_accepted: Option<u32>,
    pub restarts: Restarts,
    /// Whether count uncertainty was ever set.
    pub uncertain: bool,
    /// Every new counting run after the first.
    pub new_runs: u64,
    /// `(stamp ns, shown value)` of every snapshot with a shown value.
    pub shown: Vec<(u64, f64)>,
    /// `(point index from 0, rule)` of every rule that acted.
    pub rules: Vec<(usize, Rule)>,
    pub last: Snapshot,
}

impl Trace {
    /// The distinct shown values from `from_ns` after the first stamp.
    pub fn shown_after(&self, first_ns: u64, from_ns: u64) -> Vec<f64> {
        let mut values: Vec<f64> = self.shown.iter().filter(|(h, _)| *h >= first_ns + from_ns).map(|(_, v)| *v).collect();
        values.sort_by(f64::total_cmp);
        values.dedup();
        values
    }

    /// Step restarts as the record's tables count them: the simulation counted a drift restart
    /// (rule 3) with the step restarts (rule 1) and the latency shifts apart.
    pub fn step_restarts(&self) -> u32 {
        self.restarts.step + self.restarts.drift
    }
}

/// Feeds stamps (milliseconds) through a readout estimator and records the trace.
pub fn trace(stamps_ms: &[f64]) -> Trace {
    trace_with(&mut Estimator::new(Policy::Readout), stamps_ms.iter().map(|ms| ns(*ms)))
}

pub fn trace_with(estimator: &mut Estimator, stamps: impl Iterator<Item = u64>) -> Trace {
    let mut out = Trace::default();
    let mut epoch = None;
    for (i, h) in stamps.enumerate() {
        let snapshot = estimator.push(h, 1);
        if epoch.is_some_and(|e| e != snapshot.epoch) {
            out.new_runs += 1;
        }
        epoch = Some(snapshot.epoch);
        if out.new_runs == 0 && out.locked_at.is_none() && snapshot.lock == Lock::Locked {
            out.locked_at = Some(i as u64 + 1);
        }
        // As the simulation counted it: from the 26th point, whenever a fit exists.
        if i + 1 > WINDOW && snapshot.fit.is_some() {
            out.fewest_accepted = Some(out.fewest_accepted.map_or(snapshot.accepted, |f| f.min(snapshot.accepted)));
        }
        if estimator.last_rule() != Rule::None {
            out.rules.push((i, estimator.last_rule()));
        }
        out.uncertain |= snapshot.uncertain;
        if let Some(shown) = snapshot.shown {
            out.shown.push((h, shown));
        }
        out.last = snapshot;
    }
    out.restarts = out.last.restarts;
    out.beats_failed_after_lock = estimator.beats_failed_after_lock();
    out
}
