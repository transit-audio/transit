//! Multiband Dynamics against the Compressor/Limiter (ADR 0053 decision 11: at most four times its
//! cost, stereo at 48 kHz, same block size): `cargo run --release -p transit-dsp --example
//! multiband_bench`. A recorded wall-clock measurement, not a gate. The two run interleaved, five
//! rounds each, and the minimum of each is printed. The device is built directly: it is not in the
//! registry until its panel lands.
use std::time::Instant;

use transit_dsp::Plugin;
use transit_dsp::plugins::dynamics::Compressor;
use transit_dsp::plugins::multiband::MultibandDynamics;

const SR: f32 = 48_000.0;
const BLOCK: usize = 512;
const SECS: usize = 10;

fn time(p: &mut dyn Plugin) -> f64 {
    p.prepare(SR, BLOCK, 2);
    let mut io = vec![vec![0.0f32; BLOCK]; 2];
    let mut ph = 0.0f32;
    let t0 = Instant::now();
    for k in 0..(SECS * 48_000 / BLOCK) {
        let level = if (k / 40) % 2 == 0 { 0.5 } else { 0.005 };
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

fn main() {
    let (mut comp, mut multi) = (f64::INFINITY, f64::INFINITY);
    for _ in 0..5 {
        comp = comp.min(time(&mut Compressor::new()));
        multi = multi.min(time(&mut MultibandDynamics::new()));
    }
    println!("compressor          {comp:>7.3}% of one core (stereo, 48 kHz, {BLOCK}-frame blocks, min of 5)");
    println!("multiband_dynamics  {multi:>7.3}% of one core");
    println!("ratio               {:>7.2}x (target at most 4x)", multi / comp);
}
