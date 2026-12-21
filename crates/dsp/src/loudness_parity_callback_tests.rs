//! Measurement reports for the live loudness meter's cost (#869): per callback at the monitor path's call
//! sequence, the library meter's per-lane scaling, and the parts of the new meter's per-frame work. Ignored by
//! default; nothing here asserts anything about time. The cause report does assert bit identity for the
//! variants that claim it.
//!
//! Run (release, one thread, output to a file):
//! `cargo test --release -p transit-dsp --lib loudness_callback_report -- --ignored --nocapture --test-threads=1`
//! `cargo test --release -p transit-dsp --lib loudness_cause_report -- --ignored --nocapture --test-threads=1`
//!
//! The monitor path (`transit-playback`, `MonitorStage::measure`) is crate-private and lives above this crate,
//! so the callback report runs the same call sequence on the meter directly: `set_channels(channels)`,
//! `process(&main[..channels], frames)`, `integrated_lufs()`, with `channels` planar buffers of `frames` each,
//! as that function does after its two relaxed atomic loads (not measured here). Test only.

use super::*;
use crate::biquad::Biquad;
use crate::meter::k_weighting;
use std::hint::black_box;
use std::time::Instant;
use transit_audio_loudness::Integrated;

const ROUNDS: usize = 11;

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn addr<T: ?Sized>(r: &T) -> usize {
    std::ptr::from_ref(r).cast::<u8>() as usize
}

/// The smallest nonzero step of `Instant` seen over many back-to-back reads, in ns.
fn timer_resolution() -> u128 {
    let mut best = u128::MAX;
    for _ in 0..100_000 {
        let a = Instant::now();
        let mut b = Instant::now();
        while b == a {
            b = Instant::now();
        }
        best = best.min((b - a).as_nanos());
    }
    best
}

// ================================================================ 1. per callback

const CB_BLOCKS: [usize; 7] = [32, 64, 128, 256, 512, 1024, 2048];
const CB_RATES: [u32; 4] = [44_100, 48_000, 96_000, 192_000];
const CB_CHANNELS: [usize; 5] = [1, 2, 6, 8, 16];
const CB_PER_ROUND: usize = 400;
const SRC_LEN: usize = 1 << 19;

enum Which {
    New(Box<LiveLoudness>),
    Old(Box<Legacy>),
}

impl Which {
    /// The monitor path's sequence; returns the reading as the path publishes it.
    #[inline(never)]
    fn callback(&mut self, io: &[Vec<f32>], ch: usize, frames: usize) -> Option<f32> {
        match self {
            Self::New(m) => {
                m.set_channels(ch);
                m.process(io.get(..ch.min(io.len())).unwrap_or(&[]), frames);
                m.integrated_lufs()
            }
            Self::Old(m) => {
                m.set_channels(ch);
                m.process(io.get(..ch.min(io.len())).unwrap_or(&[]), frames);
                m.integrated_lufs()
            }
        }
    }
    fn gated(&self) -> u64 {
        match self {
            Self::New(m) => m.gated_blocks(),
            Self::Old(m) => m.gated_blocks(),
        }
    }
    fn addr(&self) -> usize {
        match self {
            Self::New(m) => addr(&**m),
            Self::Old(m) => addr(&**m),
        }
    }
    fn name(&self) -> &'static str {
        match self {
            Self::New(_) => "new",
            Self::Old(_) => "old",
        }
    }
}

/// Callback classes: an ordinary callback, one that completed a 100 ms step without a new gated block, and
/// one whose step gated a block (the new meter then refreshes its cached reading; the old one recomputed its
/// figure at the block).
const ORDINARY: u8 = 0;
const STEP: u8 = 1;
const STEP_GATED: u8 = 2;

struct CbCase {
    meter: Which,
    sr: u32,
    ch: usize,
    block: usize,
    step: u64,
    fed: u64,
    pos: usize,
    bufs: Vec<Vec<f32>>,
    samples: Vec<(u32, u8)>,
}

impl CbCase {
    fn run(&mut self, src: &Planar, n: usize, keep: bool) -> u64 {
        let mut sink = 0u64;
        for _ in 0..n {
            if self.pos + self.block > SRC_LEN {
                self.pos = 0;
            }
            for (b, s) in self.bufs.iter_mut().zip(src) {
                b.copy_from_slice(&s[self.pos..self.pos + self.block]);
            }
            let g0 = self.meter.gated();
            let crossed = self.fed % self.step + self.block as u64 >= self.step;
            let t = Instant::now();
            let r = self.meter.callback(black_box(&self.bufs), black_box(self.ch), black_box(self.block));
            let dt = t.elapsed().as_nanos();
            sink ^= u64::from(black_box(r).map_or(0, f32::to_bits));
            let class = if self.meter.gated() != g0 {
                STEP_GATED
            } else if crossed {
                STEP
            } else {
                ORDINARY
            };
            if keep {
                self.samples.push((u32::try_from(dt).unwrap_or(u32::MAX), class));
            }
            self.pos += self.block;
            self.fed += self.block as u64;
        }
        sink
    }
}

/// min, median, 99th percentile, max (ns) of the samples of `class` (`None`: all of them), and their count.
fn stats(s: &[(u32, u8)], class: Option<u8>) -> (usize, f64, f64, f64, f64) {
    let mut v: Vec<f64> = s.iter().filter(|(_, c)| class.is_none_or(|k| k == *c)).map(|(t, _)| f64::from(*t)).collect();
    if v.is_empty() {
        return (0, f64::NAN, f64::NAN, f64::NAN, f64::NAN);
    }
    v.sort_by(f64::total_cmp);
    let p = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    (v.len(), v[0], p(0.5), p(0.99), v[v.len() - 1])
}

#[test]
#[ignore = "measurement, run on demand with --release --nocapture"]
fn loudness_callback_report() {
    let src = noise(4242, 16, dbfs(-23.0), SRC_LEN);
    let mut cases: Vec<CbCase> = vec![];
    for sr in CB_RATES {
        for ch in CB_CHANNELS {
            for block in CB_BLOCKS {
                for new in [true, false] {
                    let meter =
                        if new { Which::New(Box::new(LiveLoudness::new(sr as f32, ch))) } else { Which::Old(Box::new(Legacy::new(sr as f32, ch))) };
                    let step = ((sr as f32 * 0.1).round() as u64).max(1);
                    let bufs = vec![vec![0.0f32; block]; ch];
                    cases.push(CbCase { meter, sr, ch, block, step, fed: 0, pos: 0, bufs, samples: Vec::with_capacity(ROUNDS * CB_PER_ROUND) });
                }
            }
        }
    }
    let mut sink = 0u64;
    // Warm-up: populates every histogram (about 3 s of audio per case at the smallest block, more at larger).
    for c in &mut cases {
        sink ^= c.run(&src, CB_PER_ROUND, false);
    }
    for round in 0..ROUNDS {
        let order: Vec<usize> = if round % 2 == 0 { (0..cases.len()).collect() } else { (0..cases.len()).rev().collect() };
        for i in order {
            sink ^= cases[i].run(&src, CB_PER_ROUND, true);
        }
    }
    println!(
        "CB_META|checksum {sink:#x}|timer resolution {} ns|rounds {ROUNDS}|callbacks per case per round {CB_PER_ROUND}|noise -23 dBFS",
        timer_resolution()
    );
    println!(
        "CB|rate|channels|block|meter|addr%4096|addr%64|period ns|callbacks|min|median|p99|max|median %period|p99 %period|max %period|ordinary n|ordinary median|ordinary p99|ordinary max|step n|step median|step p99|step max|step-gated n|step-gated median|step-gated p99|step-gated max"
    );
    for pair in cases.chunks(2) {
        let mut medians = [0.0f64; 2];
        let mut ord = [0.0f64; 2];
        let mut stg = [0.0f64; 2];
        let mut p99 = [0.0f64; 2];
        let mut max = [0.0f64; 2];
        for (k, c) in pair.iter().enumerate() {
            let period = c.block as f64 / f64::from(c.sr) * 1e9;
            let (n, mn, md, p, mx) = stats(&c.samples, None);
            let (on, _, om, op, ox) = stats(&c.samples, Some(ORDINARY));
            let (sn, _, sm, sp, sx) = stats(&c.samples, Some(STEP));
            let (gn, _, gm, gp, gx) = stats(&c.samples, Some(STEP_GATED));
            medians[k] = md;
            ord[k] = om;
            stg[k] = gm;
            p99[k] = p;
            max[k] = mx;
            println!(
                "CB|{}|{}|{}|{}|{}|{}|{period:.0}|{n}|{mn:.0}|{md:.0}|{p:.0}|{mx:.0}|{:.4}|{:.4}|{:.4}|{on}|{om:.0}|{op:.0}|{ox:.0}|{sn}|{sm:.0}|{sp:.0}|{sx:.0}|{gn}|{gm:.0}|{gp:.0}|{gx:.0}",
                c.sr,
                c.ch,
                c.block,
                c.meter.name(),
                c.meter.addr() % 4096,
                c.meter.addr() % 64,
                md / period * 100.0,
                p / period * 100.0,
                mx / period * 100.0
            );
        }
        let c = &pair[0];
        let b = c.block as f64;
        println!(
            "CB_DIFF|{}|{}|{}|median new-old ns/callback {:.0}|per frame {:.2}|ordinary median {:.0} ({:.2}/frame)|step-gated median {:.0}|p99 {:.0}|max {:.0}",
            c.sr,
            c.ch,
            c.block,
            medians[0] - medians[1],
            (medians[0] - medians[1]) / b,
            ord[0] - ord[1],
            (ord[0] - ord[1]) / b,
            stg[0] - stg[1],
            p99[0] - p99[1],
            max[0] - max[1]
        );
    }
}

// ================================================================ 2 and 3. scaling and cause

const SR: u32 = 48_000;
const TOTAL: usize = SR as usize * 4;
const BLOCK: usize = 512;

/// A local copy of the library meter's gating as an earlier library revision (272f8611) wrote it: its
/// `Integrated<16>` push walks all 16 lanes every frame. The arithmetic and its order are those of the pinned
/// revision too (which only skips trailing zero-weight lanes, adding nothing to the sums), with the library's
/// base-10 logarithm, so the bit checks hold against the shipping meter; but the timing of the full-width
/// variants is that of the full-width loop, not of the pinned library. The lane loop, the finite check and the
/// step are switchable, so each part can be timed and its bit identity checked.
struct Gate {
    weights: [f32; 16],
    fps: u32,
    frames: u32,
    squares: [f64; 16],
    recent: [f64; 4],
    filled: usize,
    accepted: u64,
    count: Box<[u64; 1800]>,
    energy: Box<[f64; 1800]>,
    stepping: bool,
}

fn lib_lufs(e: f64) -> f32 {
    (-0.691 + 10.0 * transit_math::f64::log10(e)) as f32
}

impl Gate {
    fn new(hz: u32, weights: [f32; 16]) -> Self {
        let (count, energy) = (Box::new([0; 1800]), Box::new([0.0; 1800]));
        Self { weights, fps: (hz + 5) / 10, frames: 0, squares: [0.0; 16], recent: [0.0; 4], filled: 0, accepted: 0, count, energy, stepping: true }
    }
    /// The library's lane loop over all 16 lanes, its finite check included.
    #[inline(always)]
    fn lanes16(&mut self, frame: &[f32; 16]) {
        for (sum, &s) in self.squares.iter_mut().zip(frame) {
            let x = if s.is_finite() { f64::from(s) } else { 0.0 };
            *sum += x * x;
        }
    }
    /// Only the first `ch` lanes, with the finite check.
    #[inline(always)]
    fn lanes_active(&mut self, frame: &[f32; 16], ch: usize) {
        for (sum, &s) in self.squares.iter_mut().zip(frame).take(ch) {
            let x = if s.is_finite() { f64::from(s) } else { 0.0 };
            *sum += x * x;
        }
    }
    /// Only the first `ch` lanes, no finite check (the filter output is always finite).
    #[inline(always)]
    fn lanes_active_unchecked(&mut self, frame: &[f32; 16], ch: usize) {
        for (sum, &s) in self.squares.iter_mut().zip(frame).take(ch) {
            let x = f64::from(s);
            *sum += x * x;
        }
    }
    #[inline(always)]
    fn tick(&mut self) {
        self.frames += 1;
        if self.frames == self.fps && self.stepping {
            self.finish_step();
        }
        if self.frames >= self.fps {
            self.frames = 0;
        }
    }
    fn finish_step(&mut self) {
        let mut step = 0.0;
        for (sum, &w) in self.squares.iter_mut().zip(&self.weights) {
            step += *sum * f64::from(w) / f64::from(self.fps);
            *sum = 0.0;
        }
        self.frames = 0;
        self.recent.rotate_right(1);
        self.recent[0] = step;
        self.filled = (self.filled + 1).min(4);
        if self.filled < 4 {
            return;
        }
        let [a, b, c, d] = self.recent;
        let energy = (a + b + c + d) / 4.0;
        if energy <= 1e-20 {
            return;
        }
        let level = lib_lufs(energy);
        if level > -70.0 {
            let i = (((level + 70.0) / 0.05) as usize).min(1799);
            self.count[i] += 1;
            self.energy[i] += energy;
            self.accepted += 1;
        }
    }
    fn integrated(&self) -> Option<f32> {
        if self.accepted == 0 {
            return None;
        }
        let mut total = 0.0;
        for e in self.energy.iter() {
            total += e;
        }
        let gate = lib_lufs(total / self.accepted as f64) - 10.0;
        let (mut n, mut e) = (0u64, 0.0f64);
        for (i, (c, s)) in self.count.iter().zip(self.energy.iter()).enumerate() {
            if -70.0 + (i as f32 + 0.5) * 0.05 > gate {
                n += c;
                e += s;
            }
        }
        (n != 0).then(|| lufs_of(e, n))
    }
}

fn lufs_of(e: f64, n: u64) -> f32 {
    lib_lufs(e / n as f64)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// K weighting and the 16-lane frame only (no gating): part (i) on top of the filters. Timing only.
    KwFrame,
    /// K weighting with the old meter's in-loop f64 square accumulate, no gating. Timing only.
    KwAccumulate,
    /// The earlier revision's full-width lane loop (16 lanes), without the counter or the step. Timing only.
    Lanes16NoCounter,
    /// The earlier revision's full-width lane loop and its counter, the step never taken. Timing only.
    Lanes16NoStep,
    /// The local copy of the earlier revision's meter: all 16 lanes every frame, finite check, step, cached
    /// read. Arithmetically equivalent to the pinned library, so it claims bits; timed as the full-width loop.
    Copy16,
    /// As `Copy16`, lane loop over the active lanes only. Claims bits.
    CopyActive,
    /// As `CopyActive`, without the finite check. Claims bits.
    CopyActiveUnchecked,
    /// The square accumulated in the filter loop over the active lanes (the old meter's shape), no frame
    /// array, no finite check; the library's counter, step and histogram. Claims bits.
    Fused,
    /// The old meter's filter loop shape exactly (`for c in 0..ch` with checked indexing, square accumulated in
    /// the loop), no gating: calibrates this harness against the pre-#869 meter. Timing only.
    IndexedKwAccumulate,
    /// The old meter's indexed filter loop writing the 16-lane frame, then the real library `push` at the
    /// pinned revision, which skips trailing zero-weight lanes: the adapter shape the shipping meter has.
    /// Claims bits.
    IndexedLib16,
    /// The old meter's indexed filter loop accumulating the square into the gate (no frame array, no finite
    /// check), the library's counter, step and histogram. Claims bits.
    IndexedFused,
}

impl Kind {
    fn claims_bits(self) -> bool {
        matches!(self, Self::Copy16 | Self::CopyActive | Self::CopyActiveUnchecked | Self::Fused | Self::IndexedLib16 | Self::IndexedFused)
    }
}

struct Variant {
    kind: Kind,
    ch: usize,
    filters: [[Biquad; 2]; 16],
    acc: [f64; 16],
    gate: Gate,
    lib: Box<Integrated<16>>,
    reading: (u64, Option<f32>),
}

impl Variant {
    fn new(kind: Kind, sr: u32, ch: usize) -> Box<Self> {
        let [c1, c2] = k_weighting(sr as f32);
        let mut w = [0.0f32; 16];
        for (i, s) in w.iter_mut().enumerate().take(ch) {
            *s = match (ch, i) {
                (6, 3) => 0.0,
                (6, 4 | 5) => 1.41,
                _ => 1.0,
            };
        }
        let hz = ((sr as f32 * 0.1).round() as u32).max(1) * 10;
        let mut gate = Gate::new(hz, w);
        gate.stepping = !matches!(kind, Kind::Lanes16NoStep);
        let lib = Box::new(Integrated::<16>::new(hz, w).expect("valid"));
        Box::new(Self { kind, ch, filters: [[Biquad::new(c1), Biquad::new(c2)]; 16], acc: [0.0; 16], gate, lib, reading: (0, None) })
    }

    #[inline(never)]
    fn process(&mut self, io: &[Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = io.iter().take(ch).map(Vec::len).fold(frames, usize::min);
        let mut frame = [0.0f32; 16];
        for n in 0..frames {
            if matches!(self.kind, Kind::IndexedKwAccumulate | Kind::IndexedLib16 | Kind::IndexedFused) {
                for c in 0..ch {
                    let x = io.get(c).and_then(|b| b.get(n)).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
                    if let Some([f1, f2]) = self.filters.get_mut(c) {
                        let y = f2.process_sample(f1.process_sample(x));
                        match self.kind {
                            Kind::IndexedKwAccumulate => {
                                if let Some(acc) = self.acc.get_mut(c) {
                                    *acc += f64::from(y) * f64::from(y);
                                }
                            }
                            Kind::IndexedFused => {
                                if let Some(sum) = self.gate.squares.get_mut(c) {
                                    *sum += f64::from(y) * f64::from(y);
                                }
                            }
                            _ => {
                                if let Some(slot) = frame.get_mut(c) {
                                    *slot = y;
                                }
                            }
                        }
                    }
                }
                match self.kind {
                    Kind::IndexedLib16 => self.lib.push(&frame),
                    Kind::IndexedFused => self.gate.tick(),
                    _ => {}
                }
                continue;
            }
            if self.kind == Kind::Fused {
                for (c, (sum, [f1, f2])) in self.gate.squares.iter_mut().zip(&mut self.filters).take(ch).enumerate() {
                    let x = io.get(c).and_then(|b| b.get(n)).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
                    let y = f64::from(f2.process_sample(f1.process_sample(x)));
                    *sum += y * y;
                }
                self.gate.tick();
                continue;
            }
            if self.kind == Kind::KwAccumulate {
                for (c, (acc, [f1, f2])) in self.acc.iter_mut().zip(&mut self.filters).take(ch).enumerate() {
                    let x = io.get(c).and_then(|b| b.get(n)).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
                    let y = f2.process_sample(f1.process_sample(x));
                    *acc += f64::from(y) * f64::from(y);
                }
                continue;
            }
            for (c, (slot, [f1, f2])) in frame.iter_mut().zip(&mut self.filters).take(ch).enumerate() {
                let x = io.get(c).and_then(|b| b.get(n)).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
                *slot = f2.process_sample(f1.process_sample(x));
            }
            match self.kind {
                Kind::KwFrame => {
                    black_box(&frame);
                }
                Kind::Lanes16NoCounter => self.gate.lanes16(&frame),
                Kind::Lanes16NoStep | Kind::Copy16 => {
                    self.gate.lanes16(&frame);
                    self.gate.tick();
                }
                Kind::CopyActive => {
                    self.gate.lanes_active(&frame, ch);
                    self.gate.tick();
                }
                Kind::CopyActiveUnchecked => {
                    self.gate.lanes_active_unchecked(&frame, ch);
                    self.gate.tick();
                }
                Kind::KwAccumulate | Kind::Fused | Kind::IndexedKwAccumulate | Kind::IndexedLib16 | Kind::IndexedFused => {}
            }
        }
        if self.kind == Kind::IndexedLib16 {
            if self.lib.gated_blocks() != self.reading.0 {
                self.reading = (self.lib.gated_blocks(), self.lib.integrated_lufs());
            }
        } else if self.gate.accepted != self.reading.0 {
            self.reading = (self.gate.accepted, self.gate.integrated());
        }
        if matches!(self.kind, Kind::KwAccumulate | Kind::Lanes16NoCounter | Kind::IndexedKwAccumulate) {
            black_box(&self.acc);
            black_box(&self.gate.squares);
        }
    }

    fn out(&self) -> Out {
        let count = if self.kind == Kind::IndexedLib16 { self.lib.gated_blocks() } else { self.gate.accepted };
        (self.reading.1.map(f32::to_bits), count)
    }
}

const KINDS: [Kind; 11] = [
    Kind::KwFrame,
    Kind::KwAccumulate,
    Kind::Lanes16NoCounter,
    Kind::Lanes16NoStep,
    Kind::Copy16,
    Kind::CopyActive,
    Kind::CopyActiveUnchecked,
    Kind::Fused,
    Kind::IndexedKwAccumulate,
    Kind::IndexedLib16,
    Kind::IndexedFused,
];

/// The bit check: each claiming variant against the shipping meter after every `process` call, over a set of
/// parity programs (rates 44.1, 48 and 96 kHz; 1, 2, 6, 8 and 16 channels; steady, loud then quiet, above
/// +20 LUFS, non-finite input, silence; blocks of 333 and 512 frames). Returns (programs, mismatches).
fn bit_check(kind: Kind) -> (usize, usize) {
    let mut programs = 0;
    let mut bad = 0;
    for sr in [44_100u32, 48_000, 96_000] {
        for ch in [1usize, 2, 6, 8, 16] {
            let mut nonfinite = noise(91, ch, dbfs(-20.0), secs(sr, 2.0));
            nonfinite[0][secs(sr, 1.0)] = f32::NAN;
            nonfinite[ch - 1][secs(sr, 1.2)] = f32::INFINITY;
            let progs = [
                noise(90, ch, dbfs(-23.0), secs(sr, 3.0)),
                cat(&[noise(92, ch, dbfs(-14.0), secs(sr, 2.0)), noise(93, ch, dbfs(-40.0), secs(sr, 3.0))]),
                sine(sr, ch, 997.0, dbfs(-20.0), secs(sr, 2.0)),
                cat(&[sine(sr, ch, 1000.0, dbfs(35.0), secs(sr, 1.0)), sine(sr, ch, 1000.0, dbfs(-14.0), secs(sr, 2.0))]),
                nonfinite,
                silence(ch, secs(sr, 1.0)),
            ];
            for p in &progs {
                for block in [333usize, 512] {
                    programs += 1;
                    let mut real = Box::new(LiveLoudness::new(sr as f32, ch));
                    let mut v = Variant::new(kind, sr, ch);
                    let mut ok = true;
                    chunks(p, block, |part, n| {
                        real.process(part, n);
                        v.process(part, n);
                        ok &= live_out(&real) == v.out();
                    });
                    bad += usize::from(!ok);
                }
            }
        }
    }
    (programs, bad)
}

/// ns per frame (min, median) of `pass` over `ROUNDS` alternating rounds, `TOTAL` frames per pass.
fn time_rounds(n: usize, mut pass: impl FnMut(usize) -> u64) -> Vec<(f64, f64)> {
    let mut samples = vec![vec![]; n];
    let mut sink = 0u64;
    for i in 0..n {
        sink ^= pass(i);
    }
    for round in 0..ROUNDS {
        let order: Vec<usize> = if round % 2 == 0 { (0..n).collect() } else { (0..n).rev().collect() };
        for i in order {
            let t = Instant::now();
            sink ^= black_box(pass(i));
            samples[i].push(t.elapsed().as_nanos() as f64 / TOTAL as f64);
        }
    }
    black_box(sink);
    samples.iter_mut().map(|s| (s.iter().copied().fold(f64::INFINITY, f64::min), median(s))).collect()
}

fn push_all<const N: usize>(m: &mut Integrated<N>, frames: &[[f32; N]]) -> u64 {
    for f in frames {
        m.push(black_box(f));
    }
    m.gated_blocks()
}

fn frames_of<const N: usize>(active: usize) -> Vec<[f32; N]> {
    let raw = noise(77, N, 0.1, TOTAL);
    (0..TOTAL).map(|i| std::array::from_fn(|c| if c < active { raw[c][i] } else { 0.0 })).collect()
}

#[test]
#[ignore = "measurement, run on demand with --release --nocapture"]
fn loudness_cause_report() {
    println!("CAUSE_META|timer resolution {} ns|rounds {ROUNDS}|{TOTAL} frames per pass at 48 kHz|blocks of {BLOCK}", timer_resolution());

    // ---- 2. the library meter alone, push only (pre-weighted frames, no read).
    let (f1, f2, f6, f8, f16, f16a2) =
        (frames_of::<1>(1), frames_of::<2>(2), frames_of::<6>(6), frames_of::<8>(8), frames_of::<16>(16), frames_of::<16>(2));
    let mut m1 = Box::new(Integrated::<1>::new(SR, [1.0; 1]).expect("valid"));
    let mut m2 = Box::new(Integrated::<2>::new(SR, [1.0; 2]).expect("valid"));
    let mut m6 = Box::new(Integrated::<6>::new(SR, [1.0; 6]).expect("valid"));
    let mut m8 = Box::new(Integrated::<8>::new(SR, [1.0; 8]).expect("valid"));
    let mut m16 = Box::new(Integrated::<16>::new(SR, [1.0; 16]).expect("valid"));
    let mut w2 = [0.0f32; 16];
    w2[..2].fill(1.0);
    let mut m16a2 = Box::new(Integrated::<16>::new(SR, w2).expect("valid"));
    let addrs = [addr(&*m1), addr(&*m2), addr(&*m6), addr(&*m8), addr(&*m16), addr(&*m16a2)];
    let t = time_rounds(6, |i| match i {
        0 => push_all(&mut m1, &f1),
        1 => push_all(&mut m2, &f2),
        2 => push_all(&mut m6, &f6),
        3 => push_all(&mut m8, &f8),
        4 => push_all(&mut m16, &f16),
        _ => push_all(&mut m16a2, &f16a2),
    });
    let names = ["N=1 all active", "N=2 all active", "N=6 all active", "N=8 all active", "N=16 all active", "N=16, 2 active"];
    for ((name, (mn, md)), a) in names.iter().zip(&t).zip(addrs) {
        println!("PUSH|Integrated<{name}>|addr%4096 {}|addr%64 {}|min ns/frame {mn:.3}|median ns/frame {md:.3}", a % 4096, a % 64);
    }
    // Least squares over the all-active rows: ns/frame = intercept + slope * N.
    for (label, pick) in [("min", 0usize), ("median", 1)] {
        let pts: Vec<(f64, f64)> = [1.0, 2.0, 6.0, 8.0, 16.0].iter().zip(&t).map(|(&n, v)| (n, if pick == 0 { v.0 } else { v.1 })).collect();
        let k = pts.len() as f64;
        let (sx, sy) = (pts.iter().map(|p| p.0).sum::<f64>(), pts.iter().map(|p| p.1).sum::<f64>());
        let (sxx, sxy) = (pts.iter().map(|p| p.0 * p.0).sum::<f64>(), pts.iter().map(|p| p.0 * p.1).sum::<f64>());
        let slope = (k * sxy - sx * sy) / (k * sxx - sx * sx);
        let intercept = (sy - slope * sx) / k;
        let resid = pts.iter().map(|p| (p.1 - intercept - slope * p.0).abs()).fold(0.0, f64::max);
        println!("PUSH_FIT|{label}|ns/frame = {intercept:.3} + {slope:.3} * N|max residual {resid:.3}");
    }

    // ---- 3. the parts of the new meter's per-frame work.
    let raw = noise(2024, 16, dbfs(-23.0), TOTAL);
    let blocks: Vec<Planar> = (0..TOTAL / BLOCK).map(|b| raw.iter().map(|c| c[b * BLOCK..(b + 1) * BLOCK].to_vec()).collect()).collect();
    for ch in [2usize, 6, 16] {
        let mut real = Box::new(LiveLoudness::new(SR as f32, ch));
        let mut old = Box::new(Legacy::new(SR as f32, ch));
        let mut vars: Vec<Box<Variant>> = KINDS.iter().map(|&k| Variant::new(k, SR, ch)).collect();
        let n = 2 + vars.len();
        let t = time_rounds(n, |i| {
            let mut sink = 0u64;
            for b in &blocks {
                let part = &b[..ch];
                let r = match i {
                    0 => {
                        real.process(part, BLOCK);
                        real.integrated_lufs()
                    }
                    1 => {
                        old.process(part, BLOCK);
                        old.integrated_lufs()
                    }
                    k => {
                        vars[k - 2].process(part, BLOCK);
                        vars[k - 2].reading.1
                    }
                };
                sink ^= u64::from(black_box(r).map_or(0, f32::to_bits));
            }
            sink
        });
        let row = |name: &str, a: usize, (mn, md): (f64, f64)| {
            println!("PART|{ch}ch|{name}|addr%4096 {}|addr%64 {}|min ns/frame {mn:.2}|median ns/frame {md:.2}", a % 4096, a % 64)
        };
        row("LiveLoudness (shipping)", addr(&*real), t[0]);
        row("pre-#869 meter", addr(&*old), t[1]);
        for (k, v) in vars.iter().enumerate() {
            row(&format!("{:?}", v.kind), addr(&**v), t[k + 2]);
        }
    }
    // (iv) the step and (v) the cached-reading refresh, timed on their own on a populated library meter.
    let mut m = Box::new(Integrated::<16>::new(SR, w2).expect("valid"));
    push_all(&mut m, &f16a2);
    let mut v: Vec<f64> = (0..2001)
        .map(|_| {
            let t = Instant::now();
            black_box(black_box(&*m).integrated_lufs());
            t.elapsed().as_nanos() as f64
        })
        .collect();
    println!(
        "REFRESH|Integrated<16>::integrated_lufs on a populated meter (the refresh, once per gated block)|min ns {:.0}|median ns {:.0}",
        v[0..].iter().copied().fold(f64::INFINITY, f64::min),
        median(&mut v)
    );
    let mut steps: Vec<f64> = vec![];
    let frame = f16a2[0];
    for _ in 0..2001 {
        for _ in 0..4_799 {
            m.push(&frame);
        }
        let t = Instant::now();
        m.push(black_box(&frame));
        steps.push(t.elapsed().as_nanos() as f64);
    }
    println!(
        "STEP|Integrated<16>::push of the frame that completes a 100 ms step|min ns {:.0}|median ns {:.0}",
        steps.iter().copied().fold(f64::INFINITY, f64::min),
        median(&mut steps)
    );

    // Bit identity of each variant that claims it, against the shipping meter after every call.
    for kind in KINDS.into_iter().filter(|k| k.claims_bits()) {
        let (programs, bad) = bit_check(kind);
        println!("BITS|{kind:?}|programs {programs}|mismatching programs {bad}");
        assert_eq!(bad, 0, "{kind:?} claims the shipping meter's bits");
    }
}
