//! Multiband Dynamics as a device (ADR 0053 slice 2, #448): the parameter table against the core's
//! ranges and defaults, routing every parameter to the core at the same frame, block-size
//! independence through the `Plugin` interface, the parameter-value round trip a saved session makes,
//! the meter hook, the crossover spacing check and zero latency. Renders are compared in process.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use transit_dsp::plugins::multiband::{MULTIBAND_INFO, MULTIBAND_PARAMS, MultibandDynamics};
use transit_dsp::{BandMeters, Plugin, Unit, builtin_check_param};
use transit_multiband_dynamics::{self as core, Control};

fn noise(seed: u32, n: usize, amp: f32) -> Vec<f32> {
    let mut s = seed;
    (0..n)
        .map(|i| {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let level = [1.0f32, 0.003, 0.4, 0.0008][(i / 2_500) % 4];
            ((s >> 8) as i32 - (1 << 23)) as f32 / (1 << 23) as f32 * amp * level
        })
        .collect()
}

fn stereo(n: usize) -> Vec<Vec<f32>> {
    vec![noise(5, n, 0.9), noise(6, n, 0.9)]
}

fn run(p: &mut dyn Plugin, io: &mut [Vec<f32>], block: usize) {
    let frames = io[0].len();
    let mut at = 0;
    let mut buf: Vec<Vec<f32>> = io.iter().map(|_| vec![0.0; block]).collect();
    while at < frames {
        let n = block.min(frames - at);
        for (b, c) in buf.iter_mut().zip(io.iter()) {
            b[..n].copy_from_slice(&c[at..at + n]);
        }
        p.process(&mut buf, n);
        for (b, c) in buf.iter().zip(io.iter_mut()) {
            c[at..at + n].copy_from_slice(&b[..n]);
        }
        at += n;
    }
}

/// A factory preset file's parameter values by id, as the file lists them (before any default filling).
fn preset_file(text: &str) -> BTreeMap<String, f32> {
    let v: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(v["plugin"], "multiband_dynamics");
    v["params"].as_object().unwrap().iter().map(|(k, x)| (k.clone(), x.as_f64().unwrap() as f32)).collect()
}

const OVER_THE_TOP: &str = include_str!("../../../../assets/presets/multiband_dynamics/Over the top.json");
const NEUTRAL: &str = include_str!("../../../../assets/presets/multiband_dynamics/Neutral.json");

/// The factory preset "Over the top" as shipped: its parameter values by id.
fn over_the_top_values() -> BTreeMap<String, f32> {
    preset_file(OVER_THE_TOP)
}

/// Selects "Over the top" deliberately (every parameter set, as a preset recall does), then resets. The
/// tests that exercise the dynamics use it: since #816 a new instance is neutral (the maintainer,
/// 2026-12-13: "A freshly inserted instance should produce no audible change until the musician adjusts
/// a control or deliberately selects a preset.").
fn over_the_top(p: &mut MultibandDynamics) {
    let values = over_the_top_values();
    assert_eq!(values.len(), MULTIBAND_PARAMS.len());
    for (id, v) in &values {
        assert!(p.set_param(id, *v), "{id}");
    }
    p.reset();
}

fn fingerprint(p: &dyn Plugin) -> Vec<u64> {
    #[derive(Default)]
    struct Words(Vec<u64>);
    impl std::hash::Hasher for Words {
        fn write(&mut self, bytes: &[u8]) {
            self.0.extend(bytes.iter().map(|&b| u64::from(b)));
        }
        fn write_u64(&mut self, w: u64) {
            self.0.push(w);
        }
        fn finish(&self) -> u64 {
            0
        }
    }
    let mut h = Words::default();
    p.fingerprint(&mut transit_state_record::Writer::new(&mut h));
    h.0
}

#[test]
fn the_table_is_the_records_thirty_five_parameters_with_the_cores_ranges() {
    assert_eq!(MULTIBAND_INFO.id, "multiband_dynamics");
    assert_eq!(MULTIBAND_INFO.name, "Multiband Dynamics");
    assert!(MULTIBAND_INFO.short_name.len() <= 8);
    assert!(!MULTIBAND_INFO.is_instrument && MULTIBAND_INFO.audiosuite);
    assert_eq!(MULTIBAND_PARAMS.len(), 35);
    let mut ids = std::collections::HashSet::new();
    for (p, c) in MULTIBAND_PARAMS.iter().zip(Control::ALL) {
        assert!(ids.insert(p.id), "{} twice", p.id);
        let r = c.range();
        assert_eq!((p.min, p.max, p.default), (r.min, r.max, c.default_value()), "{}", p.id);
    }
    let ids: Vec<_> = MULTIBAND_PARAMS.iter().map(|p| p.id).collect();
    assert_eq!(
        &ids[..17],
        &[
            "depth",
            "time",
            "downward",
            "upward",
            "input",
            "output",
            "xover_low",
            "xover_high",
            "low_thr_down",
            "low_thr_up",
            "low_ratio_down",
            "low_ratio_up",
            "low_attack",
            "low_release",
            "low_gain",
            "low_solo",
            "low_on"
        ]
    );
    assert!(ids[17..26].iter().all(|id| id.starts_with("mid_")) && ids[26..].iter().all(|id| id.starts_with("high_")));
    let time = MULTIBAND_INFO.param("time").unwrap();
    assert_eq!(time.unit, Unit::None);
    assert!((time.from_normalized(0.5) - 1.0).abs() < 1e-6, "Time is x1.00 at the center");
    // In the registry since the panel's first installment (ADR 0053 slice 3a), its default preset named.
    assert!(transit_dsp::create("multiband_dynamics").is_some());
    // A fresh insert names "Neutral" since #816 (it named "Over the top", then the defaults).
    assert_eq!(transit_dsp::builtin_default_preset("multiband_dynamics"), Some("Neutral"));
    assert_eq!(transit_dsp::builtin_default_preset("compressor"), None, "no other device names one");
    assert_eq!(MultibandDynamics::new().latency(), 0);
}

#[test]
fn every_parameter_reaches_the_core_at_the_same_frame() {
    let values: Vec<f32> = MULTIBAND_PARAMS.iter().enumerate().map(|(i, p)| p.from_normalized((i * 5 % 9) as f32 / 8.0)).collect();
    let mut dev = MultibandDynamics::new();
    let mut raw = core::MultibandDynamics::new();
    raw.prepare(48_000.0, 2);
    let input = stereo(12_000);
    let (mut a, mut b) = (input.clone(), input);
    for (k, (p, c)) in MULTIBAND_PARAMS.iter().zip(Control::ALL).enumerate() {
        let at = k * 300;
        assert!(dev.set_param(p.id, values[k]));
        raw.set(c, values[k]);
        let (mut da, mut db) =
            (vec![a[0][at..at + 300].to_vec(), a[1][at..at + 300].to_vec()], vec![b[0][at..at + 300].to_vec(), b[1][at..at + 300].to_vec()]);
        dev.process(&mut da, 300);
        raw.process(&mut db, 300);
        for ch in 0..2 {
            a[ch][at..at + 300].copy_from_slice(&da[ch]);
            b[ch][at..at + 300].copy_from_slice(&db[ch]);
        }
    }
    assert!(a.iter().zip(&b).all(|(x, y)| x.iter().zip(y).all(|(p, q)| p.to_bits() == q.to_bits())));
    assert!(!dev.set_param("no_such_param", 1.0));
    // NaN reads as the default: Depth's is 0 % since #816 (a new instance is neutral; it was 100 %).
    assert!(dev.set_param("depth", f32::NAN));
    assert_eq!(dev.param("depth"), Some(Control::Depth.default_value()));
    assert_eq!(Control::Depth.default_value(), 0.0);
    assert!(dev.set_param("xover_high", 1.0e9));
    assert_eq!(dev.param("xover_high"), Some(16_000.0));
}

#[test]
fn the_device_renders_the_same_at_every_block_size() {
    let mut reference: Option<(Vec<Vec<f32>>, Vec<u64>)> = None;
    for block in [1usize, 7, 32, 64, 512, 4096] {
        let mut p = MultibandDynamics::new();
        p.prepare(48_000.0, block, 2);
        over_the_top(&mut p);
        assert!(p.set_param("xover_low", 400.0) && p.set_param("xover_high", 6_000.0) && p.set_param("time", 4.0));
        let mut io = stereo(20_000);
        run(&mut p, &mut io, block);
        let print = fingerprint(&p);
        match &reference {
            None => reference = Some((io, print)),
            Some((r, rp)) => {
                assert!(r.iter().zip(&io).all(|(x, y)| x.iter().zip(y).all(|(p, q)| p.to_bits() == q.to_bits())), "block {block}");
                assert_eq!(rp, &print, "block {block}");
            }
        }
    }
}

#[test]
fn saved_parameter_values_restore_the_same_device() {
    let mut a = MultibandDynamics::new();
    for (i, p) in MULTIBAND_PARAMS.iter().enumerate() {
        assert!(a.set_param(p.id, p.from_normalized((i * 3 % 7) as f32 / 6.0)));
    }
    // What a session stores for a built-in: its parameter values by id.
    let saved: BTreeMap<String, f32> = MULTIBAND_PARAMS.iter().map(|p| (p.id.to_string(), a.param(p.id).unwrap())).collect();
    let mut b = MultibandDynamics::new();
    for (id, v) in &saved {
        assert!(b.set_param(id, *v));
    }
    a.prepare(44_100.0, 256, 2);
    b.prepare(44_100.0, 256, 2);
    assert_eq!(fingerprint(&a), fingerprint(&b));
    let (mut x, mut y) = (stereo(8_000), stereo(8_000));
    run(&mut a, &mut x, 256);
    run(&mut b, &mut y, 256);
    assert_eq!(x, y);
    assert!(a.save_state().is_none(), "a built-in's state is its parameters");
}

#[test]
fn the_meter_hook_reports_the_cores_block_values() {
    let mut p = MultibandDynamics::new();
    over_the_top(&mut p);
    let mut io = stereo(4_096);
    run(&mut p, &mut io, 1_024);
    let mut m = BandMeters::default();
    assert!(p.band_meters(&mut m));
    assert_eq!(m.bands, p.core().meters().bands);
    assert_eq!(m.io, p.core().meters().io);
    assert_eq!(p.gain_reduction_db(), m.bands.iter().map(|b| b[1]).fold(0.0, f32::max));
    assert!(p.gain_reduction_db() > 0.0);
    assert!(m.bands.iter().flatten().chain(m.io.iter().flatten()).all(|v| v.is_finite() && *v >= 0.0));
    // Other devices have none.
    let mut comp = transit_dsp::create("compressor").unwrap();
    comp.process(&mut io, 1_024);
    assert!(!comp.band_meters(&mut m));
}

#[test]
fn a_crossover_write_that_breaks_the_octave_is_refused_naming_the_limit() {
    let id = MULTIBAND_INFO.id;
    let mut stored = BTreeMap::new();
    // Defaults 90 Hz and 2.5 kHz: every Mid · High in range (200 Hz up) keeps the octave.
    assert_eq!(builtin_check_param(id, &stored, "xover_high", 200.0), Ok(()));
    stored.insert("xover_low".to_string(), 150.0);
    assert_eq!(
        builtin_check_param(id, &stored, "xover_high", 250.0),
        Err("Mid · High must be at least 300 Hz, one octave above Low · Mid".to_string())
    );
    stored.insert("xover_low".to_string(), 1_000.0);
    assert_eq!(
        builtin_check_param(id, &stored, "xover_high", 1_500.0),
        Err("Mid · High must be at least 2000 Hz, one octave above Low · Mid".to_string())
    );
    assert_eq!(builtin_check_param(id, &stored, "xover_high", 2_000.0), Ok(()));
    assert_eq!(
        builtin_check_param(id, &stored, "xover_low", 1_300.0),
        Err("Low · Mid must be at most 1250 Hz, one octave below Mid · High".to_string())
    );
    assert_eq!(builtin_check_param(id, &stored, "xover_low", 1_250.0), Ok(()));
    // Values are clamped first: a Low · Mid of 1 Hz is 30 Hz, always fine.
    assert_eq!(builtin_check_param(id, &stored, "xover_low", 1.0), Ok(()));
    // Other parameters and other devices are never refused.
    assert_eq!(builtin_check_param(id, &stored, "depth", 0.0), Ok(()));
    assert_eq!(builtin_check_param("compressor", &stored, "xover_high", 1.0), Ok(()));
}

/// The number a refusal prints, read back as typed.
fn printed_limit(message: &str) -> f32 {
    let word = message.split(' ').find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit())).unwrap();
    word.parse().unwrap()
}

#[test]
fn the_printed_limit_is_always_accepted_when_typed_back() {
    let id = MULTIBAND_INFO.id;
    // The reviewer's case: a limit of 300.4 Hz prints 300.4, not 300.
    let stored = BTreeMap::from([("xover_low".to_string(), 150.2f32)]);
    let msg = builtin_check_param(id, &stored, "xover_high", 250.0).unwrap_err();
    assert!(msg.contains("300.4 Hz"), "{msg}");
    // Every minimum over a grid of Low · Mid values, and every maximum over a grid of Mid · High values.
    let mut low = 101.0f32;
    while low < 2_000.0 {
        let stored = BTreeMap::from([("xover_low".to_string(), low)]);
        let msg = builtin_check_param(id, &stored, "xover_high", 200.0).unwrap_err();
        let typed = printed_limit(&msg);
        assert_eq!(builtin_check_param(id, &stored, "xover_high", typed), Ok(()), "low {low}: {msg}");
        assert!(typed - 2.0 * low < 0.1 + 1e-3, "low {low}: {msg} is more than one step above the limit");
        low += 0.37;
    }
    let mut high = 200.0f32;
    while high < 4_000.0 {
        let stored = BTreeMap::from([("xover_high".to_string(), high)]);
        let msg = builtin_check_param(id, &stored, "xover_low", 2_000.0).unwrap_err();
        let typed = printed_limit(&msg);
        assert_eq!(builtin_check_param(id, &stored, "xover_low", typed), Ok(()), "high {high}: {msg}");
        high += 0.53;
    }
    // A whole limit prints without a decimal.
    let stored = BTreeMap::from([("xover_low".to_string(), 1_000.0f32)]);
    assert!(builtin_check_param(id, &stored, "xover_high", 1_500.0).unwrap_err().contains(" 2000 Hz"));
}

/// Both factory preset files list every one of the 35 parameters (before any default filling), and
/// Neutral's values are the defaults (#816).
#[test]
fn both_factory_preset_files_are_complete_and_neutral_is_the_defaults() {
    let ids: Vec<&str> = MULTIBAND_PARAMS.iter().map(|p| p.id).collect();
    for (name, text) in [("Neutral", NEUTRAL), ("Over the top", OVER_THE_TOP)] {
        let v = preset_file(text);
        assert_eq!(v.keys().map(String::as_str).collect::<std::collections::BTreeSet<_>>(), ids.iter().copied().collect(), "{name}");
    }
    let neutral = preset_file(NEUTRAL);
    for p in &MULTIBAND_PARAMS {
        assert_eq!(neutral[p.id], p.default, "{}", p.id);
    }
}

fn bits(x: &[Vec<f32>]) -> Vec<u32> {
    x.iter().flatten().map(|v| v.to_bits()).collect()
}

/// Through the `Plugin` interface (#816): a new instance passes its input bit for bit at zero latency;
/// recalling Over the top on the running instance (every value set, no reset, as a live recall does)
/// enters processing through the transition; recalling Neutral returns to the input bit for bit.
#[test]
fn a_new_instance_is_bit_transparent_and_a_live_recall_moves_through_the_transition() {
    let mut p = MultibandDynamics::new();
    let input = stereo(48_000);
    let mut io = input.clone();
    run(&mut p, &mut io, 256);
    assert_eq!(bits(&io), bits(&input), "a new instance is the input");
    assert_eq!(p.latency(), 0);
    // Live recall of Over the top.
    for (id, v) in &over_the_top_values() {
        assert!(p.set_param(id, *v));
    }
    let mut io = stereo(4_096);
    run(&mut p, &mut io[..], 64);
    let w = p.core().processed_weight();
    assert_eq!(w, 1.0, "processing after the transition");
    let mut first = vec![input[0][..64].to_vec(), input[1][..64].to_vec()];
    let mut q = MultibandDynamics::new();
    run(&mut q, &mut first, 64);
    for (id, v) in &over_the_top_values() {
        q.set_param(id, *v);
    }
    let mut block = vec![vec![0.25f32; 64], vec![0.25f32; 64]];
    q.process(&mut block, 64);
    let w = q.core().processed_weight();
    assert!(w > 0.0 && w < 1.0, "64 samples into the 144-sample transition: {w}");
    assert_eq!(q.latency(), 0);
    // Live recall of Neutral: Depth glides to 0 (its 20 ms smoothing snaps), then the 3 ms return.
    for (id, v) in &preset_file(NEUTRAL) {
        assert!(p.set_param(id, *v));
    }
    let input = stereo(24_000);
    let mut io = input.clone();
    run(&mut p, &mut io, 256);
    assert_eq!(p.core().processed_weight(), 0.0);
    let tail = 24_000 - 4_800;
    assert!((0..2).all(|c| io[c][tail..].iter().zip(&input[c][tail..]).all(|(a, b)| a.to_bits() == b.to_bits())), "back to the input");
}

/// The panel's instruction (#816): shown for a new instance, gone once Depth is up or once raising Depth
/// would do nothing (every ratio 1:1), and gone while a band Gain asks for the split.
#[test]
fn the_raise_depth_instruction_follows_the_controls() {
    use transit_dsp::plugins::multiband::raise_depth_applies;
    let fresh = MultibandDynamics::new();
    let read = |p: &MultibandDynamics| raise_depth_applies(|id| p.param(id).unwrap_or(0.0));
    assert!(read(&fresh));
    let mut p = MultibandDynamics::new();
    p.set_param("depth", 10.0);
    assert!(!read(&p), "Depth up: processing is requested");
    let mut p = MultibandDynamics::new();
    for b in ["low", "mid", "high"] {
        p.set_param(&format!("{b}_ratio_down"), 1.0);
    }
    assert!(!read(&p), "every ratio 1:1: raising Depth would do nothing");
    let mut p = MultibandDynamics::new();
    p.set_param("mid_gain", 3.0);
    assert!(!read(&p), "a band Gain asks for the split");
    let mut p = MultibandDynamics::new();
    p.set_param("input", 6.0);
    assert!(read(&p), "Input alone keeps the dry path");
}
