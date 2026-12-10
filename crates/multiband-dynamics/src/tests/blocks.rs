//! Block-size independence and sample-rate scaling (decisions 8 and 14). The same input at block sizes
//! 1, 7, 32, 64, 512 and 4096 gives bit-identical output and identical end state, with the crossover
//! and Time smoothers moving through the render; parameter changes at the same absolute frames give
//! the same render whatever the block size. And the device's timing and steady levels do not depend on
//! the sample rate.

use super::{fingerprint, noise, prepared, run};
use crate::{BandControl, Control, MultibandDynamics};
use alloc::vec::Vec;

const SIZES: [usize; 6] = [1, 7, 32, 64, 512, 4096];

/// Stereo noise whose level steps every 3000 frames over 60 dB, so both curves and both ballistics
/// work.
fn input(frames: usize) -> Vec<Vec<f32>> {
    let levels = [0.9f32, 0.002, 0.3, 0.0005, 0.6, 0.01];
    (0..2).map(|c| noise(11 + c, frames, 1.0).into_iter().enumerate().map(|(i, x)| x * levels[(i / 3000) % levels.len()]).collect()).collect()
}

fn moving(sr: f32) -> MultibandDynamics {
    let mut p = prepared(sr, 2);
    p.set(Control::XoverLow, 400.0);
    p.set(Control::XoverHigh, 6_000.0);
    p.set(Control::Time, 4.0);
    p
}

#[test]
fn every_block_size_gives_the_same_output_and_end_state() {
    for sr in [48_000.0f32, 192_000.0] {
        let frames = 20_000;
        let mut reference = None;
        for block in SIZES {
            let mut p = moving(sr);
            let mut io = input(frames);
            run(&mut p, &mut io, block);
            let print = fingerprint(&p);
            match &reference {
                None => reference = Some((io, print)),
                Some((ref_io, ref_print)) => {
                    for (c, (a, b)) in ref_io.iter().zip(&io).enumerate() {
                        for (n, (x, y)) in a.iter().zip(b).enumerate() {
                            assert_eq!(x.to_bits(), y.to_bits(), "{sr} Hz block {block}: channel {c} frame {n}");
                        }
                    }
                    assert_eq!(ref_print, &print, "{sr} Hz block {block}: end state differs");
                }
            }
        }
    }
}

#[test]
fn parameter_changes_at_the_same_frames_give_the_same_render_at_any_block_size() {
    let frames = 16_384;
    let changes: [(usize, Control, f32); 4] = [
        (4_096, Control::Band(1, BandControl::DownThreshold), -40.0),
        (8_192, Control::XoverLow, 1_000.0),
        (8_192, Control::Band(0, BandControl::Solo), 1.0),
        (12_288, Control::Depth, 30.0),
    ];
    let mut reference: Option<(Vec<Vec<f32>>, Vec<u64>)> = None;
    for block in [1usize, 32, 512, 4096] {
        let mut p = prepared(48_000.0, 2);
        let mut io = input(frames);
        let mut at = 0;
        while at < frames {
            for &(frame, c, v) in &changes {
                if frame == at {
                    p.set(c, v);
                }
            }
            let mut views: Vec<&mut [f32]> = io.iter_mut().map(|ch| &mut ch[at..at + block]).collect();
            p.process(&mut views, block);
            at += block;
        }
        let print = fingerprint(&p);
        match &reference {
            None => reference = Some((io, print)),
            Some((ref_io, ref_print)) => {
                assert!(ref_io.iter().zip(&io).all(|(a, b)| a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())), "block {block}");
                assert_eq!(ref_print, &print, "block {block}");
            }
        }
    }
}

/// A 1 kHz tone at -6 dBFS (in the mid band) at `sr`, processed in 1 ms blocks; returns the mid
/// band's reduction after each millisecond and the output's peak over the last 100 ms.
fn tone_run(sr: f32) -> (Vec<f32>, f32) {
    let ms = (sr / 1000.0) as usize;
    let mut p = prepared(sr, 1);
    let mut io = alloc::vec![super::sine(1_000.0, 0.5, f64::from(sr), ms * 600)];
    let mut red = Vec::new();
    for k in 0..600 {
        let mut view = [&mut io[0][k * ms..(k + 1) * ms]];
        p.process(&mut view, ms);
        red.push(p.bands[1].r as f32);
    }
    let peak = io[0][ms * 500..].iter().fold(0.0f32, |m, x| m.max(x.abs()));
    (red, peak)
}

#[test]
fn timing_and_steady_level_do_not_depend_on_the_sample_rate() {
    let (red48, peak48) = tone_run(48_000.0);
    let last48 = *red48.last().unwrap();
    let reach48 = red48.iter().position(|&r| r >= 0.632 * last48).unwrap();
    for sr in [44_100.0f32, 96_000.0, 192_000.0] {
        let (red, peak) = tone_run(sr);
        let last = *red.last().unwrap();
        assert!((last - last48).abs() <= 0.1, "{sr} Hz: steady reduction {last} dB vs {last48} dB at 48 kHz");
        let reach = red.iter().position(|&r| r >= 0.632 * last).unwrap();
        assert!(reach.abs_diff(reach48) <= 1, "{sr} Hz: 63.2% after {reach} ms vs {reach48} ms at 48 kHz");
        let db = 20.0 * (peak / peak48).log10();
        assert!(db.abs() <= 0.1, "{sr} Hz: steady output peak {db} dB from 48 kHz's");
    }
}
