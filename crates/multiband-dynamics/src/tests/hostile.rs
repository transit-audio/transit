//! Hostile input, silence and denormals (decisions 8, 10 and 14): NaN and infinity in the input give
//! finite output and the state a run with zeros there gives; runs of 1e-30, and 30 seconds of a
//! full-scale tone in every band followed by 30 seconds of silence, leave no subnormal value in any
//! state; silence in gives exactly zero out with the full boost dialed in.

use super::{fingerprint, noise, prepared, run, sine};
use crate::MultibandDynamics;
use crate::processor::E_FLOOR;
use alloc::vec::Vec;

/// Every recursive state of the processor.
fn states(p: &MultibandDynamics) -> Vec<f32> {
    let mut v = Vec::new();
    for ch in &p.split {
        for s in &ch.s {
            v.extend([s.ic1, s.ic2]);
        }
    }
    for b in &p.bands {
        v.push(b.env);
        for s in [&b.down_thr, &b.up_thr, &b.down_ratio, &b.up_ratio, &b.gain] {
            v.push(s.cur);
        }
        v.extend([b.on_ramp.cur, b.mute.cur]);
    }
    for s in [&p.depth, &p.downward, &p.upward, &p.input, &p.output, &p.f1, &p.f2, &p.time] {
        v.push(s.cur);
    }
    v
}

fn assert_no_subnormal(p: &MultibandDynamics, when: &str) {
    for (i, x) in states(p).into_iter().enumerate() {
        assert!(x.is_finite() && !x.is_subnormal(), "{when}: state {i} is {x:e}");
    }
    // The reduction and boost states are f64: neither subnormal there nor in the f32 the gain uses.
    for (i, b) in p.bands.iter().enumerate() {
        for v in [b.r, b.b] {
            assert!(v.is_finite() && !v.is_subnormal() && !(v as f32).is_subnormal(), "{when}: band {i} ballistics {v:e}");
        }
    }
}

#[test]
fn non_finite_input_reads_as_zero() {
    let mut clean = noise(3, 4_000, 0.7);
    let mut dirty = clean.clone();
    for (i, bad) in [(100, f32::NAN), (101, f32::INFINITY), (2_000, f32::NEG_INFINITY), (3_999, f32::NAN)] {
        dirty[i] = bad;
        clean[i] = 0.0;
    }
    let mut a = prepared(48_000.0, 2);
    let mut b = prepared(48_000.0, 2);
    let mut io_a = alloc::vec![clean.clone(), clean];
    let mut io_b = alloc::vec![dirty.clone(), dirty];
    run(&mut a, &mut io_a, 256);
    run(&mut b, &mut io_b, 256);
    assert!(io_b.iter().flatten().all(|x| x.is_finite()));
    assert_eq!(io_a, io_b);
    assert_eq!(fingerprint(&a), fingerprint(&b));
    assert!(b.meters().bands.iter().flatten().chain(b.meters().io.iter().flatten()).all(|x| x.is_finite() && *x >= 0.0));
}

#[test]
fn tiny_input_leaves_no_denormal() {
    let mut p = prepared(48_000.0, 2);
    let mut io = alloc::vec![alloc::vec![1.0e-30f32; 48_000], alloc::vec![-1.0e-30f32; 48_000]];
    run(&mut p, &mut io, 512);
    assert_no_subnormal(&p, "after 1e-30");
    assert!(io.iter().flatten().all(|x| !x.is_subnormal()));
}

#[test]
fn a_loud_half_minute_then_a_silent_one_leave_no_subnormal_state() {
    let sr = 48_000.0;
    let n = 30 * 48_000;
    let mut p = prepared(sr, 2);
    // Full scale over the three bands (50 Hz, 1 kHz, 8 kHz): the boost releases toward 0.
    let tone: Vec<f32> = sine(50.0, 0.33, 48_000.0, n)
        .iter()
        .zip(sine(1_000.0, 0.33, 48_000.0, n))
        .zip(sine(8_000.0, 0.33, 48_000.0, n))
        .map(|((a, b), c)| a + b + c)
        .collect();
    let mut io = alloc::vec![tone.clone(), tone];
    run(&mut p, &mut io, 1_024);
    assert_no_subnormal(&p, "after the loud part");
    assert!(p.bands.iter().all(|b| b.b == 0.0), "the boost released to exactly 0: {:?}", p.bands.iter().map(|b| b.b).collect::<Vec<_>>());
    // Silence: the reduction releases toward 0, the boost to its cap.
    let mut io = alloc::vec![alloc::vec![0.0f32; n], alloc::vec![0.0f32; n]];
    run(&mut p, &mut io, 1_024);
    assert_no_subnormal(&p, "after the silent part");
    assert!(p.bands.iter().all(|b| b.r == 0.0 && b.env == E_FLOOR));
}

#[test]
fn silence_in_gives_exactly_silence_out_with_the_full_boost() {
    for sr in [44_100.0f32, 192_000.0] {
        let mut p = prepared(sr, 2);
        // Two seconds: the Low band's boost releases toward its cap with a 120 ms release.
        let mut io = alloc::vec![alloc::vec![0.0f32; 2 * sr as usize]; 2];
        run(&mut p, &mut io, 333);
        assert!(io.iter().flatten().all(|x| x.to_bits() == 0), "{sr} Hz");
        // The boost is at its cap (36 dB) in every band, and still nothing comes out.
        assert!(p.bands.iter().all(|b| b.b > 35.9), "{:?}", p.bands.iter().map(|b| b.b).collect::<Vec<_>>());
    }
}
