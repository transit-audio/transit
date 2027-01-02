//! A clip's rendered gain (ADR 0058, decision 13; slice G3, its evidence item 14): the closed fade law
//! through `Clip::gain_at` and `Clip::gain_at_with_fades`, the `f64` product rounded once, exact
//! envelope breakpoints, the oracle with its floor rule, the crossfade sums per shape and what a split
//! does to the gain. Expected values come from the law's definition (exact endpoints, the midpoint,
//! exact rationals), from an oracle written out here (its own envelope reading and shape formulas,
//! `10^(x/20)` through `f64::powf`), or from `transit_math`'s conversion of a stored value; none is
//! captured from the code under test.

use super::*;
use core::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, SQRT_2};
use transit_math::gain::{CLIP_CAP_DB, db_to_gain_f64};

const CURVES: [f32; 5] = [0.0, 0.25, -0.5, 1.0, 0.263_2];

fn fade(len: Samples, shape: FadeShape, curvature: f32) -> Fade {
    Fade { len, shape, curvature }
}

fn clip(length: Samples) -> Clip {
    Clip::audio(ClipId(1), "c", SourceId(1), 0, 0, length)
}

fn faded(length: Samples, fade_in: Fade, fade_out: Fade) -> Clip {
    let mut c = clip(length);
    c.fade_in = fade_in;
    c.fade_out = fade_out;
    c
}

/// True when `g` is one of the two `f32` values bracketing `exact`.
fn faithful(g: f32, exact: f64) -> bool {
    let near = exact as f32;
    let (lo, hi) = if f64::from(near) <= exact { (near, near.next_up()) } else { (near.next_down(), near) };
    g == lo || g == hi
}

/// The largest gain the floor rule allows where the oracle and the render decide the floor on
/// opposite sides: `10^((-144 + 2^-17)/20)` (decision 13's split item), with a margin far below
/// the next `f32` step.
const FLOOR_BOUND: f64 = 6.309_579e-8;

// ---- The oracle: written out independently of `fade_law` and `gain_lane`. ----

/// The exact shape at `t`, by stable formulas of its own (`f64` library functions).
fn shape_exact(shape: FadeShape, t: f64) -> f64 {
    match shape {
        FadeShape::Linear => t,
        FadeShape::EqualPower => (t * FRAC_PI_2).sin(),
        FadeShape::SCurve => (t * FRAC_PI_2).sin().powi(2),
        FadeShape::Exponential => t.powi(3),
        FadeShape::Logarithmic => 3.0 * t * (1.0 - t) + t.powi(3),
    }
}

/// The curved shape: odds multiplied by `2^(4c)`.
fn curved_exact(f: Fade, t: f64) -> f64 {
    let b = shape_exact(f.shape, t);
    let c = f64::from(f.curvature.clamp(-1.0, 1.0));
    if c == 0.0 || b <= 0.0 || b >= 1.0 {
        return b;
    }
    let w = b * 2f64.powf(4.0 * c);
    w / (w + 1.0 - b)
}

/// The closed law's fade-in and fade-out factors at clip sample `k`, from the law's definition.
fn fades_exact(length: Samples, fin: Fade, fout: Fade, k: Samples) -> (f64, f64) {
    let (mi, mo) = (fin.len.clamp(0, length), fout.len.clamp(0, length));
    let a = match mi {
        0 => 1.0,
        _ if k >= mi => 1.0,
        1 => curved_exact(fin, 0.5),
        _ => curved_exact(fin, k as f64 / (mi - 1) as f64),
    };
    let b = match mo {
        0 => 1.0,
        _ if k < length - mo => 1.0,
        1 => curved_exact(fout, 0.5),
        _ => curved_exact(fout, (length - 1 - k) as f64 / (mo - 1) as f64),
    };
    (a, b)
}

/// The envelope in dB at `k` from the stored points by a linear scan: a group's first value at its
/// own sample, the segment after it from its last value, flat outside.
fn env_exact(env: &[(Samples, f32)], k: Samples) -> f64 {
    let Some(&(t0, v0)) = env.first() else { return 0.0 };
    if k <= t0 {
        return f64::from(v0);
    }
    if let Some(&(_, v)) = env.iter().find(|p| p.0 == k) {
        return f64::from(v);
    }
    let (Some(left), right) = (env.iter().rposition(|p| p.0 < k), env.iter().position(|p| p.0 > k)) else { return 0.0 };
    let (a, u) = env[left];
    match right {
        None => f64::from(u),
        Some(r) => {
            let (b, w) = env[r];
            f64::from(u) + (f64::from(w) - f64::from(u)) * ((k - a) as f64 / (b - a) as f64)
        }
    }
}

/// The oracle `o(k)`: 0 at or below the floor, else `10^(min(x, 48)/20) · Fin · Fout`.
fn oracle(c: &Clip, k: Samples) -> f64 {
    let x = f64::from(c.gain_db) + env_exact(&c.gain_env, k);
    if x <= -144.0 {
        return 0.0;
    }
    let (a, b) = fades_exact(c.length, c.fade_in, c.fade_out, k);
    10f64.powf(x.min(48.0) / 20.0) * a * b
}

// ---- The fade law through the clip's gain. ----

#[test]
fn the_clip_gain_follows_the_closed_law_at_its_endpoints() {
    for shape in FadeShape::ALL {
        for c in CURVES {
            for m in [2, 3, 7, 64, 441] {
                let len = m + 10;
                let f = fade(m, shape, c);
                let fin = faded(len, f, Fade::default());
                let fout = faded(len, Fade::default(), f);
                assert_eq!(fin.gain_at(0), 0.0, "{shape:?} {c} {m}: a fade-in starts at exactly 0");
                assert_eq!(fin.gain_at(m - 1), 1.0, "{shape:?} {c} {m}: and reaches exactly 1 on its last sample");
                assert_eq!(fout.gain_at(len - m), 1.0, "{shape:?} {c} {m}: a fade-out starts at 1");
                assert_eq!(fout.gain_at(len - 1), 0.0, "{shape:?} {c} {m}: and its last sample is exactly 0");
                for j in 0..m {
                    assert_eq!(fin.gain_at(j).to_bits(), fout.gain_at(len - 1 - j).to_bits(), "{shape:?} {c} {m}: mirror at {j}");
                }
            }
        }
    }
    // The record's 100-sample linear fade-out in a 100-sample clip: 3/99, 2/99 and 0.
    let c = faded(100, Fade::default(), fade(100, FadeShape::Linear, 0.0));
    assert_eq!(c.gain_at(96), (3.0f64 / 99.0) as f32);
    assert_eq!(c.gain_at(97), (2.0f64 / 99.0) as f32);
    assert_eq!(c.gain_at(99), 0.0);
}

#[test]
fn fade_lengths_clamp_to_the_clip_and_a_zero_length_is_no_fade() {
    let len = 50;
    for shape in FadeShape::ALL {
        let long = fade(4 * len, shape, 0.5);
        let whole = fade(len, shape, 0.5);
        let a = faded(len, long, long);
        let b = faded(len, whole, whole);
        for k in 0..len {
            assert_eq!(a.gain_at(k).to_bits(), b.gain_at(k).to_bits(), "{shape:?} at {k}: a fade longer than the clip is the clip's length");
        }
        assert_eq!(faded(len, long, Fade::default()).gain_at(len - 1), 1.0);
        let none = faded(len, fade(0, shape, 0.5), fade(0, shape, 0.5));
        assert!((0..len).all(|k| none.gain_at(k) == 1.0), "{shape:?}: zero-length fades leave exactly 1.0");
    }
}

#[test]
fn a_one_sample_fade_is_the_midpoint() {
    let mid = |shape, c: f32| faded(10, fade(1, shape, c), Fade::default()).gain_at(0);
    assert_eq!(mid(FadeShape::Linear, 0.0), 0.5);
    assert_eq!(mid(FadeShape::EqualPower, 0.0), FRAC_1_SQRT_2 as f32);
    assert_eq!(mid(FadeShape::SCurve, 0.0), 0.5);
    assert_eq!(mid(FadeShape::Exponential, 0.0), 0.125);
    assert_eq!(mid(FadeShape::Logarithmic, 0.0), 0.875);
    assert_eq!(mid(FadeShape::Exponential, 0.5), (4.0f64 / 11.0) as f32);
    assert_eq!(mid(FadeShape::Exponential, -0.5), (1.0f64 / 29.0) as f32);
    for shape in FadeShape::ALL {
        let out = faded(10, Fade::default(), fade(1, shape, 0.0));
        assert_eq!(out.gain_at(9), mid(shape, 0.0), "{shape:?}: the one-sample fade-out is the midpoint on the last sample");
        assert_eq!(out.gain_at(8), 1.0);
    }
}

#[test]
fn the_fade_is_evaluated_in_f64_and_rounded_once() {
    // An exponential four-sample fade-in at k = 1: 1/27 rounded once (0x3d17_b426), where the f32
    // argument and arithmetic gave 0.037037041038274765.
    let c = faded(10, fade(4, FadeShape::Exponential, 0.0), Fade::default());
    assert_eq!(c.gain_at(1).to_bits(), 0x3d17_b426);
    // The stable forms through the clip: sample 1 of a 1,000,001-sample S-Curve (the record's
    // correctly rounded 2.467401066449937e-12) and of a Logarithmic fade of 10^12 + 1 samples
    // (3t - 3t^2 + t^3 with t = 1e-12, rounded once).
    let m = 1_000_001;
    assert_eq!(faded(m, fade(m, FadeShape::SCurve, 0.0), Fade::default()).gain_at(1).to_bits(), 0x2c2d_a0bf);
    let m = 1_000_000_000_001;
    let t = 1.0e-12f64;
    let reference = 3.0 * t * (1.0 - t) + t * t * t;
    assert_eq!(faded(m, fade(m, FadeShape::Logarithmic, 0.0), Fade::default()).gain_at(1), reference as f32);
}

// ---- The envelope. ----

#[test]
fn an_envelope_breakpoint_renders_exactly_its_stored_value() {
    let tenth = 0.1f32;
    for gain_db in [0.0f32, -3.0, 6.5] {
        let mut c = clip(300);
        c.gain_db = gain_db;
        c.gain_env = vec![(0, -144.0), (100, tenth), (200, -30.0)];
        // The later breakpoint: the stored f32(0.1) (0.10000000149011612) plus the static gain, where
        // f32 interpolation read 0.100006103515625.
        let want = db_to_gain_f64(f64::from(gain_db) + f64::from(tenth), CLIP_CAP_DB);
        assert_eq!(c.gain_at(100).to_bits(), want.to_bits(), "static {gain_db} dB");
        assert_eq!(c.gain_at(200).to_bits(), db_to_gain_f64(f64::from(gain_db) - 30.0, CLIP_CAP_DB).to_bits());
        let at_floor = f64::from(gain_db) - 144.0 <= -144.0;
        assert_eq!(c.gain_at(0) == 0.0, at_floor, "static {gain_db} dB: the floor decided on the f64 sum");
    }
}

#[test]
fn breakpoints_sharing_a_time_give_the_first_value_there_and_the_last_after() {
    let mut c = clip(1000);
    c.gain_env = vec![(0, 0.0), (300, -6.0)];
    c.gain_env.extend((1..99_999).map(|i| (300, -6.0 - (i % 17) as f32)));
    c.gain_env.extend([(300, -12.0), (600, 0.0)]);
    let mut short = clip(1000);
    short.gain_env = vec![(0, 0.0), (300, -6.0), (300, -12.0), (600, 0.0)];
    assert_eq!(c.gain_at(300).to_bits(), db_to_gain_f64(-6.0, CLIP_CAP_DB).to_bits(), "the group's first value at its time");
    assert_eq!(c.gain_at(301).to_bits(), db_to_gain_f64(-12.0 + 12.0 * (1.0 / 300.0), CLIP_CAP_DB).to_bits(), "its last value after");
    for k in [0, 150, 299, 300, 301, 450, 599, 600, 999] {
        assert_eq!(c.gain_at(k).to_bits(), short.gain_at(k).to_bits(), "at {k}: the same as the group's first and last");
    }
}

#[test]
fn an_envelope_read_from_a_file_is_sorted_stably_and_an_unsorted_one_is_not_read() {
    let mut c = clip(1000);
    c.gain_env = vec![(500, -6.0), (100, -3.0), (500, -12.0), (100, -9.0), (0, 0.0)];
    let unsorted = c.clone();
    assert!((0..1000).all(|k| unsorted.gain_at(k) == 1.0), "an unsorted envelope (built in code) is not read");
    c.sanitize();
    assert_eq!(c.gain_env, vec![(0, 0.0), (100, -3.0), (100, -9.0), (500, -6.0), (500, -12.0)], "sorted, a group keeping its order");
    assert_eq!(c.gain_at(100).to_bits(), db_to_gain_f64(-3.0, CLIP_CAP_DB).to_bits());
    assert_eq!(c.gain_at(500).to_bits(), db_to_gain_f64(-6.0, CLIP_CAP_DB).to_bits());
}

/// Clips whose envelopes cross -144 dB (on a sample, between samples, from a group, past the cap),
/// with static gains and curved fades of every shape.
fn oracle_clips() -> Vec<Clip> {
    let envs: [(f32, &[(Samples, f32)]); 4] = [
        (0.0, &[(0, -150.0), (60, -138.0), (61, -144.0), (200, 10.0), (200, -20.0), (350, 60.0)]),
        (-4.258_056_6, &[(0, -144.0), (31, -100.0), (240, -150.0), (399, 3.0)]),
        (6.0, &[(0, -200.0), (100, 0.0), (100, -149.9), (180, -139.9), (300, 20.0)]),
        (-1.5, &[]),
    ];
    let mut out = Vec::new();
    for (i, shape) in FadeShape::ALL.into_iter().enumerate() {
        for (gain_db, env) in envs {
            for c in CURVES {
                let other = FadeShape::ALL[(i + 2) % 5];
                let mut k = faded(400, fade(120 + i as Samples, shape, c), fade(90, other, -c));
                k.gain_db = gain_db;
                k.gain_env = env.to_vec();
                out.push(k);
            }
        }
    }
    out
}

#[test]
fn every_sample_is_within_one_ulp_of_the_oracle_and_the_floor_rule_holds() {
    let mut nonzero = 0;
    let mut zero = 0;
    for c in oracle_clips() {
        for k in 0..c.length {
            let g = c.gain_at(k);
            let o = oracle(&c, k);
            let what = format!("gain {} env {:?} fades {:?} {:?} at {k}", c.gain_db, c.gain_env, c.fade_in, c.fade_out);
            if g != 0.0 && o != 0.0 {
                assert!(faithful(g, o), "{what}: {g:e} against {o:e}");
                nonzero += 1;
            } else {
                assert!(f64::from(g).abs() <= FLOOR_BOUND && o.abs() <= FLOOR_BOUND, "{what}: {g:e} against {o:e} at the floor");
                zero += 1;
            }
        }
    }
    assert!(nonzero > 30_000 && zero > 2_000, "both cases are exercised: {nonzero} nonzero, {zero} at a zero");
}

#[test]
fn gain_at_with_fades_is_gain_at_on_the_same_fades() {
    for c in oracle_clips().iter().step_by(7) {
        let temporary = faded(c.length, c.fade_out, c.fade_in);
        let mut swapped = c.clone();
        swapped.fade_in = temporary.fade_in;
        swapped.fade_out = temporary.fade_out;
        for k in 0..c.length {
            assert_eq!(c.gain_at_with_fades(k, c.fade_in, c.fade_out).to_bits(), c.gain_at(k).to_bits());
            assert_eq!(c.gain_at_with_fades(k, swapped.fade_in, swapped.fade_out).to_bits(), swapped.gain_at(k).to_bits());
        }
    }
}

// ---- Crossfades: an isolated complementary pair, both clips at 0 dB with no envelope. ----

/// The fade-out of clip A and the fade-in of clip B over the same `m` samples, as the mixer sums them
/// (each gain rounded once, then an f32 sum): `(a(j), b(j))` for `j` in `0..m`.
fn pair(m: Samples, out: Fade, inn: Fade) -> impl Iterator<Item = (f32, f32)> {
    let a = faded(m + 37, Fade::default(), out);
    let b = faded(m + 23, inn, Fade::default());
    (0..m).map(move |j| (a.gain_at(a.length - m + j), b.gain_at(j)))
}

#[test]
fn isolated_crossfade_pairs_sum_to_one_per_shape() {
    use FadeShape::{Exponential, Linear, Logarithmic, SCurve};
    let complementary = [(Linear, Linear), (SCurve, SCurve), (Logarithmic, Exponential), (Exponential, Logarithmic)];
    let mut sums = 0;
    for (out_shape, in_shape) in complementary {
        for c in CURVES {
            for m in [2, 3, 7, 64, 441, 960, 4800] {
                for (j, (a, b)) in pair(m, fade(m, out_shape, -c), fade(m, in_shape, c)).enumerate() {
                    let s = a + b;
                    assert!(s == 1.0, "{out_shape:?} out at {}, {in_shape:?} in at {c}, {m} samples, at {j}: {a} + {b} = {s}", -c);
                    sums += 1;
                }
            }
        }
    }
    assert_eq!(sums, 4 * 5 * (2 + 3 + 7 + 64 + 441 + 960 + 4800));
    // Equal Power, uncurved: complementary in squared gain, within 2^-23.
    for m in [2, 3, 7, 64, 441, 960, 4800] {
        let ep = fade(m, FadeShape::EqualPower, 0.0);
        for (j, (a, b)) in pair(m, ep, ep).enumerate() {
            let p = a * a + b * b;
            assert!((p - 1.0).abs() <= 1.0 / 8_388_608.0, "Equal Power, {m} samples, at {j}: {p}");
        }
    }
}

#[test]
fn one_sample_crossfades_sum_to_the_closed_laws_midpoints() {
    let one = |out: Fade, inn: Fade| pair(1, out, inn).next().map(|(a, b)| a + b);
    let same = |shape| one(fade(1, shape, 0.0), fade(1, shape, 0.0));
    assert_eq!(same(FadeShape::Linear), Some(1.0));
    assert!(same(FadeShape::EqualPower).is_some_and(|s| faithful(s, SQRT_2)), "{:?}", same(FadeShape::EqualPower));
    assert_eq!(same(FadeShape::SCurve), Some(1.0));
    assert_eq!(same(FadeShape::Exponential), Some(0.25));
    assert_eq!(same(FadeShape::Logarithmic), Some(1.75));
    // Exponential fades at +0.5 and -0.5: midpoint gains 4/11 and 1/29, 127/319 in real arithmetic.
    let s = one(fade(1, FadeShape::Exponential, 0.5), fade(1, FadeShape::Exponential, -0.5));
    assert_eq!(s, Some((4.0f64 / 11.0) as f32 + (1.0f64 / 29.0) as f32));
    assert!(s.is_some_and(|s| (f64::from(s) - 127.0 / 319.0).abs() < 1.0e-7), "{s:?}");
}

// ---- What a split does to the gain. ----

/// `c` split at clip sample `at` the way the editor's split cuts an unlooped clip: the earlier piece
/// trimmed at its end, the later at its start; each loses its fade on the inner edge.
fn split(c: &Clip, at: Samples) -> (Clip, Clip) {
    let (mut left, mut right) = (c.clone(), c.clone());
    left.trim_end_to(c.start + at);
    right.trim_start_to(c.start + at);
    left.fade_out = Fade::default();
    right.fade_in = Fade::default();
    (left, right)
}

/// The later piece's gain against the unsplit clip's (decision 13's split bound): within a relative
/// `10^(2^-17/20) - 1` plus one f32 rounding on each side where both are nonzero, absolute at the floor.
fn within_split_bound(later: f32, whole: f32) -> bool {
    if later == 0.0 || whole == 0.0 {
        return f64::from(later.max(whole)) <= FLOOR_BOUND;
    }
    let rel = 10f64.powf(2f64.powi(-17) / 20.0) - 1.0;
    let (l, w) = (f64::from(later), f64::from(whole));
    (l - w).abs() <= w * rel + f64::from(whole.next_up() - whole) + f64::from(later.next_up() - later)
}

#[test]
fn a_split_keeps_the_earlier_piece_bit_for_bit_and_the_later_within_the_bound() {
    // The round-3 fixture of ADR 0056: breakpoints (0, -144) and (31, -100), split at 1, static gain
    // -4.258056640625 dB; then longer envelopes with groups and floor crossings, split at many points.
    let mut fixture = clip(64);
    fixture.gain_db = -4.258_056_6;
    assert_eq!(f64::from(fixture.gain_db), -4.258_056_640_625, "the fixture's static gain, exactly");
    fixture.gain_env = vec![(0, -144.0), (31, -100.0)];
    let mut cases = vec![(fixture, vec![1])];
    for c in oracle_clips().into_iter().step_by(11) {
        cases.push((c, vec![1, 17, 59, 60, 61, 62, 99, 100, 101, 150, 201, 333]));
    }
    for (c, cuts) in cases {
        for at in cuts {
            let (left, right) = split(&c, at);
            let (m_in, m_out) = (c.fade_in.len.clamp(0, c.length), c.fade_out.len.clamp(0, c.length));
            for k in 0..at {
                // Fades the split changed: the earlier piece's fade-out (now none), and its fade-in
                // where the cut clamped it.
                if k >= c.length - m_out || (m_in > at && k < m_in) {
                    continue;
                }
                assert_eq!(left.gain_at(k).to_bits(), c.gain_at(k).to_bits(), "split at {at}: earlier piece at {k}, {:?}", c.gain_env);
            }
            for k in at..c.length {
                // The later piece's fade-in (now none), and its fade-out where the cut clamped it.
                if k < m_in || (m_out > c.length - at && k >= c.length - m_out) {
                    continue;
                }
                let (later, whole) = (right.gain_at(k - at), c.gain_at(k));
                assert!(within_split_bound(later, whole), "split at {at}: later piece at {k}: {later:e} against {whole:e}, {:?}", c.gain_env);
            }
        }
    }
}

// ---- A continued read (ADR 0066 section 7): the clip's gain at a shifted position, its own fades. ----

/// The oracle for a continued read of `c`: `c`'s static gain and envelope at `k - shift`, held
/// inside the clip, and the read's fades `fin`, `fout` over `length`.
fn oracle_shifted(c: &Clip, length: Samples, shift: Samples, fin: Fade, fout: Fade, k: Samples) -> f64 {
    let x = f64::from(c.gain_db) + env_exact(&c.gain_env, (k - shift).clamp(0, c.length - 1));
    if x <= -144.0 {
        return 0.0;
    }
    let (a, b) = fades_exact(length, fin, fout, k);
    10f64.powf(x.min(48.0) / 20.0) * a * b
}

#[test]
fn a_continued_read_follows_the_oracle_with_its_envelope_shifted_and_its_own_fades() {
    let mut nonzero = 0;
    for (n, c) in oracle_clips().iter().enumerate().step_by(3) {
        let shift = [-37, 0, 55, 410][n % 4];
        let length = [400, 260, 523][n % 3];
        let (fin, fout) = (fade(70, FadeShape::ALL[n % 5], 0.25), fade(130, FadeShape::ALL[(n + 3) % 5], -0.5));
        let eval = ClipGain::shifted(c, length, shift, fin, fout, None);
        let mut run = vec![0.0f32; length as usize];
        eval.fill(0, &mut run);
        for k in 0..length {
            let g = eval.at(k);
            assert_eq!(g.to_bits(), run[k as usize].to_bits(), "fill and at agree at {k}");
            let o = oracle_shifted(c, length, shift, fin, fout, k);
            if g != 0.0 && o != 0.0 {
                assert!(faithful(g, o), "shift {shift} length {length} at {k}: {g:e} against {o:e}");
                nonzero += 1;
            } else {
                assert!(f64::from(g).abs() <= FLOOR_BOUND && o.abs() <= FLOOR_BOUND, "shift {shift} at {k}: {g:e} against {o:e} at the floor");
            }
        }
    }
    assert!(nonzero > 10_000, "{nonzero} nonzero samples");
}

#[test]
fn an_unshifted_read_of_the_clip_is_its_own_gain_bit_for_bit() {
    for c in oracle_clips().iter().step_by(5) {
        let read = ClipGain::shifted(c, c.length, 0, c.fade_in, c.fade_out, None);
        for k in 0..c.length {
            assert_eq!(read.at(k).to_bits(), c.gain_at(k).to_bits(), "at {k}");
        }
    }
}
