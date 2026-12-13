//! #815 / #816 probe: what an instance at the factory preset "Over the top" does to a percussive burst
//! after silence. Until #816 slice 1 the preset's values were the device's defaults, so this is what a
//! freshly inserted instance did before the maintainer's decision (2026-12-13): "Approve neutral
//! defaults for Multiband Dynamics. A freshly inserted instance should produce no audible change until
//! the musician adjusts a control or deliberately selects a preset. Keep Over the top as a named
//! preset, but tune and qualify it before release." Kept as the evidence of the former behavior: the
//! two printing probes print the numbers (`--nocapture`), and
//! `over_the_top_reproduces_the_former_overshoot` holds the former first-hit and later-hit peaks.
//! Time is counted in samples.

use super::{noise, over_the_top, run};
use crate::processor::Meters;
use crate::{BANDS, MultibandDynamics};
use alloc::vec;
use alloc::vec::Vec;

const SR: f32 = 48_000.0;

fn ms(n: f32) -> usize {
    (n * 0.001 * SR) as usize
}

fn db(x: f32) -> f32 {
    20.0 * x.max(1.0e-12).log10()
}

/// A kick-like burst: a 60 Hz sine with a 1 ms linear onset and an 80 ms exponential decay, plus a
/// broadband click (noise with a 0.7 ms decay over its first 3 ms) at half the sine's amplitude,
/// normalized so the burst's peak is `peak_dbfs`. 400 ms long.
fn kick(peak_dbfs: f32) -> Vec<f32> {
    kick_with(peak_dbfs, 0.5)
}

fn kick_with(peak_dbfs: f32, click_amount: f64) -> Vec<f32> {
    let n = ms(400.0);
    let click = noise(0x816, ms(3.0), 1.0);
    let mut x: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 / f64::from(SR);
            let onset = (t / 0.001).min(1.0);
            let body = onset * (-t / 0.080).exp() * (core::f64::consts::TAU * 60.0 * t).sin();
            let c = click.get(i).map_or(0.0, |&c| f64::from(c) * click_amount * (-t / 0.0007).exp());
            (body + c) as f32
        })
        .collect();
    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let g = 10f32.powf(peak_dbfs / 20.0) / peak;
    x.iter_mut().for_each(|v| *v *= g);
    x
}

/// Per-window maxima: output peak, per band max boost, max reduction, band in and out peaks.
#[derive(Default, Clone, Copy)]
struct Window {
    in_peak: f32,
    out_peak: f32,
    bands: [[f32; 4]; BANDS],
}

/// Runs `x` (mono, copied to two channels) through `p` in 32-frame blocks, folding meters into a
/// window per `hit_len` samples starting at each offset in `starts`.
fn render(p: &mut MultibandDynamics, x: &[f32], starts: &[usize], hit_len: usize) -> (Vec<f32>, Vec<Window>) {
    let mut io = vec![x.to_vec(), x.to_vec()];
    let mut wins = vec![Window::default(); starts.len()];
    let block = 32;
    let mut at = 0;
    let frames = x.len();
    while at < frames {
        let n = block.min(frames - at);
        {
            let mut views: Vec<&mut [f32]> = io.iter_mut().map(|c| &mut c[at..at + n]).collect();
            p.process(&mut views, n);
        }
        let m: Meters = *p.meters();
        for (w, &s) in wins.iter_mut().zip(starts) {
            if at + n > s && at < s + hit_len {
                for b in 0..BANDS {
                    for k in 0..4 {
                        w.bands[b][k] = w.bands[b][k].max(m.bands[b][k]);
                    }
                }
                for i in at.max(s)..(at + n).min(s + hit_len) {
                    w.in_peak = w.in_peak.max(x[i].abs());
                    w.out_peak = w.out_peak.max(io[0][i].abs());
                }
            }
        }
        at += n;
    }
    (io.swap_remove(0), wins)
}

/// An instance with "Over the top" selected deliberately.
fn fresh() -> MultibandDynamics {
    let mut p = MultibandDynamics::new();
    p.prepare(SR, 2);
    over_the_top(&mut p);
    p
}

fn print_window(label: &str, w: &Window) {
    std::println!(
        "{label}: in {:6.2} dBFS out {:6.2} dBFS change {:+6.2} dB | boost L/M/H {:5.1} {:5.1} {:5.1} | reduction L/M/H {:5.1} {:5.1} {:5.1} | band out-in L/M/H {:+6.1} {:+6.1} {:+6.1}",
        db(w.in_peak),
        db(w.out_peak),
        db(w.out_peak) - db(w.in_peak),
        w.bands[0][Meters::BOOST],
        w.bands[1][Meters::BOOST],
        w.bands[2][Meters::BOOST],
        w.bands[0][Meters::REDUCTION],
        w.bands[1][Meters::REDUCTION],
        w.bands[2][Meters::REDUCTION],
        db(w.bands[0][Meters::BAND_OUT]) - db(w.bands[0][Meters::BAND_IN]),
        db(w.bands[1][Meters::BAND_OUT]) - db(w.bands[1][Meters::BAND_IN]),
        db(w.bands[2][Meters::BAND_OUT]) - db(w.bands[2][Meters::BAND_IN]),
    );
}

/// 2 s of silence, then eight hits a quarter apart at 120 bpm (500 ms), at three levels.
#[test]
fn default_instance_repeated_hits_after_silence() {
    for (level, click) in [(-6.0f32, 0.5), (-12.0, 0.5), (-18.0, 0.5), (-6.0, 0.0)] {
        let k = kick_with(level, click);
        std::println!("click amount {click}");
        let lead = ms(2000.0);
        let gap = ms(500.0);
        let hits = 8;
        let mut x = vec![0.0f32; lead + hits * gap + ms(500.0)];
        let starts: Vec<usize> = (0..hits).map(|h| lead + h * gap).collect();
        for &s in &starts {
            for (i, v) in k.iter().enumerate() {
                if s + i < x.len() {
                    x[s + i] += v;
                }
            }
        }
        let mut p = fresh();
        // Boost states after the silence (the state the first hit meets).
        let mut pre = vec![vec![0.0f32; lead]; 2];
        run(&mut p, &mut pre, 32);
        std::println!(
            "level {level} dBFS: after 2 s silence boost state L/M/H {:.2} {:.2} {:.2} dB, reduction {:.2} {:.2} {:.2} dB",
            p.bands[0].b,
            p.bands[1].b,
            p.bands[2].b,
            p.bands[0].r,
            p.bands[1].r,
            p.bands[2].r
        );
        let mut p = fresh();
        let (out, wins) = render(&mut p, &x, &starts, gap);
        assert!(out.iter().all(|v| v.is_finite()));
        for (h, w) in wins.iter().enumerate() {
            print_window(&std::format!("  hit {}", h + 1), w);
        }
        // The first hit's output peak by time: where in the hit the peak lands and the output over
        // the first 1, 5, 20 and 50 ms against the input's own peak in the same span.
        let s = starts[0];
        for span in [1.0f32, 5.0, 20.0, 50.0, 100.0] {
            let e = s + ms(span);
            let ip = x[s..e].iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let op = out[s..e].iter().fold(0.0f32, |m, v| m.max(v.abs()));
            std::println!("  hit 1 first {span:5.0} ms: in {:6.2} out {:6.2} dBFS", db(ip), db(op));
        }
        let samples_over_0dbfs = out.iter().filter(|v| v.abs() > 1.0).count();
        std::println!("  samples over 0 dBFS (one channel): {samples_over_0dbfs}");
    }
}

/// One hit after 2 s of silence, then silence: per band, the time for the reduction to fall below
/// 1 dB and for the boost to come back within 1 dB of its silence value (36 dB); and, for a second
/// identical hit after gaps of 100 ms to 5 s, its output peak against the first hit's.
#[test]
fn default_instance_recovery_after_one_hit() {
    let level = -6.0f32;
    let k = kick(level);
    let lead = ms(2000.0);
    let mut p = fresh();
    let mut pre = vec![vec![0.0f32; lead]; 2];
    run(&mut p, &mut pre, 32);
    let mut hit = vec![k.clone(), k.clone()];
    run(&mut p, &mut hit, 32);
    // Track after the 400 ms burst ends, 1 ms at a time, up to 10 s.
    let silence_b: [f64; BANDS] = [36.0; BANDS];
    let mut r_done = [None; BANDS];
    let mut b_done = [None; BANDS];
    for step in 0..10_000 {
        let mut blk = vec![vec![0.0f32; ms(1.0)]; 2];
        run(&mut p, &mut blk, ms(1.0));
        for b in 0..BANDS {
            if r_done[b].is_none() && p.bands[b].r < 1.0 {
                r_done[b] = Some(step + 1);
            }
            if b_done[b].is_none() && silence_b[b] - p.bands[b].b < 1.0 {
                b_done[b] = Some(step + 1);
            }
        }
    }
    std::println!(
        "after one -6 dBFS hit (from the hit's end): reduction < 1 dB at L/M/H {:?} ms; boost within 1 dB of 36 dB at L/M/H {:?} ms",
        r_done,
        b_done
    );
    // Second-hit peak against the first after each gap (gap measured start to start).
    let first = {
        let mut p = fresh();
        let mut x = vec![0.0f32; lead];
        x.extend_from_slice(&k);
        let (out, _) = render(&mut p, &x, &[], 0);
        out[lead..].iter().fold(0.0f32, |m, v| m.max(v.abs()))
    };
    for gap_ms in [450.0f32, 500.0, 600.0, 750.0, 1000.0, 1500.0, 2000.0, 3000.0, 5000.0] {
        let mut p = fresh();
        let gap = ms(gap_ms);
        let mut x = vec![0.0f32; lead + gap + k.len()];
        for (i, v) in k.iter().enumerate() {
            x[lead + i] += v;
            x[lead + gap + i] += v;
        }
        let (out, w) = render(&mut p, &x, &[lead, lead + gap], k.len());
        let second = out[lead + gap..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let low = |w: &Window| db(w.bands[0][Meters::BAND_OUT]);
        std::println!(
            "  gap {gap_ms:5.0} ms: second hit peak {:6.2} dBFS vs first {:6.2} dBFS ({:+.2} dB); Low band out peak second {:6.2} vs first {:6.2} ({:+.2} dB)",
            db(second),
            db(first),
            db(second) - db(first),
            low(&w[1]),
            low(&w[0]),
            low(&w[1]) - low(&w[0])
        );
    }
}

/// Eight -6 dBFS kicks 500 ms apart after 2 s of silence (`click` the click's amount): the output peak
/// of the first hit and of the last, in dBFS.
fn first_and_last_hit(p: &mut MultibandDynamics, click: f64) -> (f32, f32, Vec<f32>, Vec<f32>) {
    let k = kick_with(-6.0, click);
    let (lead, gap, hits) = (ms(2000.0), ms(500.0), 8);
    let mut x = vec![0.0f32; lead + hits * gap];
    let starts: Vec<usize> = (0..hits).map(|h| lead + h * gap).collect();
    for &s in &starts {
        for (i, v) in k.iter().enumerate() {
            x[s + i] += v;
        }
    }
    let (out, wins) = render(p, &x, &starts, gap);
    (db(wins[0].out_peak), db(wins[hits - 1].out_peak), x, out)
}

/// "Over the top" selected deliberately reproduces the numbers measured on the former default
/// instance (#816, 48 kHz, the probe above at main 45f4f777): a -6 dBFS kick after silence comes out
/// at +20.82 dBFS on the first hit and +8.40 dBFS on later hits; with the click, +22.97 and +22.84.
#[test]
fn over_the_top_reproduces_the_former_overshoot() {
    for (click, first_want, last_want) in [(0.0, 20.82f32, 8.40f32), (0.5, 22.97, 22.84)] {
        let (first, last, _, _) = first_and_last_hit(&mut fresh(), click);
        std::println!("Over the top, click {click}: first hit {first:.3} dBFS, last {last:.3} dBFS");
        assert!((first - first_want).abs() <= 0.005, "click {click}: first hit {first} dBFS, former {first_want}");
        assert!((last - last_want).abs() <= 0.005, "click {click}: last hit {last} dBFS, former {last_want}");
    }
}
