//! What the Texture Synth's editor reads to draw the synth (#778): the synth's wavetables and its
//! own rules for a grain's length and envelope, the grain streams the seed gate starts, the bank
//! FEEDBACK selects and the range the grains' random values take, as plain numbers.
//!
//! Every function here reads the synth's own constants or calls its own code (the wave reads and
//! the grains' differentiator, the scheduler's grain length, the grain envelope, the trigger
//! generator and the hysteresis quantizers). Nothing here is called by [`crate::Synth`]: the sound
//! does not depend on this module. The two quantizers' settings (12 banks with 0.048 of
//! hysteresis in `Synth::new`, 8 divisions with 0.075 in `TriggerGenerator::init`) are repeated
//! here; the tests check both against the synth and the trigger generator themselves.

#![forbid(unsafe_code)]

use crate::float::F;
use crate::grain::{GRAINS as POOL, GrainEnvelope, Scheduler};
use crate::stmlib::hysteresis::HysteresisQuantizer;
use crate::stmlib::random::Random;
use crate::stmlib::{extract_gate_flags, integral_fractional, semitones_to_ratio};
use crate::synth::{Differentiator, ROOT_NOTE, WavetableGrain, read_waves, wave_start};
use crate::trigger::{DIVISION_RATIOS, MAX_GRAIN_FREQUENCY, TriggerGenerator, TriggerOutput, log_one_minus_x};
use crate::wavetables::{TABLE_SIZE, WAVES_PER_BANK as PER_BANK};
use crate::{MAX_BLOCK_SIZE, SeedButton};

/// The synth's banks, `kNumBanks`.
pub const BANKS: usize = crate::wavetables::BANKS;
/// Waves per bank, `kNumWavesPerTable`.
pub const WAVES_PER_BANK: usize = PER_BANK;
/// The oscillator's root note, Hz: what MIDI 48 plays with PITCH at 0 (`kWavetableRootNote`).
pub const ROOT_HZ: f32 = ROOT_NOTE;
/// The grains the synth holds at once.
pub const GRAINS: usize = POOL;
/// The synth's rate, Hz.
pub const RATE: f32 = 48_000.0;
/// Density below this runs a regular stream; above [`RANDOM_FROM`] a random one; between them each
/// rising edge of the gate starts one grain (`TriggerGenerator::Render`).
pub const REGULAR_BELOW: f32 = 0.48;
pub const RANDOM_FROM: f32 = 0.52;

/// The longest envelope [`envelope`] renders, samples: the longest grain (4 s) and its minimum
/// attack and release, with room to spare.
const MAX_ENVELOPE: usize = 5 * 48_000;

/// One cycle of the wave grains read at wave `position` (TIME: 0 the bank's first wave, 1 its last)
/// of bank `bank` (0 to 11), in `out.len()` points: the table read as a grain reads it (the two
/// waves around the position crossfaded, each read with Hermite interpolation) and differentiated
/// by the grain's own differentiator at one cycle per `out.len()` samples, before the quality's
/// quantization and the grain's envelope. With at most 256 points (`kTableSize`) the
/// differentiator's smoothing is fully open, so the points are the wave itself; full scale is
/// about plus or minus 1.
pub fn cycle(bank: usize, position: f32, out: &mut [f32]) {
    if out.is_empty() {
        return;
    }
    // `WavetableGrain::Start` with a fractional start of 0, then `Render` without the envelope.
    let frequency = (F(1.0) / F::from_usize(out.len())).min(F(0.25));
    let (wi, wf) = integral_fractional(F(position.clamp(0.0, 1.0)) * F::from_usize(PER_BANK - 1));
    let start = wave_start(bank, usize::try_from(wi).unwrap_or(0));
    let mut phase = F::ZERO;
    let mut d = Differentiator::default();
    d.init(read_waves(start, phase, wf), 1.0 / (frequency * 131_072.0), (F::from_usize(TABLE_SIZE) * frequency).min(F(1.0)));
    for o in out.iter_mut() {
        phase += frequency;
        if phase >= 1.0 {
            phase -= 1.0;
        }
        *o = d.process(read_waves(start, phase, wf)).0;
    }
}

/// The length SIZE (0 to 1) asks of a grain, samples (`ComputeGrainDuration`: 4 seconds at both
/// ends of the travel, nine octaves shorter around a third).
fn duration(size: f32) -> F {
    let mut s = Scheduler::<WavetableGrain>::default();
    s.init(F(RATE));
    s.grain_duration(F(size.clamp(0.0, 1.0)))
}

/// The shares of a grain's envelope SHAPE (0 to 1) asks for (`GrainEnvelope::Start`): the rise
/// (attack), the hold (sustain at full level) and the fall (release), each a share of the
/// grain's length; the envelope's minimum attack and release lengthen a very short grain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shares {
    pub rise: f32,
    pub hold: f32,
    pub fall: f32,
}

/// The envelope shares SHAPE `shape` (0 to 1) asks for: below a third a hold that shrinks from the
/// whole grain to nothing, then a fall; from a third a rise that grows to the whole grain (a
/// square at 0, a decay at a third, a bell at two thirds, a reversed decay at 1).
pub fn shares(shape: f32) -> Shares {
    let shape = F(shape.clamp(0.0, 1.0));
    // `GrainEnvelope::start`'s own arithmetic.
    let sustain = (1.0 - 3.0 * shape).max(F::ZERO);
    let mut s = (shape - 0.333_333_33) * 1.5;
    if s < 0.0 {
        s = F::ZERO;
    } else if s < 0.5 {
        s = s * s * s * 4.0;
    }
    let attack = s;
    let release = (1.0 - attack) * (1.0 - sustain);
    Shares { rise: attack.0, hold: sustain.0, fall: release.0 }
}

/// One grain's envelope at SIZE `size` and SHAPE `shape`, as the synth's grain envelope renders it
/// at 48 kHz from a fractional start of 0, in `out.len()` columns over the whole envelope (n
/// samples): column c holds the highest of the samples from c·n/columns up to (c + 1)·n/columns,
/// each rounded down, so each sample falls in exactly one column; when there are more columns than
/// samples, an empty column repeats the sample at its start. Returns the envelope's
/// length in seconds: how long the grain sounds (the grain plays until its envelope ends).
pub fn envelope(size: f32, shape: f32, out: &mut [f32]) -> f32 {
    let mut e = GrainEnvelope::default();
    e.init(F(RATE));
    e.start(duration(size), F(shape.clamp(0.0, 1.0)), F::ZERO);
    let mut samples = Vec::new();
    while !e.done() && samples.len() < MAX_ENVELOPE {
        samples.push(e.render().0);
    }
    let n = samples.len();
    let cols = out.len();
    for (c, o) in out.iter_mut().enumerate() {
        let lo = c * n / cols.max(1);
        let hi = ((c + 1) * n / cols.max(1)).max(lo + 1).min(n);
        *o = samples.get(lo..hi).map_or(0.0, |s| s.iter().copied().fold(0.0, f32::max));
    }
    n as f32 / RATE
}

/// How long a grain at SIZE `size` and SHAPE `shape` sounds, seconds ([`envelope`]'s length).
pub fn grain_seconds(size: f32, shape: f32) -> f32 {
    let mut e = GrainEnvelope::default();
    e.init(F(RATE));
    e.start(duration(size), F(shape.clamp(0.0, 1.0)), F::ZERO);
    let mut n = 0usize;
    while !e.done() && n < MAX_ENVELOPE {
        e.render();
        n += 1;
    }
    n as f32 / RATE
}

/// What the seed gate does at a DENSITY, with the seed latched or not (`TriggerGenerator::Render`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stream {
    /// A regular stream while the gate is high, the first grain as it rises: grains per second.
    Regular { per_second: f32 },
    /// Each rise of the gate starts one grain.
    OnePerNote,
    /// Grains at random while the gate is high, the first as it rises: grains per second on
    /// average.
    Random { per_second: f32 },
    /// Latched: the gate's rises are a clock and every nth starts a grain. On a boundary between
    /// two divisions the quantizer's history decides: `from_below` (a fresh generator comes from
    /// below) or `from_above`; the two are equal away from a boundary.
    EveryNth { from_below: u32, from_above: u32 },
    /// Latched, at the center: no grain starts.
    NoGrains,
    /// Latched, right of the center: each rise starts a grain with this probability (1: every one).
    Chance { probability: f32 },
}

/// The candidates a 0-to-1 `value` quantizes to (`HysteresisQuantizer2`, not symmetric): coming
/// from below (a fresh quantizer starts at 0) and from above.
fn candidates(steps: i32, hysteresis: f32, value: F) -> (usize, usize) {
    let mut below = HysteresisQuantizer::default();
    below.init(steps, F(hysteresis), false);
    let mut above = below;
    above.process(F(1.0));
    let take = |q: &mut HysteresisQuantizer| usize::try_from(q.process(value)).unwrap_or(0);
    (take(&mut below), take(&mut above))
}

/// The banks FEEDBACK `value` (0 to 1) selects: coming from below and from above (equal away from a
/// boundary). A fresh synth, and one just reset, comes from below.
pub fn banks(value: f32) -> (usize, usize) {
    candidates(i32::try_from(BANKS).unwrap_or(12), 0.048, F(value.clamp(0.0, 1.0)))
}

/// The mean of a random stream's interval factor: the trigger generator draws each interval as
/// `-LogOneMinusX(0.1 + 0.9 u)` periods (u uniform in 0 to 1), its series for `-ln(1 - x)`.
fn mean_interval() -> f32 {
    static MEAN: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *MEAN.get_or_init(|| {
        const N: usize = 4096;
        let sum: f32 = (0..N).map(|i| (-log_one_minus_x(F(0.1) + F(0.9) * F((i as f32 + 0.5) / N as f32))).0).sum();
        sum / N as f32
    })
}

/// What the gate does at DENSITY `density` (0 to 1), latched or not.
pub fn stream(density: f32, latched: bool) -> Stream {
    let d = F(density.clamp(0.0, 1.0));
    if latched {
        if d < REGULAR_BELOW {
            let (below, above) = candidates(8, 0.075, d * 2.15);
            let ratio = |k: usize| u32::try_from(DIVISION_RATIOS[k.min(7)]).unwrap_or(1);
            return Stream::EveryNth { from_below: ratio(below), from_above: ratio(above) };
        }
        let root = ((d - RANDOM_FROM) * 2.15).max(F::ZERO);
        let p = root * root;
        return if p > 0.0 { Stream::Chance { probability: p.0.min(1.0) } } else { Stream::NoGrains };
    }
    if d < REGULAR_BELOW {
        Stream::Regular { per_second: (semitones_to_ratio(-d * 192.0) * MAX_GRAIN_FREQUENCY).0 }
    } else if d > RANDOM_FROM {
        let base = (semitones_to_ratio(-(1.0 - d) * 192.0) * (0.5 * MAX_GRAIN_FREQUENCY)).0;
        Stream::Random { per_second: base / mean_interval() }
    } else {
        Stream::OnePerNote
    }
}

/// Renders the trigger generator from power-on over `gate` (one gate flag per frame) at
/// `density`: the frames where a grain starts, appended to `out`.
fn triggers(density: f32, button: SeedButton, gate: impl Iterator<Item = bool>, out: &mut Vec<u32>) {
    let mut g = TriggerGenerator::default();
    g.init(F(RATE));
    let mut rng = Random::default();
    let mut flags = 0u8;
    let mut block = [0u8; MAX_BLOCK_SIZE];
    let mut len = 0usize;
    let mut frame = 0u32;
    let run = |block: &[u8], frame: u32, g: &mut TriggerGenerator, rng: &mut Random, out: &mut Vec<u32>| {
        let mut o = [TriggerOutput::default(); MAX_BLOCK_SIZE];
        g.render(rng, button, Some(block), F(density.clamp(0.0, 1.0)), F::ZERO, F::ZERO, &mut o[..block.len()]);
        for (k, t) in o[..block.len()].iter().enumerate() {
            if t.trigger {
                out.push(frame + u32::try_from(k).unwrap_or(0));
            }
        }
    };
    for high in gate {
        flags = extract_gate_flags(flags, high);
        block[len] = flags;
        len += 1;
        if len == 12 {
            run(&block[..len], frame, &mut g, &mut rng, out);
            frame += 12;
            len = 0;
        }
    }
    if len > 0 {
        run(&block[..len], frame, &mut g, &mut rng, out);
    }
}

/// The frames, within `frames` frames at 48 kHz, where grains start while the gate is held from
/// frame 0 (a key held, the seed not latched), from a power-on trigger generator. A random stream
/// is one draw of the generator from its power-on seed.
pub fn held_onsets(density: f32, frames: usize, out: &mut Vec<u32>) {
    triggers(density, SeedButton::Off, std::iter::repeat_n(true, frames), out);
}

/// The notes (0-based) of `notes` notes played with the seed latched that start a grain, from a
/// power-on trigger generator: a note every `spacing` frames, held for half of it. A chance is one
/// draw of the generator from its power-on seed.
pub fn latched_notes(density: f32, notes: usize, spacing: usize, out: &mut Vec<u32>) {
    let spacing = spacing.max(2);
    let gate = (0..notes * spacing).map(|i| i % spacing < spacing / 2);
    let mut frames = Vec::new();
    triggers(density, SeedButton::Locked, gate, &mut frames);
    out.extend(frames.into_iter().map(|f| f / u32::try_from(spacing).unwrap_or(1)));
}

/// The range (low, high, within 0 to 1) a grain's TIME, SIZE or SHAPE takes, as the grain draws
/// it (`RandomizedParameter::value`), at knob `base` (0 to 1) with Random `amount` (-1 to 1):
/// right of center an even window as wide as the amount that holds the knob; left of center a
/// random part, up to three times the amount, of the way to a random value; the knob alone at 0.
pub fn spread(base: f32, amount: f32) -> (f32, f32) {
    let b = base.clamp(0.0, 1.0);
    let a = amount.clamp(-1.0, 1.0);
    if a > 0.0 {
        (b * (1.0 - a), b * (1.0 - a) + a)
    } else if a < 0.0 {
        let m = (3.0 * -a).min(1.0);
        (b * (1.0 - m), b + (1.0 - b) * m)
    } else {
        (b, b)
    }
}

/// How far a grain's pitch reaches from the knob with Random `amount` (-1 to 1), semitones either
/// way: 24 times the amount right of center (an even spread), up to 24 times three times the amount
/// left of center.
pub fn pitch_spread(amount: f32) -> f32 {
    let a = amount.clamp(-1.0, 1.0);
    if a >= 0.0 { 24.0 * a } else { 24.0 * (3.0 * -a).min(1.0) }
}
