//! What the knob markers' live modulation (#653) costs the Macro Oscillator per host block:
//! `cargo run --release --locked -p transit-dsp --example live_mod_bench`.
//!
//! One instance at 48 kHz in 256-frame blocks, four held voices, the shaper on and all sixteen
//! matrix rows active (LFO, envelope and controller sources onto every destination), so the newest
//! voice's sums are folded every 12 frames. Prints the median and minimum of `RUNS` runs of
//! `SECONDS` of audio each, in microseconds per block and percent of one core. Run it on the
//! commit before #653 and on #653's head, interleaved, to read the difference; with `--publish`
//! it also times `Plugin::live_modulation` (the per-block copy the mix hands to the scope tap).
use std::time::Instant;
use transit_dsp::Plugin;

const SR: f32 = 48_000.0;
const BLOCK: usize = 256;
const SECONDS: usize = 10;
const RUNS: usize = 7;

fn instance() -> Box<dyn Plugin> {
    let mut p = transit_dsp::create("macro_oscillator").expect("the Macro Oscillator");
    let mut set = |id: String, v: f32| assert!(p.set_param(&id, v), "{id}");
    set("voices".into(), 7.0);
    set("model".into(), 8.0);
    set("shaper".into(), 1.0);
    for n in 1..=16usize {
        set(format!("mod{n}_source"), (1 + (n * 7) % 12) as f32);
        set(format!("mod{n}_dest"), (1 + (n * 5) % 14) as f32);
        set(format!("mod{n}_amount"), 20.0 + n as f32);
    }
    p.prepare(SR, BLOCK, 2);
    for key in [48, 55, 60, 64] {
        p.note_on(0, key, 100);
    }
    p
}

/// Microseconds per block over one run.
fn run(publish: bool) -> f64 {
    let mut p = instance();
    let mut io = vec![vec![0.0f32; BLOCK]; 2];
    let blocks = SECONDS * SR as usize / BLOCK;
    let mut sink = 0.0f32;
    let t0 = Instant::now();
    for _ in 0..blocks {
        p.process(&mut io, BLOCK);
        if publish {
            sink += publish_once(&*p);
        }
    }
    let us = t0.elapsed().as_secs_f64() * 1e6 / blocks as f64;
    std::hint::black_box(sink);
    us
}

fn publish_once(p: &dyn Plugin) -> f32 {
    let mut out = transit_dsp::LiveMod::default();
    if p.live_modulation(&mut out) { out.now[3] } else { 0.0 }
}

fn main() {
    let publish = std::env::args().any(|a| a == "--publish");
    let mut us: Vec<f64> = (0..RUNS).map(|_| run(publish)).collect();
    us.sort_by(f64::total_cmp);
    let budget = BLOCK as f64 / f64::from(SR) * 1e6;
    let (median, min) = (us[RUNS / 2], us[0]);
    println!(
        "macro_oscillator, 4 voices, 16 rows, shaper on{}: median {median:.2} us per {BLOCK}-frame block ({:.3}% of one core), min {min:.2} us ({:.3}%)",
        if publish { ", with live_modulation each block" } else { "" },
        median / budget * 100.0,
        min / budget * 100.0
    );
}
