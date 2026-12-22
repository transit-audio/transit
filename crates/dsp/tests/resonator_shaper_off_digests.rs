//! The Resonator with the shaper off throughout plays as it did before the shaper went per voice
//! (#780, ADR 0033 amendment 2026-12-07, decisions 10 and 12): a standalone driver that digests
//! the instrument's output through the public `Plugin` API only, so the same file runs on a
//! `git archive` copy of the base and on the head, and the two digest lists must be equal.
//!
//! Every model at polyphony 1, 2 and 4, at 44.1 and 48 kHz, with the shaper off, over a script with
//! chords, re-strikes, the pedal, CC 123, CC 120, a model change and a polyphony change and back,
//! controllers (wheel, bend, channel and poly pressure, rack macros): with no row; with sixteen rows
//! from every source to every destination (the 280 pairs spread over the 18 model and polyphony
//! cases of each rate); and with interacting rows (an envelope driving an LFO amount while that LFO
//! drives a macro; Random driving an LFO rate while that LFO drives Pan; Velocity into Level;
//! Velocity via the mod wheel into Level; Release velocity into Damping).
//!
//! An evidence driver, not a gate (ignored): run it by hand, on the base copy and on the head, each
//! in its own fresh target, and compare the two files:
//!
//! `RESONATOR_DIGESTS_OUT=<file> cargo test --locked -p transit-dsp --test resonator_shaper_off_digests -- --ignored`
//!
//! Its negative control: `RESONATOR_DIGESTS_SHAPER=1` renders the same with the shaper on, whose
//! digests must differ from the shaper-off ones.
// Its own test binary: its driver is run by name on two checkouts whose outputs are compared.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fmt::Write as _;
use transit_dsp::{Plugin, create};

const BLOCK: usize = 160;

/// FNV-1a over the bits of every sample.
fn digest(acc: &mut u64, xs: &[f32]) {
    for x in xs {
        for b in x.to_bits().to_le_bytes() {
            *acc ^= u64::from(b);
            *acc = acc.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
}

#[derive(Clone, Copy)]
enum Ev {
    On(u8, u8),
    Off(u8),
    Cc(u8, u8),
    Bend(u16),
    Pressure(u8),
    Poly(u8, u8),
    Param(&'static str, f32),
    Macros(f32),
}

/// The script, frames at 48 kHz scaled to the rate; `model` and `poly` are the case's choices (the
/// script switches away from them and back).
fn script(model: f32, poly: f32) -> Vec<(usize, Ev)> {
    let other_model = if model == 0.0 { 3.0 } else { 0.0 };
    let other_poly = if poly == 2.0 { 0.0 } else { 2.0 };
    vec![
        (0, Ev::On(60, 100)),
        (0, Ev::On(64, 90)),
        (0, Ev::On(67, 70)),
        (900, Ev::Cc(1, 70)),
        (1200, Ev::Poly(64, 90)),
        (1500, Ev::Pressure(60)),
        (2400, Ev::Off(60)),
        (3000, Ev::On(60, 40)),
        (3100, Ev::On(60, 120)),
        (3600, Ev::Off(60)),
        (4000, Ev::Cc(64, 127)),
        (4300, Ev::Off(64)),
        (4400, Ev::On(72, 110)),
        (4500, Ev::Off(72)),
        (5000, Ev::Bend(12_000)),
        (6000, Ev::Cc(64, 0)),
        (6400, Ev::Macros(0.6)),
        (7000, Ev::On(55, 127)),
        (7200, Ev::Poly(55, 40)),
        (7300, Ev::On(55, 60)),
        (7400, Ev::Poly(55, 100)),
        (8000, Ev::Cc(123, 0)),
        (8000, Ev::On(62, 90)),
        (9000, Ev::Off(62)),
        (9600, Ev::Param("model", other_model)),
        (9700, Ev::On(48, 100)),
        (11_000, Ev::Param("model", model)),
        (11_100, Ev::On(50, 80)),
        (12_000, Ev::Param("polyphony", other_poly)),
        (12_100, Ev::On(53, 100)),
        (13_500, Ev::Param("polyphony", poly)),
        (13_600, Ev::On(57, 110)),
        (13_600, Ev::On(61, 30)),
        (15_000, Ev::Cc(120, 0)),
        (15_100, Ev::On(59, 100)),
        (16_000, Ev::Cc(121, 0)),
        (17_000, Ev::Off(57)),
        (17_000, Ev::Off(61)),
        (17_000, Ev::Off(59)),
        (18_000, Ev::On(65, 100)),
        (19_000, Ev::Off(65)),
    ]
}

const FRAMES_48K: usize = 26_000;

/// The rows of a configuration: (source, via, destination, amount %, curve).
type Rows = Vec<(usize, usize, usize, f32, usize)>;

/// Every source (1..=20) to every destination (1..=14): pair `n` of 280, sixteen per case.
fn all_pairs(case: usize) -> Rows {
    (0..16)
        .map(|r| {
            let n = (case * 16 + r) % 280;
            let (source, dest) = (n % 20 + 1, n / 20 + 1);
            let amount = if r.is_multiple_of(2) { 30.0 } else { -25.0 };
            (source, if r.is_multiple_of(5) { 10 } else { 0 }, dest, amount, r % 5)
        })
        .collect()
}

/// The interacting rows (sources: 1 LFO 1, 2 LFO 2, 3 Amp env, 5 Velocity, 7 Release velocity,
/// 10 Mod wheel, 12 Random; destinations: 2 Structure, 4 Damping, 6 Level, 11 LFO 2 rate, 12 LFO 1
/// amount, 14 Pan).
fn interacting() -> Rows {
    vec![
        (3, 0, 12, 60.0, 0),
        (1, 0, 2, 40.0, 0),
        (12, 0, 11, 70.0, 0),
        (2, 0, 14, 80.0, 2),
        (5, 0, 6, -50.0, 0),
        (5, 10, 6, 40.0, 1),
        (7, 0, 4, 45.0, 0),
    ]
}

fn render(sr: f32, model: usize, poly: usize, rows: &Rows, shaper: bool) -> u64 {
    let mut p: Box<dyn Plugin> = create("resonator").unwrap();
    for (id, v) in [("model", model as f32), ("polyphony", poly as f32), ("damping", 75.0), ("level", 0.0), ("spread", 70.0)] {
        assert!(p.set_param(id, v), "{id}");
    }
    assert!(p.set_param("shaper", if shaper { 1.0 } else { 0.0 }));
    for (id, v) in [("amp_release", 6.5), ("cutoff", 1200.0), ("resonance", 30.0), ("filter_env_amount", 40.0), ("lfo1_rate", 5.0)] {
        assert!(p.set_param(id, v), "{id}");
    }
    for (r, &(source, via, dest, amount, curve)) in rows.iter().enumerate() {
        let n = r + 1;
        for (field, v) in [("source", source as f32), ("via", via as f32), ("dest", dest as f32), ("amount", amount), ("curve", curve as f32)] {
            assert!(p.set_param(&format!("mod{n}_{field}"), v), "mod{n}_{field}");
        }
    }
    p.prepare(sr, BLOCK, 2);
    let scale = f64::from(sr) / 48_000.0;
    let mut events: Vec<(usize, Ev)> = script(model as f32, poly as f32).into_iter().map(|(at, e)| ((at as f64 * scale) as usize, e)).collect();
    events.sort_by_key(|(at, _)| *at);
    let frames = (FRAMES_48K as f64 * scale) as usize;
    let mut io = vec![vec![0.0f32; BLOCK]; 2];
    let mut acc = 0xcbf2_9ce4_8422_2325u64;
    let mut pos = 0;
    let mut loud = 0.0f32;
    while pos < frames {
        let n = BLOCK.min(frames - pos);
        for (at, e) in events.iter().filter(|(at, _)| (pos..pos + n).contains(at)) {
            let off = at - pos;
            match *e {
                Ev::On(k, v) => p.note_on(off, k, v),
                Ev::Off(k) => p.note_off(off, k),
                Ev::Cc(c, v) => p.midi(off, [0xB0, c, v]),
                Ev::Bend(v) => p.midi(off, [0xE0, (v & 0x7F) as u8, (v >> 7) as u8]),
                Ev::Pressure(v) => p.midi(off, [0xD0, v, 0]),
                Ev::Poly(k, v) => p.midi(off, [0xA0, k, v]),
                Ev::Param(id, v) => assert!(p.set_param(id, v), "{id}"),
                Ev::Macros(x) => p.set_rack_macros(&[x, 1.0 - x, x * 0.5, 0.2, 0.0, 1.0, x, 0.3]),
            }
        }
        p.process(&mut io, n);
        for c in &io {
            digest(&mut acc, &c[..n]);
            loud = c[..n].iter().fold(loud, |m, x| m.max(x.abs()));
        }
        pos += n;
    }
    assert!(loud > 1e-3 && loud.is_finite(), "model {model} polyphony {poly} at {sr}: silent or not finite");
    acc
}

#[test]
#[ignore = "evidence driver: run by hand on the base and the head (module docs)"]
fn shaper_off_digests() {
    let shaper = std::env::var("RESONATOR_DIGESTS_SHAPER").is_ok_and(|v| v == "1");
    let mut out = String::new();
    for sr in [44_100.0f32, 48_000.0] {
        let mut case = 0;
        for model in 0..6 {
            for poly in 0..3 {
                for (name, rows) in [("none", Vec::new()), ("all_pairs", all_pairs(case)), ("interacting", interacting())] {
                    let d = render(sr, model, poly, &rows, shaper);
                    writeln!(out, "{sr} model={model} polyphony={poly} rows={name} {d:016x}").unwrap();
                }
                case += 1;
            }
        }
    }
    print!("{out}");
    if let Ok(path) = std::env::var("RESONATOR_DIGESTS_OUT") {
        std::fs::write(path, &out).unwrap();
    }
}
