//! The seam of #780 (ADR 0033 amendment 2026-12-07, decision 1): `render_voices` then `mix_voices`
//! with nothing between them render what `process` renders, bit for bit, for all six models at
//! polyphony 1 to 4 over strum scripts. `process` delegates to the same two halves, so this is API
//! coverage; the oracle nulls (`null_vs_oracle.rs`, `scenarios_vs_oracle.rs`) stay the independent
//! check. Also: the taps are what the sum adds, a tap written between the calls reaches the
//! outputs, and the record refuses a part between the two calls.

#![forbid(unsafe_code)]

use transit_resonator::record::{Record, Writer};
use transit_resonator::{MAX_BLOCK_SIZE, MAX_POLYPHONY, Patch, PerformanceState, Resonator, ResonatorModel};

/// The block's performance: a strum every `every` blocks with a note that moves, the internal
/// exciter on most blocks and an audio input on the others.
fn performance(k: usize, every: usize) -> PerformanceState {
    PerformanceState {
        strum: k % every == 3 || k == 40 || k == 41,
        internal_exciter: k % 11 != 5,
        tonic: 36.0,
        note: [12.0, 26.0, 19.0, 31.0, 7.0][(k / every) % 5],
        fm: if k % 17 < 8 { 0.0 } else { 0.4 },
        chord: (k % 11) as i32,
        ..PerformanceState::default()
    }
}

fn patch(k: usize) -> Patch {
    Patch { structure: 0.3 + 0.002 * (k % 100) as f32, brightness: 0.65, damping: 0.85, position: 0.35 }
}

fn input(k: usize, size: usize) -> Vec<f32> {
    (0..size).map(|i| (((i + k * 5) % 9) as f32 / 9.0 - 0.45) * 0.3).collect()
}

/// A part of `model` at `polyphony`, its random state seeded.
fn part(model: ResonatorModel, polyphony: usize) -> Resonator {
    let mut p = Resonator::new();
    p.set_strum_keeps_voice_notes(polyphony.is_multiple_of(2));
    p.set_model(model);
    p.set_polyphony(polyphony);
    p.seed(0x00C0_FFEE);
    p
}

#[test]
fn render_then_mix_is_process() {
    let sizes = [24usize, 24, 7, 24, 1, 13, 24, 24];
    let mut blocks = 0;
    for model in ResonatorModel::ALL {
        for polyphony in 1..=MAX_POLYPHONY {
            for every in [9usize, 1, 37] {
                let mut a = part(model, polyphony);
                let mut b = part(model, polyphony);
                for k in 0..600 {
                    let size = sizes[k % sizes.len()];
                    let (perf, pat, x) = (performance(k, every), patch(k), input(k, size));
                    let (mut oa, mut xa) = (vec![0.0f32; size], vec![0.0f32; size]);
                    let (mut ob, mut xb) = (vec![0.0f32; size], vec![0.0f32; size]);
                    a.process(&perf, &pat, &x, &mut oa, &mut xa);
                    b.render_voices(&perf, &pat, &x);
                    b.mix_voices(&mut ob, &mut xb);
                    for (p, q) in oa.iter().chain(&xa).zip(ob.iter().chain(&xb)) {
                        assert_eq!(p.to_bits(), q.to_bits(), "{model:?} at polyphony {polyphony}, strums every {every}, block {k}");
                    }
                    assert_eq!(a.rng_state(), b.rng_state());
                    blocks += 1;
                }
            }
        }
    }
    assert_eq!(blocks, 6 * 4 * 3 * 600);
}

/// The taps are each voice's contribution: at polyphony 1 the sum is the two taps (before the
/// limiter, which at a quiet level only soft-clips); above, the active voice is the one struck, a
/// voice's channel count is 1, and silencing every tap between the calls silences the outputs
/// (no reverb model: its memory rings on).
#[test]
fn the_taps_feed_the_sum() {
    for model in ResonatorModel::ALL.into_iter().filter(|m| *m != ResonatorModel::StringAndReverb) {
        for polyphony in [1usize, 2, 4] {
            let mut p = part(model, polyphony);
            let mut struck = Vec::new();
            for k in 0..200 {
                let perf = performance(k, 9);
                p.render_voices(&perf, &patch(k), &[0.0; MAX_BLOCK_SIZE]);
                assert_eq!(p.voice_taps(), if polyphony == 1 { 2 } else { 1 });
                if perf.strum {
                    struck.push(p.active_voice());
                }
                if k >= 100 {
                    for v in 0..polyphony {
                        for c in 0..p.voice_taps() {
                            assert_eq!(p.tap_mut(v, c).len(), MAX_BLOCK_SIZE);
                            p.tap_mut(v, c).fill(0.0);
                        }
                    }
                }
                let (mut o, mut a) = ([1.0f32; MAX_BLOCK_SIZE], [1.0f32; MAX_BLOCK_SIZE]);
                p.mix_voices(&mut o, &mut a);
                if k >= 100 {
                    assert!(o.iter().chain(&a).all(|x| *x == 0.0), "{model:?} at polyphony {polyphony}: silent taps, silent sum");
                } else if k == 60 {
                    assert!(o.iter().chain(&a).any(|x| *x != 0.0), "{model:?} at polyphony {polyphony}: it rings");
                }
            }
            let want: Vec<usize> = (1..=struck.len()).map(|i| i % polyphony).collect();
            assert_eq!(struck, want, "{model:?} at polyphony {polyphony}: the rotation");
        }
    }
}

/// The part's record is defined at completed blocks only: a record taken between the two calls
/// fails its assertion.
#[test]
#[should_panic(expected = "completed blocks only")]
fn a_record_between_the_calls_is_refused() {
    let mut p = part(ResonatorModel::Modal, 2);
    p.render_voices(&performance(3, 9), &patch(3), &[0.0; MAX_BLOCK_SIZE]);
    let mut sink = std::collections::hash_map::DefaultHasher::default();
    p.record(&mut Writer::new(&mut sink));
}

/// After `mix_voices` (or `process`) the record is taken as before.
#[test]
fn a_record_after_the_mix_is_taken() {
    let mut p = part(ResonatorModel::Modal, 2);
    p.render_voices(&performance(3, 9), &patch(3), &[0.0; MAX_BLOCK_SIZE]);
    let (mut o, mut a) = ([0.0f32; MAX_BLOCK_SIZE], [0.0f32; MAX_BLOCK_SIZE]);
    p.mix_voices(&mut o, &mut a);
    let mut sink = std::collections::hash_map::DefaultHasher::default();
    p.record(&mut Writer::new(&mut sink));
}
