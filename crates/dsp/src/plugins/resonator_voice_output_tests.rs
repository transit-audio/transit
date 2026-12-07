//! The Resonator's shaper per voice through the output (#780, ADR 0033 amendment 2026-12-07,
//! decision 12, "Integrated behavior"): at polyphony 2 and 4 for every model but String and
//! Reverb, with Accent 0, no row and the part's limiter peak at or below 1 throughout (asserted
//! over every frame, through the testing probe `limiter_top`), two notes at different pitches, A (MIDI 57, 220 Hz) then B (MIDI 63,
//! 311 Hz), measured by their fundamentals' spectral peaks (the chord tests' measurement), with a
//! short release (6.5 ms). Each assertion is within a per-model tolerance fixed here; the measured
//! margins are printed (`--nocapture`). Every case but the guard fails on the base build (the
//! negative controls are recorded in the builder's result note).

use super::tests::{dft_peak, mono};
use super::voice_tests::{E, run};
use super::*;

const A: u8 = 57;
/// The strikes' velocity (with Amp Velocity at 100%, a gain of 90/127, which keeps the limiter's
/// peak at or below 1 for every model).
const VEL: u8 = 90;
const B: u8 = 63;
/// Measurement windows, frames.
const N: usize = 2048;

/// The models measured: all but String and Reverb (its reverb rings on, by design).
const MODELS: [usize; 5] = [0, 1, 2, 3, 4];

fn hz(n: u8) -> f64 {
    440.0 * 2f64.powf((f64::from(n) - 69.0) / 12.0)
}

/// [`level`] at the pitch `model` sounds note `n` loudest at: Chord Strings plucks its lowest
/// string, an octave under the note (its Octave chord), and lets the others ring in sympathy.
fn level_of(model: usize, y: &[Vec<f32>; 2], from: usize, n: u8) -> f64 {
    level(y, from, if model == 4 { n - 12 } else { n })
}

/// The level of the spectral peak nearest note `n`'s fundamental in `y` over `from..from + N`, dB.
fn level(y: &[Vec<f32>; 2], from: usize, n: u8) -> f64 {
    let (_, m) = dft_peak(&mono(y, from, N), 48_000.0, hz(n));
    20.0 * m / std::f64::consts::LN_10
}

fn shaped(model: usize, poly: f32, extra: &[(&str, f32)]) -> ResonatorInstrument {
    let mut p = vec![
        ("model", model as f32),
        ("polyphony", poly),
        ("shaper", 1.0),
        ("accent", 0.0),
        ("amp_velocity", 100.0),
        ("amp_release", 6.5),
        ("damping", 80.0),
        ("brightness", 35.0),
        ("level", 0.0),
    ];
    if model == 4 {
        // Chord Strings at its Octave chord, so each note's own pitch is among its strings.
        p.push(("structure", 0.0));
    }
    p.extend_from_slice(extra);
    tests::instrument(48_000, &p)
}

/// Renders `script` for `frames`, asserting the limiter's gain stayed at 1 on every frame (its
/// peak follower never above 1, read through the testing probe `limiter_top`).
fn play(model: usize, poly: f32, extra: &[(&str, f32)], frames: usize, script: &[(usize, E)]) -> [Vec<f32>; 2] {
    let mut r = shaped(model, poly, extra);
    let (_, y) = run(&mut r, frames / BLOCK, script);
    let top = r.limiter_top();
    assert!(top <= 1.0, "model {model} polyphony {poly}: the limiter's peak reached {top}");
    y
}

/// The first part block from which `y` and `z` are equal bit for bit to the end, if any.
fn same_from(y: &[Vec<f32>; 2], z: &[Vec<f32>; 2]) -> Option<usize> {
    let differs = |k: usize| y.iter().zip(z).any(|(a, b)| a[k].to_bits() != b[k].to_bits());
    let last = (0..y[0].len()).rev().find(|&k| differs(k));
    match last {
        None => Some(0),
        Some(k) if k + 1 < y[0].len() => Some((k + 1).div_ceil(BLOCK)),
        Some(_) => None,
    }
}

/// The release's end: the amp release (6.5 ms to -60 dB, 312 frames) plus one part block, in part
/// blocks after the block the key-up takes effect in.
const RELEASE_BLOCKS: usize = 312usize.div_ceil(BLOCK) + 1;

/// A's contribution through the output: the largest difference between `y` and `z` (the same
/// render with A at velocity 1) over `range`.
fn contribution(y: &[Vec<f32>; 2], z: &[Vec<f32>; 2], range: std::ops::Range<usize>) -> f32 {
    y.iter().zip(z).fold(0.0f32, |m, (a, b)| a[range.clone()].iter().zip(&b[range.clone()]).fold(m, |m, (p, q)| m.max((p - q).abs())))
}

/// A's contribution falls 60 dB from before its key-up (frame `off`, on a block start) within its
/// release plus one block, and is exactly gone (the two renders equal to the end) later.
fn a_released(y: &[Vec<f32>; 2], z: &[Vec<f32>; 2], off: usize, label: &str) {
    let before = contribution(y, z, off - N..off);
    let after = contribution(y, z, off + RELEASE_BLOCKS * BLOCK..y[0].len());
    let gone = same_from(y, z);
    println!(
        "{label}: A's contribution {before:.3e} before its key-up, {after:.3e} from its release's end plus a block ({:.1} dB), gone from block {gone:?}",
        20.0 * f64::from(after / before).log10()
    );
    assert!(before > 0.0 && after <= before * 1e-3, "{label}: A's contribution only fell to {after:.3e} from {before:.3e}");
    assert!(gone.is_some(), "{label}: A never goes");
}

/// The per-model tolerance of a level comparison, dB: the measurement floor and the leakage of
/// one note's partials into the other's fundamental differ by model (the inharmonic string's
/// stretched partials of A land near B's fundamental; the sympathetic strings drone).
fn tolerance(model: usize) -> f64 {
    match model {
        1 | 2 | 4 => 3.0,
        _ => 1.5,
    }
}

/// A released while B is held releases A only. Through the output: from the end of A's release
/// plus one block on, A's contribution (the difference from the render with A struck at velocity
/// 1: with Accent 0 and no row velocity reaches only A's own envelope level) is 60 dB down, and
/// later exactly gone; A's
/// fundamental has fallen; and B rings as it does when A is never released (both references with A
/// at velocity 1, so A's partials do not leak into B's measurement).
#[test]
fn releasing_a_while_b_is_held_releases_a_only() {
    for model in MODELS {
        for poly in [1.0f32, 2.0] {
            let script = |a: u8, release: bool| {
                let mut s = vec![(0, E::On(A, a)), (2400, E::On(B, VEL))];
                if release {
                    s.push((9600, E::Off(A, 0)));
                }
                s
            };
            let y = play(model, poly, &[], 24_000, &script(VEL, true));
            let quiet = play(model, poly, &[], 24_000, &script(1, true));
            let held = play(model, poly, &[], 24_000, &script(1, false));
            a_released(&y, &quiet, 9600, &format!("model {model} polyphony {poly}"));
            let after = 9600 + 2048;
            let drop = level_of(model, &y, 9600 - N, A) - level_of(model, &y, after, A);
            let (b_released, b_held) = (level_of(model, &quiet, after, B), level_of(model, &held, after, B));
            println!("model {model} poly {poly}: A down {drop:.1} dB; B {b_released:.2} against {b_held:.2} dB");
            assert!(drop >= 20.0, "model {model} polyphony {poly}: A not released ({drop:.1} dB down)");
            assert!((b_released - b_held).abs() <= tolerance(model), "model {model} polyphony {poly}: B moved by {:.2} dB", b_released - b_held);
        }
    }
}

/// With a gap, A's fundamental is down within its release plus one block and stays down through
/// B's strike and attack (it does not rise at B's strike); tied, A rings until its own key-up.
#[test]
fn after_a_gap_a_stays_down_through_bs_strike() {
    for model in MODELS {
        for poly in [1.0f32, 2.0] {
            let gap = |a: u8| [(0, E::On(A, a)), (2400, E::Off(A, 0)), (6000, E::On(B, VEL))];
            let y = play(model, poly, &[], 16_000, &gap(VEL));
            // Through B's strike and attack nothing of A's voice comes back: from the end of its
            // release on, the render with A at velocity 1.
            a_released(&y, &play(model, poly, &[], 16_000, &gap(1)), 2400, &format!("model {model} polyphony {poly}, gap"));
            let b_only = play(model, poly, &[], 16_000, &[(6000, E::On(B, VEL))]);
            let start = level_of(model, &y, 2400 - N, A);
            let down = level_of(model, &y, 2400 + 312 + BLOCK, A);
            let strike = level_of(model, &y, 6000, A);
            let later = level_of(model, &y, 6000 + N, A);
            let floor = level_of(model, &b_only, 6000, A).max(level_of(model, &b_only, 6000 + N, A));
            println!("model {model} poly {poly}: A {start:.1}, released {down:.1}, at B {strike:.1}, later {later:.1}, floor {floor:.1}");
            assert!(start - down >= 60.0, "model {model} polyphony {poly}: A only {:.1} dB down", start - down);
            for (what, l) in [("at B's strike", strike), ("after it", later)] {
                assert!(l <= down.max(floor) + tolerance(model), "model {model} polyphony {poly}: A rises {what}: {l:.1} dB");
            }
            // Tied: B struck while A is held; A rings on until its own key-up.
            let tied = |a: u8| [(0, E::On(A, a)), (2400, E::On(B, VEL)), (6000, E::Off(A, 0))];
            let t = play(model, poly, &[], 16_000, &tied(VEL));
            let a_alone = play(model, poly, &[], 16_000, &[(0, E::On(A, VEL))]);
            let (ringing, alone) = (level_of(model, &t, 6000 - N, A), level_of(model, &a_alone, 6000 - N, A));
            assert!((ringing - alone).abs() <= tolerance(model), "model {model} polyphony {poly}: tied A at {ringing:.1} against {alone:.1} dB");
            a_released(&t, &play(model, poly, &[], 16_000, &tied(1)), 6000, &format!("model {model} polyphony {poly}, tied"));
        }
    }
}

/// With Amp Velocity at 100%, A's fundamental has no step at a strike of B at another velocity: its
/// change across B's strike is the change without B.
#[test]
fn a_strike_of_b_does_not_step_a() {
    for model in MODELS {
        for poly in [1.0f32, 2.0] {
            let extra = [("amp_velocity", 100.0)];
            let y = play(model, poly, &extra, 12_000, &[(0, E::On(A, 127)), (4800, E::On(B, 30))]);
            let r = play(model, poly, &extra, 12_000, &[(0, E::On(A, 127))]);
            let step = (level_of(model, &y, 4800 + 2 * BLOCK, A) - level_of(model, &y, 4800 - N, A))
                - (level_of(model, &r, 4800 + 2 * BLOCK, A) - level_of(model, &r, 4800 - N, A));
            println!("model {model} poly {poly}: A's step at B's strike {step:+.2} dB");
            assert!(step.abs() <= tolerance(model), "model {model} polyphony {poly}: A steps by {step:+.2} dB");
        }
    }
}

/// The guard, which passes on the base build too: A held through B's key-up rings on as A alone.
/// Damping 30% keeps the limiter's gain at 1 on every frame on the base build as well, where the
/// limiter sees the part before the shaper (FM Voice peaks at 0.88 there, at 1.29 with the other
/// tests' Damping 80%), while A still rings well above B's leakage at A's pitch.
#[test]
fn a_held_through_bs_key_up_rings_on() {
    let extra = [("damping", 30.0)];
    for model in MODELS {
        for poly in [1.0f32, 2.0] {
            let y = play(model, poly, &extra, 12_000, &[(0, E::On(A, VEL)), (2400, E::On(B, VEL)), (4800, E::Off(B, 0))]);
            let r = play(model, poly, &extra, 12_000, &[(0, E::On(A, VEL))]);
            let (got, want) = (level_of(model, &y, 4800 + 960, A), level_of(model, &r, 4800 + 960, A));
            assert!((got - want).abs() <= tolerance(model), "model {model} polyphony {poly}: A at {got:.1} against {want:.1} dB");
        }
    }
}

/// Accent stays shared (decision 6): with Accent 50% a soft strike of B still darkens A (Modal at
/// polyphony 2: A's fifth mode, near its 2.76 × fundamental at structure 25%, is weaker after a
/// soft B than after a full-velocity B). Recorded, as the release note says.
#[test]
fn a_soft_strike_still_darkens_every_voice() {
    // Amp Velocity 0, so B's velocity reaches the sound only through Accent.
    let extra = [("accent", 50.0), ("structure", 25.0), ("amp_velocity", 0.0)];
    let high = |vel: u8| {
        let y = play(0, 1.0, &extra, 14_000, &[(0, E::On(A, VEL)), (4800, E::On(B, vel))]);
        let x = mono(&y, 4800 + 2400, 4096);
        // The strongest peak between 3 and 5 times A's fundamental, away from B's partials.
        let (_, m) = dft_peak(&x, 48_000.0, hz(A) * 4.0);
        20.0 * m / std::f64::consts::LN_10
    };
    let (soft, full) = (high(10), high(127));
    println!("A's upper partial after a soft B {soft:.2} dB, after a full B {full:.2} dB");
    assert!(soft < full, "a soft strike darkens the ringing voice too: {soft:.2} against {full:.2} dB");
}

/// Level on the sum with the shaper on (decision 5): with a Velocity to Level row, A's fundamental
/// steps at B's strike by the ratio of the two strikes' Level gains (a shared route).
#[test]
fn a_velocity_to_level_row_steps_every_ringing_voice() {
    let rows = [("mod1_source", src::VELOCITY as f32), ("mod1_dest", dst::LEVEL as f32), ("mod1_amount", 80.0)];
    let y = play(0, 1.0, &rows, 12_000, &[(0, E::On(A, 127)), (4800, E::On(B, 40))]);
    let r = play(0, 1.0, &rows, 12_000, &[(0, E::On(A, 127))]);
    let step = (level(&y, 4800 + 2 * BLOCK, A) - level(&y, 4800 - N, A)) - (level(&r, 4800 + 2 * BLOCK, A) - level(&r, 4800 - N, A));
    let want = 20.0 * f64::log10(f64::from(voice_gains(0.8 * 40.0 / 127.0, 0.0).0 / voice_gains(0.8, 0.0).0));
    println!("A's step at B's strike {step:+.2} dB, the Level gains' ratio {want:+.2} dB");
    assert!((step - want).abs() <= tolerance(0), "A steps by {step:+.2} dB, not {want:+.2} dB");
}

/// At polyphony 1 a strike retriggers the one voice, and the voice's remainder sounds through the
/// new attack (the firmware's reuse, audible with the shaper off too): the part still rings A when
/// B strikes (shaper off), the shaped output is silent before B, and after B's strike it differs
/// from B struck on a fresh instance.
#[test]
fn at_polyphony_1_the_remainder_sounds_through_the_attack() {
    for model in MODELS {
        let script = [(0, E::On(A, VEL)), (240, E::Off(A, 0)), (9600, E::On(B, VEL))];
        let y = play(model, 0.0, &[], 20_000, &script);
        let dry = play(model, 0.0, &[("shaper", 0.0)], 20_000, &script);
        let fresh = play(model, 0.0, &[], 20_000, &[(9600, E::On(B, VEL))]);
        // The part still rings A when B strikes (dB; A's strike peaked near 30 dB).
        let ringing = level_of(model, &dry, 9600 - N, A);
        assert!(y.iter().all(|c| c[4800..9600].iter().all(|x| *x == 0.0)), "model {model}: silent before B");
        let energy = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| f64::from(x - y).powi(2)).sum::<f64>();
        let (diff, total) = (energy(&y[0][9600..14_400], &fresh[0][9600..14_400]), energy(&fresh[0][9600..14_400], &[0.0; 4800]));
        let db = 10.0 * (diff / total).log10();
        println!("model {model}: the part rings A at {ringing:.1} dB at B's strike; the remainder is {db:.1} dB of B's attack");
        assert!(ringing > -40.0, "model {model}: the part rings on ({ringing:.1} dB)");
        assert!(db > -40.0, "model {model}: the remainder sounds ({db:.1} dB)");
    }
}
