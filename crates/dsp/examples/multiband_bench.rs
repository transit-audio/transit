//! Multiband Dynamics against the Compressor/Limiter (ADR 0053 decision 11: at most four times its
//! cost, stereo at 48 kHz, same block size): `cargo run --release -p transit-dsp --example
//! multiband_bench`. A recorded wall-clock measurement, not a gate. A third run sweeps both crossovers
//! all the time (automation's worst case for the coefficient updates). The two run interleaved, five
//! rounds each, and the minimum of each is printed. The device is built directly. Since #816 a new
//! instance is neutral (the dry path, the split still running); the Over the top row and the sweep run
//! the processed path.
use std::time::Instant;

use transit_dsp::Plugin;
use transit_dsp::plugins::dynamics::Compressor;
use transit_dsp::plugins::multiband::MultibandDynamics;

const SR: f32 = 48_000.0;
const BLOCK: usize = 512;
const SECS: usize = 10;

fn time(p: &mut dyn Plugin) -> f64 {
    time_with(p, false)
}

/// With `sweep`, automation moves both crossovers every block (a new target each block, so both glide
/// for the whole run): the worst case for the coefficient updates.
fn time_with(p: &mut dyn Plugin, sweep: bool) -> f64 {
    p.prepare(SR, BLOCK, 2);
    let mut io = vec![vec![0.0f32; BLOCK]; 2];
    let mut ph = 0.0f32;
    let t0 = Instant::now();
    for k in 0..(SECS * 48_000 / BLOCK) {
        let level = if (k / 40) % 2 == 0 { 0.5 } else { 0.005 };
        if sweep {
            let t = (k as f32 * 0.05).sin() * 0.5 + 0.5;
            p.set_param("xover_low", 60.0 + 900.0 * t);
            p.set_param("xover_high", 2_000.0 + 10_000.0 * t);
        }
        for c in io.iter_mut() {
            for x in c.iter_mut() {
                ph += 0.031;
                *x = ph.sin() * level;
            }
        }
        p.process(&mut io, BLOCK);
    }
    t0.elapsed().as_secs_f64() / SECS as f64 * 100.0
}

/// An instance with Over the top's Depth and ratios (the active path; a new instance is neutral, #816).
fn over_the_top() -> MultibandDynamics {
    let mut p = MultibandDynamics::new();
    p.set_param("depth", 100.0);
    for band in ["low", "mid", "high"] {
        p.set_param(&format!("{band}_ratio_down"), 8.0);
        p.set_param(&format!("{band}_ratio_up"), 3.0);
    }
    p
}

fn main() {
    let (mut comp, mut multi, mut active, mut swept) = (f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::INFINITY);
    for _ in 0..5 {
        comp = comp.min(time(&mut Compressor::new()));
        multi = multi.min(time(&mut MultibandDynamics::new()));
        active = active.min(time(&mut over_the_top()));
        swept = swept.min(time_with(&mut over_the_top(), true));
    }
    println!("compressor          {comp:>7.3}% of one core (stereo, 48 kHz, {BLOCK}-frame blocks, min of 5)");
    println!("multiband_dynamics  {multi:>7.3}% of one core (a new instance: neutral, the dry path)");
    println!("  Over the top      {active:>7.3}% of one core ({:.2}x the Compressor)", active / comp);
    println!("ratio               {:>7.2}x (target at most 4x)", multi / comp);
    println!("crossovers swept    {swept:>7.3}% of one core ({:.2}x the Compressor; both crossovers gliding all the time)", swept / comp);
}
