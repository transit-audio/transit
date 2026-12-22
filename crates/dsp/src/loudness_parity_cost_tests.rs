//! Cost report (a measurement, not an assertion): per-frame cost of the shipping [`LiveLoudness`] against the
//! frozen pre-#869 meter ([`Legacy`]), the K weighting alone, and the library meter alone on pre-weighted frames,
//! plus the cost of construction, reset and a layout change. Ignored by default; asserts nothing about time.
//!
//! Run: `cargo test --release -p transit-dsp --lib loudness_cost_report -- --ignored --nocapture --test-threads=1`
//!
//! Every pass feeds the same 4 s of noise (192,000 frames at 48 kHz) in blocks of 128 or 512 frames and reads
//! `integrated_lufs()` once per block, as the monitor path does. Meters are boxed and warmed up with a populated
//! history, and the cases are measured in alternating rounds (order reversed on odd rounds). Test only.

use super::*;
use crate::biquad::Biquad;
use crate::meter::k_weighting;
use std::hint::black_box;
use std::time::Instant;
use transit_audio_loudness::Integrated;

const SR: u32 = 48_000;
const TOTAL: usize = SR as usize * 4;
const ROUNDS: usize = 11;
const BLOCKS: [usize; 2] = [128, 512];

trait Runner {
    fn name(&self) -> String;
    /// Feeds `TOTAL` frames in blocks of `block`; returns a checksum so nothing is optimized away.
    fn pass(&mut self, block: usize) -> u64;
}

fn blocks_of(raw: &Planar, ch: usize, block: usize) -> Vec<Planar> {
    (0..TOTAL / block).map(|b| raw[..ch].iter().map(|c| c[b * block..(b + 1) * block].to_vec()).collect()).collect()
}

fn pct(ns_per_frame: f64) -> f64 {
    ns_per_frame * f64::from(SR) / 1e9 * 100.0
}

/// A whole meter fed planar blocks: the shipping one or the frozen one.
struct Whole<M> {
    name: String,
    m: Box<M>,
    feed: fn(&mut M, &[Vec<f32>], usize),
    read: fn(&M) -> Option<f32>,
    b: [Vec<Planar>; 2],
}

impl<M> Whole<M> {
    fn new(name: String, m: Box<M>, feed: fn(&mut M, &[Vec<f32>], usize), read: fn(&M) -> Option<f32>, raw: &Planar, ch: usize) -> Self {
        let mut s = Self { name, m, feed, read, b: [blocks_of(raw, ch, 128), blocks_of(raw, ch, 512)] };
        s.pass(512); // populate the history
        s
    }
}

impl<M> Runner for Whole<M> {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn pass(&mut self, block: usize) -> u64 {
        let set = if block == 128 { &self.b[0] } else { &self.b[1] };
        let mut sink = 0u64;
        for blk in set {
            (self.feed)(&mut self.m, blk, block);
            sink ^= u64::from(black_box((self.read)(&self.m)).map_or(0, f32::to_bits));
        }
        sink
    }
}

/// K weighting only: the filter pair and the f64 square accumulate per active channel, no gating.
struct KOnly {
    ch: usize,
    filt: Vec<[Biquad; 2]>,
    raw: Planar,
    acc: Box<[f64; 16]>,
}

impl Runner for KOnly {
    fn name(&self) -> String {
        format!("K weighting only (filter + f64 square accumulate) {}ch", self.ch)
    }
    fn pass(&mut self, block: usize) -> u64 {
        let mut p = 0;
        while p < TOTAL {
            for i in p..p + block {
                for c in 0..self.ch {
                    let x = self.raw[c][i];
                    let x = if x.is_finite() { x } else { 0.0 };
                    let [f1, f2] = &mut self.filt[c];
                    let y = f2.process_sample(f1.process_sample(x));
                    self.acc[c] += f64::from(y) * f64::from(y);
                }
            }
            p += block;
            self.acc.fill(0.0);
        }
        black_box(self.acc[0]).to_bits()
    }
}

/// The library alone on pre-weighted frames (`Integrated<16>`, `active` lanes weighted). Read per block: with
/// `cached` false, a full histogram walk every block (an uncached reader); with `cached` true, the same cached
/// read `LiveLoudness` does (recomputed only when the gated count changed), so the row is the push cost.
struct LibPre {
    active: usize,
    m: Box<Integrated<16>>,
    frames: Vec<[f32; 16]>,
    cached: bool,
    cache: (u64, Option<f32>),
}

impl LibPre {
    fn new(raw: &Planar, active: usize, cached: bool) -> Self {
        let [c1, c2] = k_weighting(SR as f32);
        let mut filt: Vec<[Biquad; 2]> = (0..active).map(|_| [Biquad::new(c1), Biquad::new(c2)]).collect();
        let frames: Vec<[f32; 16]> = (0..TOTAL)
            .map(|i| {
                let mut fr = [0.0f32; 16];
                for (c, f) in filt.iter_mut().enumerate() {
                    let [f1, f2] = f;
                    fr[c] = f2.process_sample(f1.process_sample(raw[c][i]));
                }
                fr
            })
            .collect();
        let mut w = [0.0f32; 16];
        w[..active].fill(1.0);
        let mut m = Box::new(Integrated::<16>::new(SR, w).expect("valid"));
        for f in &frames {
            m.push(f);
        }
        Self { active, m, frames, cached, cache: (0, None) }
    }
}

impl Runner for LibPre {
    fn name(&self) -> String {
        let read = if self.cached { "cached read per block (push-only control)" } else { "uncached read per block" };
        format!("library Integrated<16> alone, pre-weighted, {} active, {read}", self.active)
    }
    fn pass(&mut self, block: usize) -> u64 {
        let mut sink = 0u64;
        for chunk in self.frames.chunks(block) {
            for f in chunk {
                self.m.push(f);
            }
            let read = if self.cached {
                let count = self.m.gated_blocks();
                if count != self.cache.0 {
                    self.cache = (count, self.m.integrated_lufs());
                }
                self.cache.1
            } else {
                self.m.integrated_lufs()
            };
            sink ^= u64::from(black_box(read).map_or(0, f32::to_bits));
        }
        sink
    }
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// Times `op` on `t` 201 times, each after `prepare` (not timed); prints min, median and max ns.
fn op_cost<T>(name: &str, t: &mut T, mut prepare: impl FnMut(&mut T), mut op: impl FnMut(&mut T)) {
    let mut v: Vec<f64> = (0..201)
        .map(|_| {
            prepare(t);
            let start = Instant::now();
            op(t);
            black_box(&*t);
            start.elapsed().as_nanos() as f64
        })
        .collect();
    let (min, max) = (v.iter().copied().fold(f64::INFINITY, f64::min), v.iter().copied().fold(0.0, f64::max));
    println!("COST_OP|{name}|min ns {min:.0}|median ns {:.0}|max ns {max:.0}", median(&mut v));
}

#[test]
#[ignore = "measurement, run on demand with --release --nocapture"]
fn loudness_cost_report() {
    let raw = noise(2024, 16, dbfs(-23.0), TOTAL);
    let mut cases: Vec<Box<dyn Runner>> = vec![];
    for ch in [2usize, 6, 16] {
        let live = Box::new(LiveLoudness::new(SR as f32, ch));
        cases.push(Box::new(Whole::new(
            format!("LiveLoudness (library) {ch}ch"),
            live,
            LiveLoudness::process,
            LiveLoudness::integrated_lufs,
            &raw,
            ch,
        )));
        let old = Box::new(Legacy::new(SR as f32, ch));
        cases.push(Box::new(Whole::new(format!("pre-#869 meter {ch}ch"), old, Legacy::process, Legacy::integrated_lufs, &raw, ch)));
        let [c1, c2] = k_weighting(SR as f32);
        let filt = (0..ch).map(|_| [Biquad::new(c1), Biquad::new(c2)]).collect();
        cases.push(Box::new(KOnly { ch, filt, raw: raw[..ch].to_vec(), acc: Box::new([0.0; 16]) }));
        cases.push(Box::new(LibPre::new(&raw, ch, false)));
        cases.push(Box::new(LibPre::new(&raw, ch, true)));
    }
    let mut sink = 0u64;
    for c in &mut cases {
        for b in BLOCKS {
            sink ^= c.pass(b); // warm-up
        }
    }
    let mut samples: Vec<Vec<Vec<f64>>> = vec![vec![vec![]; BLOCKS.len()]; cases.len()];
    for round in 0..ROUNDS {
        let order: Vec<usize> = if round % 2 == 0 { (0..cases.len()).collect() } else { (0..cases.len()).rev().collect() };
        for i in order {
            for (bi, &b) in BLOCKS.iter().enumerate() {
                let t = Instant::now();
                sink ^= black_box(cases[i].pass(b));
                samples[i][bi].push(t.elapsed().as_nanos() as f64 / TOTAL as f64);
            }
        }
    }
    println!("COST|checksum {sink:#x}|rounds {ROUNDS}|frames per pass {TOTAL}|48 kHz|percent is of real time (one frame period)");
    println!("COST|case|block|min ns/frame|median ns/frame|max ns/frame|min %|median %");
    for (i, c) in cases.iter().enumerate() {
        for (bi, &b) in BLOCKS.iter().enumerate() {
            let s = &mut samples[i][bi];
            let (min, max) = (s.iter().copied().fold(f64::INFINITY, f64::min), s.iter().copied().fold(0.0, f64::max));
            let med = median(s);
            println!("COST|{}|{b}|{min:.2}|{med:.2}|{max:.2}|{:.4}|{:.4}", c.name(), pct(min), pct(med));
        }
    }

    let blocks = blocks_of(&raw, 2, 512);
    let mut live = Box::new(LiveLoudness::new(SR as f32, 2));
    let mut old = Box::new(Legacy::new(SR as f32, 2));
    let fill_live = |m: &mut Box<LiveLoudness>| {
        m.set_channels(2);
        blocks.iter().take(40).for_each(|b| m.process(b, 512));
    };
    let fill_old = |m: &mut Box<Legacy>| {
        m.set_channels(2);
        blocks.iter().take(40).for_each(|b| m.process(b, 512));
    };
    op_cost("LiveLoudness::reset, populated", &mut live, fill_live, |m| m.reset());
    op_cost("pre-#869 reset, populated", &mut old, fill_old, |m| m.reset());
    op_cost("LiveLoudness::set_channels 2 to 6, populated", &mut live, fill_live, |m| m.set_channels(6));
    op_cost("pre-#869 set_channels 2 to 6, populated", &mut old, fill_old, |m| m.set_channels(6));
    op_cost("LiveLoudness::set_channels same count", &mut live, fill_live, |m| m.set_channels(2));
    op_cost("LiveLoudness::integrated_lufs", &mut live, fill_live, |m| {
        black_box(m.integrated_lufs());
    });
    op_cost("LiveLoudness::new (boxed) + drop", &mut (), |_| {}, |_| drop(black_box(Box::new(LiveLoudness::new(SR as f32, black_box(2))))));
    op_cost("pre-#869 new (boxed) + drop", &mut (), |_| {}, |_| drop(black_box(Box::new(Legacy::new(SR as f32, black_box(2))))));
}
