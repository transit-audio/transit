//! Hostile input, silence and denormals (decisions 8, 10 and 14): NaN and infinity in the input give
//! finite output and the state a run with zeros there gives; runs of 1e-30, and 30 seconds of a
//! full-scale tone in every band followed by 30 seconds of silence, leave no subnormal value in any
//! state; silence in gives exactly zero out with the full boost dialed in.

use super::{fingerprint, noise, prepared, run, sine};
use crate::processor::E_FLOOR;
use crate::{BandControl, Control, MultibandDynamics};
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
fn tiny_input_never_reaches_the_split_states() {
    // Normal f32 values just above the smallest normal (1.18e-38) whose products inside the split would
    // be subnormal: the split's flush (1e-25) keeps every integrator state at exactly zero, so no
    // subnormal arithmetic follows. Without the flush the states hold values near 1e-38 and below.
    let mut p = prepared(48_000.0, 2);
    // Magnitudes 1.2e-38 to 4.1e-37, every one a normal f32, with the noise's signs.
    let mut io: Vec<Vec<f32>> =
        (0..2).map(|c| noise(21 + c, 48_000, 1.0).into_iter().map(|x| (1.2e-38 + x.abs() * 4.0e-37).copysign(x)).collect()).collect();
    assert!(io.iter().flatten().all(|x| x.is_normal()));
    run(&mut p, &mut io, 512);
    for (c, ch) in p.split.iter().enumerate() {
        for (k, s) in ch.s.iter().enumerate() {
            assert!(s.ic1 == 0.0 && s.ic2 == 0.0, "channel {c} section {k}: {:e} {:e}", s.ic1, s.ic2);
        }
    }
    assert_no_subnormal(&p, "after tiny input");
}

#[test]
fn a_huge_finite_input_keeps_the_output_finite_and_the_device_recovers() {
    // Every gain at its top (Input, the band Gains and Output +24 dB) and the boost at its cap after a
    // second of silence; then a burst near f32::MAX. The input clamp keeps every state finite, and the
    // device recovers without a reset: after the burst its gain reduction comes back to a fresh device's.
    let sr = 48_000.0f32;
    let setup = |p: &mut MultibandDynamics| {
        p.set(Control::Input, 24.0);
        p.set(Control::Output, 24.0);
        for b in 0..3 {
            p.set(Control::Band(b, BandControl::Gain), 24.0);
        }
        p.reset();
    };
    let mut p = prepared(sr, 2);
    setup(&mut p);
    let mut io = alloc::vec![alloc::vec![0.0f32; 48_000]; 2];
    run(&mut p, &mut io, 512);
    let burst: Vec<f32> = (0..2_000).map(|i| if i % 2 == 0 { f32::MAX } else { -f32::MAX }).collect();
    let mut io = alloc::vec![burst.clone(), burst];
    run(&mut p, &mut io, 512);
    assert!(io.iter().flatten().all(|x| x.is_finite()), "the burst gave a non-finite output");
    assert_no_subnormal(&p, "after the burst");
    assert!(p.bands.iter().all(|b| b.env.is_finite() && b.r.is_finite() && b.b.is_finite()));
    // Recovery: four seconds of a -20 dBFS tone into this device and into a fresh one.
    let mut fresh = prepared(sr, 2);
    setup(&mut fresh);
    let tone = sine(1_000.0, 0.1, 48_000.0, 4 * 48_000);
    let (mut a, mut b) = (alloc::vec![tone.clone(), tone.clone()], alloc::vec![tone.clone(), tone]);
    run(&mut p, &mut a, 512);
    run(&mut fresh, &mut b, 512);
    assert!(a.iter().flatten().all(|x| x.is_finite()));
    let (ga, gb) = (p.meters().max_reduction_db(), fresh.meters().max_reduction_db());
    assert!((ga - gb).abs() < 0.1, "reduction after recovery {ga} dB, fresh {gb} dB");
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
        // The boost is at its cap (36 dB) in every band and never past it (the Low band's uncapped
        // target in silence is 69.3 dB), and still nothing comes out.
        assert!(p.bands.iter().all(|b| b.b > 35.9 && b.b <= 36.0), "{:?}", p.bands.iter().map(|b| b.b).collect::<Vec<_>>());
    }
}
