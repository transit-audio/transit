//! Clock follow slice 5, the tempo-step defect (the coordinator's ruling of 2026-12-17: (C) faster
//! step adoption in the received unit plus (A) a bound as a safety; no re-anchor jump), end to end
//! on the slice 1 harness (the ingress worker's follower, the callback's slot, `Audio::fill` block
//! by block) and the three device conditions of `follow_join_tests` (48 kHz/256 map; 44.1 kHz
//! nominal, true 45,115 Hz, 128-frame callbacks, map AND entry). A 120 BPM session with the click
//! on; the master within the maintainer's envelope (30 to 300 BPM, a knob turned by hand).
//!
//! The master's Clocks follow a tempo profile (steps, ramps, steady), each arriving late by the rig's
//! jitter: [`rig_jitter`], from the phase-error spread of rig run 2 (2026-12-16, the Digitakt at
//! 180 BPM: 20 adoptions, sd 0.753 ms, from -0.708 to +2.942 ms, a span of 3.65 ms; its WinMM
//! capture's arrival intervals vary by about 0.7 ms, so the wide tail is the callback side's).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::Presentation;
use super::follow_join_tests::{DEVICES, onsets, run_on};
use super::follow_tests::{BASE, Ev};

type Device = (u32, usize, f64, Presentation);

/// The rig's arrival lateness: 90 percent of Clocks within 0.8 ms, 10 percent from 0.8 to 3.65 ms
/// (sd about 0.68 ms, span 3.65 ms: rig run 2's spread). Deterministic.
pub(super) fn rig_jitter(seed: u64) -> impl FnMut() -> u64 {
    let mut rng = seed | 1;
    move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let u = (rng >> 11) as f64 / (1u64 << 53) as f64;
        let wide = rng.is_multiple_of(10);
        (if wide { 800_000.0 + u * 2_850_000.0 } else { u * 800_000.0 }) as u64
    }
}

/// A master whose tempo follows `bpm(t)` (seconds since its Start): half a second of Clocks at
/// `bpm(0)` while stopped, the Start 1 ms before the next Clock, Clocks for `seconds`, the Stop 2 ms
/// after the last. Returns the arrivals and the nominal time of every running Clock.
fn master(bpm: &dyn Fn(f64) -> f64, seconds: f64, jitter: &mut dyn FnMut() -> u64) -> (Vec<(u64, Ev)>, Vec<f64>) {
    let mut out = Vec::new();
    let mut t = BASE as f64;
    let period = |b: f64| 60e9 / (24.0 * b);
    while t < BASE as f64 + 0.5e9 {
        out.push((t as u64 + jitter(), Ev::Clock));
        t += period(bpm(0.0));
    }
    let start = t;
    out.push((t as u64 - 1_000_000, Ev::Start));
    let mut running = Vec::new();
    while t < start + seconds * 1e9 {
        running.push(t);
        out.push((t as u64 + jitter(), Ev::Clock));
        t += period(bpm((t - start) / 1e9));
    }
    out.push((*running.last().unwrap() as u64 + 2_000_000, Ev::Stop));
    out.sort_by_key(|(at, _)| *at);
    (out, running)
}

/// What one run measured.
pub(super) struct Outcome {
    /// Each click's beat (the nearest master beat by nominal time), that beat's time (seconds since
    /// the Start) and the click's error (ms).
    pub(super) clicks: Vec<(usize, f64, f64)>,
    /// The beats the master played (every 24th running Clock) before its last Clock.
    pub(super) beats: usize,
    /// After every block: (seconds since the Start, transit's position minus the master's, in
    /// ticks, at the next block's presentation; the master's true tick length there in ms).
    pub(super) lead: Vec<(f64, f64, f64)>,
    /// Step adoptions of the received unit, and blocks the bound slowed or held.
    pub(super) steps: u64,
    pub(super) held: u64,
}

impl Outcome {
    /// Every beat clicked exactly once, in order.
    pub(super) fn every_beat_once(&self) -> Result<(), String> {
        let got: Vec<usize> = self.clicks.iter().map(|c| c.0).collect();
        let want: Vec<usize> = (0..self.beats).collect();
        if got == want {
            return Ok(());
        }
        let twice: Vec<usize> = got.windows(2).filter(|w| w[0] == w[1]).map(|w| w[0]).collect();
        let missing: Vec<usize> = want.iter().copied().filter(|b| !got.contains(b)).collect();
        Err(format!("clicked twice {twice:?}, missing {missing:?} ({} clicks, {} beats)", got.len(), self.beats))
    }

    /// The worst click error (ms) over beats `from..to`.
    pub(super) fn worst(&self, from: usize, to: usize) -> f64 {
        self.clicks.iter().filter(|c| (from..to).contains(&c.0)).map(|c| c.2.abs()).fold(0.0, f64::max)
    }

    /// The (mean, sd, worst) click error (ms) over beats `from..to`.
    pub(super) fn spread(&self, from: usize, to: usize) -> (f64, f64, f64) {
        let e: Vec<f64> = self.clicks.iter().filter(|c| (from..to).contains(&c.0)).map(|c| c.2).collect();
        let n = e.len().max(1) as f64;
        let mean = e.iter().sum::<f64>() / n;
        let sd = (e.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / n).sqrt();
        (mean, sd, self.worst(from, to))
    }

    /// The most transit lagged (negative) and led (positive) the master, in ms, from `from` s on.
    pub(super) fn lead_ms(&self, from: f64) -> (f64, f64) {
        let ms: Vec<f64> = self.lead.iter().filter(|l| l.0 >= from).map(|l| l.1 * l.2).collect();
        (ms.iter().copied().fold(0.0, f64::min), ms.iter().copied().fold(0.0, f64::max))
    }

    /// The most transit lagged the master in ticks from `from` s on.
    pub(super) fn lag_ticks(&self, from: f64) -> f64 {
        self.lead.iter().filter(|l| l.0 >= from).map(|l| -l.1).fold(0.0, f64::max)
    }

    /// How long after `from` (s) every click before `to` is within `ms` of its beat (the beat of
    /// the last click beyond it, else 0).
    pub(super) fn settled(&self, from: f64, to: f64, ms: f64) -> f64 {
        self.clicks.iter().filter(|c| (from..to).contains(&c.1) && c.2.abs() >= ms).map(|c| c.1).fold(from, f64::max) - from
    }

    /// The clicks whose beats lie in `from..to` seconds, for a failure's message.
    pub(super) fn around(&self, from: f64, to: f64) -> Vec<(usize, f64, f64)> {
        self.clicks.iter().filter(|c| (from..to).contains(&c.1)).copied().collect()
    }
}

/// Runs the master `bpm(t)` for `seconds` on `device` through the callback and measures it.
pub(super) fn run(device: Device, bpm: &dyn Fn(f64) -> f64, seconds: f64, seed: u64) -> Outcome {
    let (script, running) = master(bpm, seconds, &mut rig_jitter(seed));
    let stop_at = script.iter().find(|(_, e)| *e == Ev::Stop).unwrap().0;
    let start = running[0];
    let mut run = run_on(device);
    let mut lead = Vec::new();
    let mut from = None;
    // The master's true position (ticks since its first running Clock) at host time `t`.
    let true_tick = |t: f64| -> (f64, f64) {
        let k = running.partition_point(|&c| c <= t).clamp(1, running.len() - 1);
        let (a, b) = (running[k - 1], running[k]);
        ((k - 1) as f64 + (t - a) / (b - a), (b - a) / 1e6)
    };
    while run.presented_at(run.next_frame()) < stop_at + 1_000_000_000 {
        run.block(&script, false);
        if run.audio.transport.playing {
            from.get_or_insert(run.left.len() - run.callback);
            let t = run.presented_at(run.next_frame()) as f64;
            if t < *running.last().unwrap() {
                let (m, tick_ms) = true_tick(t);
                lead.push(((t - start) / 1e9, run.slot.rendered().q - m, tick_ms));
            }
        }
    }
    assert!(!run.audio.transport.playing, "the Stop did not stop");
    let last = *running.last().unwrap();
    let beats: Vec<f64> = running.iter().step_by(24).copied().collect();
    let clicks = onsets(&run.left, from.expect("never started"))
        .into_iter()
        .map(|f| run.presented_at(f as u64) as f64)
        .filter(|&t| t < last + 1e6)
        .map(|t| {
            let (b, beat) = beats.iter().enumerate().min_by(|x, y| (t - x.1).abs().total_cmp(&(t - y.1).abs())).unwrap();
            (b, (beat - start) / 1e9, (t - beat) / 1e6)
        })
        .collect();
    let steps = run.source.steps();
    let held = run.audio.follow.held;
    Outcome { clicks, beats: beats.len(), lead, steps, held }
}

/// `bpm` from 0 s, `to` from `at` s on (an instant step).
fn step(bpm: f64, to: f64, at: f64) -> impl Fn(f64) -> f64 {
    move |t| if t < at { bpm } else { to }
}

/// Up and back: 120 to 180 at 8 s, back to 120 at 16 s. Each step is adopted (a step adoption per
/// step, none in between); every beat clicks once; within about a second of each step (bound 1.5 s)
/// the click is back within 2 ms of the beat.
#[test]
fn a_step_from_120_to_180_and_back_is_adopted_and_settles_within_a_second() {
    let bpm = |t: f64| if (8.0..16.0).contains(&t) { 180.0 } else { 120.0 };
    for device in DEVICES {
        let o = run(device, &bpm, 24.0, 7);
        o.every_beat_once().unwrap_or_else(|e| panic!("{device:?}: {e}"));
        let up = o.settled(8.0, 16.0, 2.0);
        let down = o.settled(16.0, 24.0, 2.0);
        let (lag, ahead) = o.lead_ms(8.0);
        eprintln!(
            "{device:?} 120 -> 180 -> 120: step adoptions {}, held blocks {}, settled within 2 ms after {up:.2} s up and {down:.2} s down; lag {lag:.2} ms, ahead {ahead:.2} ms",
            o.steps, o.held
        );
        assert_eq!(o.steps, 2, "{device:?}: one step adoption per step");
        assert!(up < 1.5 && down < 1.5, "{device:?}: settled after {up:.2} s and {down:.2} s");
    }
    super::external::FRAME_NS.set(None);
}

/// 300 to 30: no beat clicks twice, and transit never runs past the master's next unreceived Clock
/// by more than the bound (half a tick beyond the render lead); measured: how far ahead of the
/// master transit got, and how long until it is back within 2 ms.
#[test]
fn a_step_from_300_to_30_never_clicks_a_beat_twice() {
    for device in DEVICES {
        let o = run(device, &step(300.0, 30.0, 4.0), 20.0, 11);
        o.every_beat_once().unwrap_or_else(|e| panic!("{device:?}: {e}"));
        let (lag, ahead) = o.lead_ms(4.0);
        let settled = o.settled(4.0, 99.0, 2.0);
        eprintln!(
            "{device:?} 300 -> 30: step adoptions {}, held blocks {}, ahead at most {ahead:.2} ms, lag {lag:.2} ms, within 2 ms after {settled:.2} s",
            o.steps, o.held
        );
        assert!(o.steps >= 1 && o.held > 0, "{device:?}: the step was not adopted ({}) or the bound never held ({})", o.steps, o.held);
    }
    super::external::FRAME_NS.set(None);
}

/// 30 to 300: the lag is at most three ticks and gone (within 2 ms) within about a second.
#[test]
fn a_step_from_30_to_300_lags_at_most_three_ticks_and_recovers_within_about_a_second() {
    for device in DEVICES {
        let o = run(device, &step(30.0, 300.0, 4.0), 10.0, 13);
        o.every_beat_once().unwrap_or_else(|e| panic!("{device:?}: {e}; clicks {:?}", o.around(3.0, 5.0)));
        let lag = o.lag_ticks(4.0);
        let settled = o.settled(4.0, 99.0, 2.0);
        let (lag_ms, ahead) = o.lead_ms(4.0);
        eprintln!(
            "{device:?} 30 -> 300: step adoptions {}, lag at most {lag:.2} ticks ({lag_ms:.2} ms), ahead {ahead:.2} ms, within 2 ms after {settled:.2} s",
            o.steps
        );
        assert!(lag <= 3.0, "{device:?}: lagged {lag:.2} ticks");
        assert!(settled <= 1.5, "{device:?}: back within 2 ms only after {settled:.2} s");
    }
    super::external::FRAME_NS.set(None);
}

/// A knob turned by hand: 90 to 150 BPM at 1 BPM per 20 ms (1.2 s), 3 s at 150, back to 90 at the
/// same rate, 3 s at 90. Every beat clicks once; measured: the worst click error during the ramps
/// and how soon after each ramp the click is within 2 ms. OPEN (Round 10, recorded): the ramp up
/// leaves transit about 48 ms behind and settles only about 2.8 s after the ramp ends: the
/// unit's 12-interval linear fit lags a ramp (the step detector does not fire on one), and the 1%
/// correction removes the rest. ADR 0043 item 4.4 (a) asks for the fit's curvature to follow a
/// ramp; not built. The bounds pin today's figures so a regression shows.
#[test]
fn a_knob_ramp_across_sixty_bpm_both_ways_keeps_every_beat_and_settles() {
    let bpm = |t: f64| match t {
        t if t < 3.0 => 90.0,
        t if t < 4.2 => 90.0 + (t - 3.0) * 50.0,
        t if t < 7.2 => 150.0,
        t if t < 8.4 => 150.0 - (t - 7.2) * 50.0,
        _ => 90.0,
    };
    for device in DEVICES {
        let o = run(device, &bpm, 12.0, 17);
        o.every_beat_once().unwrap_or_else(|e| panic!("{device:?}: {e}"));
        let up = o.settled(4.2, 7.2, 2.0);
        let down = o.settled(8.4, 99.0, 2.0);
        let (lag, ahead) = o.lead_ms(3.0);
        eprintln!(
            "{device:?} knob 90 -> 150 -> 90: step adoptions {}, held blocks {}, lag {lag:.2} ms, ahead {ahead:.2} ms, within 2 ms {up:.2} s after the ramp up, {down:.2} s after the ramp down",
            o.steps, o.held
        );
        assert!(up < 3.5 && down < 2.0, "{device:?}: settled {up:.2} s and {down:.2} s after the ramps");
    }
    super::external::FRAME_NS.set(None);
}

/// The detector must not fire on jitter: a long steady run at 60, 120 and 174 BPM with the rig's
/// jitter adopts no step, the bound never holds, and the click's steady phase error is within 2 ms.
#[test]
fn rig_jitter_at_a_steady_tempo_adopts_no_step() {
    for bpm in [60.0, 120.0, 174.0] {
        for device in DEVICES {
            let o = run(device, &|_| bpm, 120.0, 19);
            o.every_beat_once().unwrap_or_else(|e| panic!("{bpm} BPM {device:?}: {e}"));
            let (mean, sd, worst) = o.spread(4, o.beats);
            eprintln!(
                "{device:?} steady {bpm} BPM with rig jitter: step adoptions {}, held blocks {}, click error mean {mean:.3} ms sd {sd:.3} ms worst {worst:.3} ms",
                o.steps, o.held
            );
            assert_eq!(o.steps, 0, "{bpm} BPM {device:?}: a step adopted on jitter");
            assert_eq!(o.held, 0, "{bpm} BPM {device:?}: the bound held at a steady tempo");
            assert!(worst < 2.0, "{bpm} BPM {device:?}: worst click error {worst:.3} ms");
        }
    }
    super::external::FRAME_NS.set(None);
}

/// The jitter model's own figures (what the fixtures above are run with).
#[test]
fn the_rig_jitter_model_matches_rig_run_2s_spread() {
    let mut j = rig_jitter(19);
    let v: Vec<f64> = (0..100_000).map(|_| j() as f64 / 1e6).collect();
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    let sd = (v.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / v.len() as f64).sqrt();
    let (lo, hi) = (v.iter().copied().fold(f64::MAX, f64::min), v.iter().copied().fold(0.0, f64::max));
    eprintln!("rig jitter model: mean {mean:.3} ms, sd {sd:.3} ms, from {lo:.3} to {hi:.3} ms");
    assert!((0.5..0.9).contains(&sd) && hi - lo > 3.5 && hi - lo < 3.7, "sd {sd} span {}", hi - lo);
}
