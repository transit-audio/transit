//! The editor's view of the synth (`view.rs`) against hand-written expectations and against the
//! synth's own parts run directly: the bank the synth plays, the grains' random draws, the grain
//! envelope rendered sample by sample, the trigger generator's streams and the raw wavetable.

use crate::float::F;
use crate::grain::GrainEnvelope;
use crate::randomized::Parameter;
use crate::stmlib::extract_gate_flags;
use crate::stmlib::random::Random;
use crate::trigger::{TriggerGenerator, TriggerOutput};
use crate::view::{self, Stream};
use crate::wavetables::{WAVE_STRIDE, WAVES};
use crate::{Controls, SeedButton, Synth, SynthResolution};

/// The bank a synth plays after `values` (FEEDBACK) in turn, each held for 2400 frames (a bank
/// change crossfades over 1200 and switches halfway).
fn playing_bank(values: &[f32]) -> usize {
    let mut s = Synth::new();
    let mut out = vec![[0.0f32; 2]; 2400];
    let freeze = vec![false; 2400];
    for &v in values {
        let c = Controls { feedback: v, ..Controls::default() };
        s.render(&c, SynthResolution::Bits16, &freeze, None, &mut out);
    }
    s.playing_bank()
}

#[test]
fn the_bank_readout_is_the_bank_the_synth_plays() {
    // Hand-written: (FEEDBACK, bank from below, bank from above), 0-based. 25% (the parameter's
    // default) sits on the line between banks 3 and 4 (1-based); a center (k + 0.5) / 12 is one bank.
    let table: [(f32, usize, usize); 9] = [
        (0.0, 0, 0),
        (0.25, 2, 3),
        (2.5 / 12.0, 2, 2),
        (3.5 / 12.0, 3, 3),
        (1.0 / 12.0, 0, 1),
        (0.5, 5, 6),
        (11.0 / 12.0, 10, 11),
        (11.5 / 12.0, 11, 11),
        (1.0, 11, 11),
    ];
    for (v, below, above) in table {
        assert_eq!(view::banks(v), (below, above), "at {v}");
    }
    // Against the synth itself: a fresh synth comes from below, one that played the last bank from
    // above, at every boundary and around it, and at every center.
    let mut values = Vec::new();
    for k in 1..12 {
        for off in [-0.006, -0.0045, -0.0035, -0.001, 0.0, 0.001, 0.0035, 0.0045, 0.006] {
            values.push(k as f32 / 12.0 + off);
        }
    }
    values.extend((0..12).map(|k| (k as f32 + 0.5) / 12.0));
    values.push(0.25);
    for v in values {
        let (below, above) = view::banks(v);
        assert_eq!(playing_bank(&[v]), below, "a fresh synth at {v}");
        assert_eq!(playing_bank(&[1.0, v]), above, "after the last bank, at {v}");
    }
    // Negative control: the two directions differ on the default's line.
    assert_ne!(playing_bank(&[0.25]), playing_bank(&[1.0, 0.25]));
}

#[test]
fn the_spread_is_the_range_the_grains_draw() {
    // Hand-written: (knob, Random, low, high).
    let table: [(f32, f32, f32, f32); 7] = [
        (0.4, 0.3, 0.28, 0.58),
        (0.5, -0.4, 0.0, 1.0),
        (0.5, -0.1, 0.35, 0.65),
        (0.6, -0.2, 0.24, 0.84),
        (0.8, 0.0, 0.8, 0.8),
        (0.2, 1.0, 0.0, 1.0),
        (0.75, 0.5, 0.375, 0.875),
    ];
    for (base, amount, lo, hi) in table {
        let (l, h) = view::spread(base, amount);
        assert!((l - lo).abs() < 1e-6 && (h - hi).abs() < 1e-6, "{base} {amount}: {l} {h}");
        // The synth's own per-grain draw stays inside and reaches both ends.
        let mut rng = Random::new(5);
        let p = Parameter { base, attenuverter: amount, cv: 0.0, has_cv: false };
        let draws: Vec<f32> = (0..20_000).map(|_| p.value(&mut rng).0).collect();
        let (min, max) = draws.iter().fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)));
        assert!(min >= lo - 1e-6 && max <= hi + 1e-6, "{base} {amount}: draws {min}..{max} outside {lo}..{hi}");
        assert!(min <= lo + 0.01 && max >= hi - 0.01, "{base} {amount}: draws {min}..{max} do not reach {lo}..{hi}");
    }
    // Pitch: (Random, semitones either way).
    for (amount, st) in [(0.1, 2.4), (1.0, 24.0), (-0.1, 7.2), (-0.4, 24.0), (0.0, 0.0)] {
        assert!((view::pitch_spread(amount) - st).abs() < 1e-5, "{amount}");
        let mut rng = Random::new(9);
        let p = Parameter { base: 0.0, attenuverter: amount, cv: 0.0, has_cv: false };
        let draws: Vec<f32> = (0..20_000).map(|_| p.value_with(&mut rng, None, 0, F(24.0), false).0).collect();
        let reach = draws.iter().fold(0.0f32, |a, v| a.max(v.abs()));
        assert!(reach <= st + 1e-4 && reach >= st - 0.1, "{amount}: reach {reach} for {st}");
    }
    // Negative control: a positive amount is not the negative one's range.
    assert_ne!(view::spread(0.5, 0.1), view::spread(0.5, -0.1));
}

/// The synth's grain envelope at SIZE length `samples` and `shape`, every sample.
fn rendered(samples: f32, shape: f32) -> Vec<f32> {
    let mut e = GrainEnvelope::default();
    e.init(F(48_000.0));
    e.start(F(samples), F(shape), F::ZERO);
    let mut v = Vec::new();
    while !e.done() {
        v.push(e.render().0);
    }
    v
}

#[test]
fn grain_lengths_and_shares_are_the_envelopes() {
    // Hand-written grain lengths at Shape 60% (a 26% rise, a 2-sample hold, a 74% fall): 4 s at
    // both ends, the mockup's 949 ms and 53.4 ms, the help's "about a third of a second" at 75%; at
    // a third Size asks for 7.81 ms (375 samples), but the fall's 10 ms minimum (480 samples)
    // makes it 96 + 2 + 480 samples, 12.04 ms.
    for (size, ms) in [(0.0, 4000.0), (1.0 / 3.0, 12.042), (0.55, 53.40), (0.75, 363.8), (0.85, 949.4), (1.0, 4000.0)] {
        let got = view::grain_seconds(size, 0.6) * 1000.0;
        assert!((got - ms).abs() <= ms * 0.002 + 0.07, "Size {size}: {got} ms for {ms}");
    }
    // Below a third the grain lengthens again (no reversed playback).
    assert!(view::grain_seconds(0.1, 0.6) > view::grain_seconds(0.3, 0.6));
    // The shortest grains (Size around a third) sound about 10 to 20 ms, by Shape: a square's
    // 4 ms rise (0.5 ms times 1 + 3) and 10 ms fall around its 7.8 ms hold, a decay's 10 ms fall,
    // a reversed decay's 7.8 ms rise and 10 ms fall.
    for (shape, ms) in [(0.0, 19.81), (1.0 / 3.0, 10.54), (1.0, 17.85)] {
        let got = view::grain_seconds(1.0 / 3.0, shape) * 1000.0;
        assert!((got - ms).abs() < 0.05, "Shape {shape}: {got} ms for {ms}");
    }
    // Hand-written shares.
    for (shape, rise, hold, fall) in [
        (0.0, 0.0, 1.0, 0.0),
        (0.15, 0.0, 0.55, 0.45),
        (1.0 / 3.0, 0.0, 0.0, 1.0),
        (0.6, 0.256, 0.0, 0.744),
        (2.0 / 3.0, 0.5, 0.0, 0.5),
        (1.0, 1.0, 0.0, 0.0),
    ] {
        let s = view::shares(shape);
        assert!((s.rise - rise).abs() < 1e-4 && (s.hold - hold).abs() < 1e-4 && (s.fall - fall).abs() < 1e-4, "Shape {shape}: {s:?}");
    }
    // Against the envelope rendered sample by sample over a 100 ms grain (4800 samples: short enough
    // that the stages' phase, accumulated in f32, ends within a sample of its exact length, long
    // enough that only the shortest rises and falls meet their minimums): the hold is the run of
    // samples at exactly full level, the rise ends at the peak, and the length is the three stages
    // with the envelope's minimums (a rise of 0.5 ms times 1 + 3 holds, a hold of 2 samples, a
    // fall of 10 ms).
    let d = 4800.0f32;
    for shape in [0.0, 0.1, 0.2, 0.3, 0.5, 0.6, 0.7, 0.9, 1.0] {
        let v = rendered(d, shape);
        let s = view::shares(shape);
        let hold = v.iter().filter(|x| **x == 1.0).count() as f32;
        let peak = v.iter().enumerate().fold((0, 0.0f32), |b, (i, x)| if *x > b.1 { (i, *x) } else { b }).0 as f32;
        let rise = (d * s.rise).max(24.0 * (1.0 + 3.0 * s.hold));
        if s.hold > 0.0 {
            assert!((hold - d * s.hold).abs() <= 3.0, "Shape {shape}: hold {hold} samples for {}", d * s.hold);
        } else {
            assert!((peak - rise).abs() <= 3.0, "Shape {shape}: peak at {peak} for a rise of {rise}");
        }
        let len = rise + (d * s.hold).max(2.0) + (d * s.fall).max(480.0);
        assert!((v.len() as f32 - len).abs() <= 3.0, "Shape {shape}: {} samples for {len}", v.len());
    }
}

#[test]
fn the_envelope_columns_hold_each_span_extreme() {
    let (size, shape) = (0.6, 0.6);
    let mut probe = [0.0f32; 1];
    let seconds = view::envelope(size, shape, &mut probe);
    let n = (seconds * 48_000.0).round() as usize;
    let mut e = GrainEnvelope::default();
    e.init(F(48_000.0));
    let mut s = crate::grain::Scheduler::<crate::synth::WavetableGrain>::default();
    s.init(F(48_000.0));
    e.start(s.grain_duration(F(size)), F(shape), F::ZERO);
    let mut samples = Vec::new();
    while !e.done() {
        samples.push(e.render().0);
    }
    assert_eq!(samples.len(), n);
    assert!((probe[0] - 1.0).abs() < 1e-3, "one column holds the peak: {}", probe[0]);
    for cols in [1usize, 7, 300, n - 1, n, n + 5, 3 * n] {
        let mut got = vec![0.0f32; cols];
        view::envelope(size, shape, &mut got);
        // Reference: sample i belongs to the last column whose start (c·n/cols, rounded down) is at
        // or before it; an empty column repeats the sample at its start.
        let mut best: Vec<Option<f32>> = vec![None; cols];
        let mut c = 0;
        for (i, v) in samples.iter().enumerate() {
            while c + 1 < cols && (c + 1) * n / cols <= i {
                c += 1;
            }
            best[c] = Some(best[c].map_or(*v, |b| b.max(*v)));
        }
        for (c, g) in got.iter().enumerate() {
            let want = best[c].unwrap_or(samples[c * n / cols]);
            assert_eq!(*g, want, "{cols} columns, column {c}");
        }
    }
}

/// Runs a trigger generator over notes with the seed latched at `densities` in turn (each over
/// `notes` notes, one every 4800 frames held for half): the notes of the last run that start a
/// grain.
fn latched_run(densities: &[f32], notes: usize) -> Vec<usize> {
    let mut g = TriggerGenerator::default();
    g.init(F(48_000.0));
    let mut rng = Random::default();
    let mut flags = 0u8;
    let mut hits = Vec::new();
    for (run, &d) in densities.iter().enumerate() {
        hits.clear();
        for frame in 0..notes * 4800 {
            flags = extract_gate_flags(flags, frame % 4800 < 2400);
            let mut o = [TriggerOutput::default()];
            g.render(&mut rng, SeedButton::Locked, Some(&[flags]), F(d), F::ZERO, F::ZERO, &mut o);
            if o[0].trigger && run == densities.len() - 1 {
                hits.push(frame / 4800);
            }
        }
    }
    hits
}

#[test]
fn the_streams_are_what_the_trigger_generator_does() {
    let close = |a: f32, b: f32, tol: f32| (a - b).abs() <= tol * b;
    // Hand-written.
    let regular = |d: f32| match view::stream(d, false) {
        Stream::Regular { per_second } => per_second,
        s => panic!("{d}: {s:?}"),
    };
    assert!(close(regular(0.2), 14.234, 0.002), "{}", regular(0.2));
    assert!(close(regular(0.0), 130.81, 0.002));
    for d in [0.48, 0.5, 0.52] {
        assert_eq!(view::stream(d, false), Stream::OnePerNote, "{d}");
    }
    let random = |d: f32| match view::stream(d, false) {
        Stream::Random { per_second } => per_second,
        s => panic!("{d}: {s:?}"),
    };
    // Half the top rate over the mean interval factor (0.883 periods: the series' mean over
    // 0.1..1).
    assert!(close(random(1.0), 74.06, 0.003), "{}", random(1.0));
    assert!(close(random(0.8), 8.059, 0.003), "{}", random(0.8));
    assert_eq!(view::stream(0.28, true), Stream::EveryNth { from_below: 6, from_above: 6 });
    assert_eq!(view::stream(0.0, true), Stream::EveryNth { from_below: 1, from_above: 1 });
    assert_eq!(view::stream(3.0 / 17.2, true), Stream::EveryNth { from_below: 3, from_above: 4 });
    assert_eq!(view::stream(0.5, true), Stream::NoGrains);
    match view::stream(0.7, true) {
        Stream::Chance { probability } => assert!(close(probability, 0.1498, 0.002), "{probability}"),
        s => panic!("{s:?}"),
    }
    assert_eq!(view::stream(1.0, true), Stream::Chance { probability: 1.0 });

    // Against the trigger generator itself. A regular stream: one grain at the rise, then one
    // every period.
    let mut on = Vec::new();
    view::held_onsets(0.2, 60 * 48_000, &mut on);
    assert_eq!(on[0], 0, "the first grain at the rise");
    assert!((on.len() as f32 - 1.0 - 60.0 * regular(0.2)).abs() <= 1.0, "{} grains in 60 s", on.len());
    // One grain per rise.
    on.clear();
    view::held_onsets(0.5, 2 * 48_000, &mut on);
    assert_eq!(on, [0]);
    // A random stream's mean (renewal: grains over time; the statistical error of 22 000 and 2 400
    // intervals is about 0.4% and 1.2%).
    for (d, seconds, tol) in [(1.0, 300usize, 0.02), (0.8, 300, 0.05)] {
        on.clear();
        view::held_onsets(d, seconds * 48_000, &mut on);
        let rate = on.len() as f32 / seconds as f32;
        assert!(close(rate, random(d), tol), "{d}: {rate} per second for {}", random(d));
    }
    // Latched: every nth note from a fresh generator (from below) and after the largest division
    // (from above); none at the center; a chance per note; every note at the top.
    for d in [0.0, 0.1, 0.28, 0.4, 3.0 / 17.2, 3.0 / 17.2 + 0.003, 3.0 / 17.2 - 0.003] {
        let Stream::EveryNth { from_below, from_above } = view::stream(d, true) else { panic!("{d}") };
        let every = |n: u32| (0..48).filter(|k| k % n as usize == 0).collect::<Vec<_>>();
        assert_eq!(latched_run(&[d], 48), every(from_below), "{d} from below");
        assert_eq!(latched_run(&[0.47, d], 48), every(from_above), "{d} from above");
        let mut notes = Vec::new();
        view::latched_notes(d, 48, 4800, &mut notes);
        assert_eq!(notes, every(from_below).iter().map(|&k| k as u32).collect::<Vec<_>>(), "{d} through the view");
    }
    assert!(latched_run(&[0.5], 100).is_empty(), "no grain at the center");
    let hits = latched_run(&[0.7], 2000).len() as f32 / 2000.0;
    assert!((hits - 0.1498).abs() < 0.03, "a chance of {hits} per note");
    assert_eq!(latched_run(&[1.0], 48).len(), 48, "every note");
    // Negative control: the latched stream is not the free one.
    assert_ne!(view::stream(0.3, true), view::stream(0.3, false));
}

#[test]
fn a_cycle_is_the_wave_as_a_grain_reads_it() {
    // Reference from the raw table: at a wave's own position and 256 points each point is the
    // stored integrated wave's step from one sample to the next, scaled by the differentiator's
    // 1 / (frequency * 131072) = 1 / 512 (the table read at sample i is `WAVES[start + i + 1]`).
    for (bank, wave) in [(0usize, 0usize), (2, 6), (6, 9), (11, 15)] {
        let position = wave as f32 / 15.0;
        let start = (bank * 16 + wave) * WAVE_STRIDE;
        let at = |i: usize| f32::from(WAVES[start + (i % 256) + 1]);
        let mut got = [0.0f32; 256];
        view::cycle(bank, position, &mut got);
        for (k, g) in got.iter().enumerate() {
            let want = (at(k + 1) - at(k)) / 512.0;
            assert!((g - want).abs() < 1e-4, "bank {bank} wave {wave} point {k}: {g} for {want}");
        }
        assert!(got.iter().any(|v| v.abs() > 0.01), "bank {bank} wave {wave} is not silent");
    }
    // Negative control: another bank is another wave.
    let (mut a, mut b) = ([0.0f32; 128], [0.0f32; 128]);
    view::cycle(2, 0.4, &mut a);
    view::cycle(3, 0.4, &mut b);
    assert_ne!(a, b);
}
