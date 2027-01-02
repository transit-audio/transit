use std::collections::HashSet;
use std::f32::consts::TAU;

use transit_dsp::{Plugin, Unit, create, db_to_gain, gain_to_db, is_generator, plugin_info, plugins};

const SR: f32 = 48_000.0;
const BLOCK: usize = 512;

fn run(p: &mut dyn Plugin, input: &[Vec<f32>]) -> Vec<Vec<f32>> {
    let len = input[0].len();
    let ch = input.len();
    let mut out = vec![Vec::with_capacity(len); ch];
    let mut pos = 0;
    let mut buf = vec![vec![0.0f32; BLOCK]; ch];
    while pos < len {
        let n = BLOCK.min(len - pos);
        for c in 0..ch {
            buf[c][..n].copy_from_slice(&input[c][pos..pos + n]);
        }
        p.process(&mut buf, n);
        for c in 0..ch {
            out[c].extend_from_slice(&buf[c][..n]);
        }
        pos += n;
    }
    out
}

fn sine(freq: f32, amp: f32, len: usize) -> Vec<f32> {
    (0..len).map(|i| amp * (TAU * freq * i as f32 / SR).sin()).collect()
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn prepared(id: &str) -> Box<dyn Plugin> {
    let mut p = create(id).unwrap();
    p.prepare(SR, BLOCK, 2);
    p
}

fn is_source(id: &str) -> bool {
    plugin_info(id).unwrap().is_instrument || is_generator(id)
}

#[test]
fn registry_ids_unique_and_creatable() {
    let mut ids = HashSet::new();
    for info in plugins() {
        assert!(ids.insert(info.id), "duplicate id {}", info.id);
        assert!(info.short_name.chars().count() <= 8, "{} short name too long", info.id);
        let p = create(info.id).unwrap_or_else(|| panic!("cannot create {}", info.id));
        assert_eq!(p.info().id, info.id);
        let keyed = matches!(info.id, "compressor" | "expander_gate" | "cross_modulator");
        assert_eq!(transit_dsp::builtin_takes_key(info.id), keyed);
        assert_eq!(p.has_key_input(), keyed);
        assert_eq!(transit_dsp::builtin_reads_track_notes(info.id), p.reads_track_notes(), "{}", info.id);
        assert_eq!(plugin_info(info.id).unwrap().id, info.id);
    }
    assert!(create("nope").is_none());
}

/// The built-ins, exactly. The effects inherited from the SoundCraft fork are retired in stages
/// (ADR 0040): twelve went in stage 1 and none may come back under their old ids.
#[test]
fn the_registry_lists_exactly_the_kept_built_ins() {
    let mut ids: Vec<&str> = plugins().iter().map(|i| i.id).collect();
    ids.sort_unstable();
    let mut kept = [
        "compressor",
        "cross_modulator",
        "dc_offset_removal",
        "dither",
        "eq_1band",
        "eq_7band",
        "expander_gate",
        "filter",
        "gain",
        "invert",
        "macro_oscillator",
        "modal_voice",
        "multiband_dynamics",
        "plate_reverb",
        "resonator",
        "room_reverb",
        "sampler",
        "saturator",
        "signal_generator",
        "texture",
        "texture_synth",
        "time_stretcher",
        "trim",
        "tuner",
    ];
    kept.sort_unstable();
    assert_eq!(ids, kept);
    for retired in [
        "pitch_shifter",
        "drum_synth",
        "channel_strip",
        "maximizer",
        "de_esser",
        "rectifier",
        "lofi",
        "time_shift",
        "mod_delay",
        "chorus",
        "flanger",
        "phaser",
    ] {
        assert!(plugin_info(retired).is_none() && create(retired).is_none(), "{retired} is retired");
    }
}

#[test]
fn params_well_formed() {
    for info in plugins() {
        let mut ids = HashSet::new();
        for p in info.params {
            assert!(ids.insert(p.id), "{}: duplicate param {}", info.id, p.id);
            assert!(p.min <= p.default && p.default <= p.max, "{}.{} default out of range", info.id, p.id);
            assert!(p.min.is_finite() && p.max.is_finite());
            if p.unit == Unit::Choice {
                assert_eq!(p.choices.len() as f32, p.max + 1.0, "{}.{}", info.id, p.id);
            }
            let n = p.to_normalized(p.default);
            assert!((p.from_normalized(n) - p.default).abs() <= 1e-3 * (1.0 + p.default.abs()), "{}.{}", info.id, p.id);
        }
        let mut plug = create(info.id).unwrap();
        for p in info.params {
            assert_eq!(plug.param(p.id), Some(p.default), "{}.{}", info.id, p.id);
            assert!(plug.set_param(p.id, p.max + 1000.0));
            assert_eq!(plug.param(p.id), Some(p.max));
        }
        assert!(!plug.set_param("definitely_not_a_param", 1.0));
        assert_eq!(plug.param("definitely_not_a_param"), None);
    }
}

#[test]
fn silence_in_silence_out() {
    for info in plugins() {
        if is_source(info.id) {
            continue;
        }
        let mut p = prepared(info.id);
        let out = run(p.as_mut(), &vec![vec![0.0; 48_000]; 2]);
        for c in &out {
            assert!(peak(c) < 1e-6, "{} made noise from silence: {}", info.id, peak(c));
        }
    }
}

#[test]
fn impulse_response_finite_and_bounded() {
    for info in plugins() {
        let mut p = prepared(info.id);
        let mut x = vec![vec![0.0; 96_000]; 2];
        x[0][100] = 1.0;
        x[1][100] = 1.0;
        p.note_on(0, 36, 100);
        let out = run(p.as_mut(), &x);
        for c in &out {
            assert!(c.iter().all(|v| v.is_finite()), "{} produced non-finite output", info.id);
            assert!(peak(c) < 8.0, "{} impulse peak {}", info.id, peak(c));
        }
    }
}

#[test]
fn hostile_params_never_break_processing() {
    let hostile = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1e30, 1e30, 0.0, -0.0];
    for info in plugins() {
        for &v in &hostile {
            let mut p = prepared(info.id);
            for param in info.params {
                assert!(p.set_param(param.id, v));
                let got = p.param(param.id).unwrap();
                assert!(got.is_finite() && got >= param.min && got <= param.max, "{}.{} = {got}", info.id, param.id);
            }
            p.note_on(3, 60, 127);
            let x = vec![sine(440.0, 0.5, 9600), sine(660.0, 0.5, 9600)];
            let out = run(p.as_mut(), &x);
            assert!(out.iter().flatten().all(|s| s.is_finite()), "{} non-finite with param value {v}", info.id);
            let _ = p.latency();
            let _ = p.tail_samples();
            assert!(p.gain_reduction_db().is_finite());
        }
    }
}

#[test]
fn odd_host_calls_do_not_panic() {
    for info in plugins() {
        let mut p = create(info.id).unwrap();
        // Unprepared-ish, weird rates, block bigger than prepared, mismatched channels.
        for (sr, block, ch) in [(0.0, 0, 0), (f32::NAN, 16, 1), (-44_100.0, 64, 2), (1e9, 64, 8), (44_100.0, 32, 2)] {
            p.prepare(sr, block, ch);
            let mut io = vec![vec![0.25f32; 300]; 3];
            p.process(&mut io, 4096);
            p.process(&mut io, 0);
            p.process(&mut [], 128);
            let mut short = vec![vec![0.1f32; 10], vec![0.1f32; 3]];
            p.process(&mut short, 100);
            p.note_on(10_000, 200, 255);
            p.note_off(0, 200);
            p.all_notes_off();
            p.process(&mut io, 300);
            p.reset();
        }
    }
}

#[test]
fn param_changes_are_smooth() {
    // Jumping gain by 24 dB mid-stream must not produce a step discontinuity.
    let mut p = prepared("gain");
    let x = vec![vec![0.5f32; 4096]; 1];
    let _ = run(p.as_mut(), &x);
    p.set_param("gain", 24.0);
    let out = run(p.as_mut(), &x);
    let max_step = out[0].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(max_step < 0.05, "zipper step {max_step}");
    let out = run(p.as_mut(), &x);
    assert!((out[0][4095] - 0.5 * db_to_gain(24.0)).abs() < 0.01);
}

#[test]
fn eq_magnitude_at_center_matches_gain() {
    let sr = SR;
    let resp = transit_dsp::eq7_response(&[("mid_freq", 1000.0), ("mid_gain", 9.0), ("mid_q", 2.0)], &[1000.0, 30.0, 15_000.0], sr);
    assert!((resp[0] - 9.0).abs() < 0.05, "{resp:?}");
    assert!(resp[1].abs() < 0.2 && resp[2].abs() < 0.2, "{resp:?}");
    let r1 = transit_dsp::eq1_response(&[("freq", 2500.0), ("gain", -12.0)], &[2500.0], sr);
    assert!((r1[0] + 12.0).abs() < 0.05);

    // And the real-time EQ agrees with the curve.
    let mut p = prepared("eq_7band");
    p.set_param("mid_freq", 1000.0);
    p.set_param("mid_gain", 9.0);
    p.set_param("mid_q", 2.0);
    p.reset();
    let out = run(p.as_mut(), &[sine(1000.0, 0.1, 48_000)]);
    let g = gain_to_db(rms(&out[0][24_000..]) / rms(&sine(1000.0, 0.1, 48_000)[24_000..]));
    assert!((g - 9.0).abs() < 0.2, "measured {g}");

    // HPF attenuates lows.
    let r = transit_dsp::eq7_response(&[("hpf_on", 1.0), ("hpf_freq", 200.0), ("hpf_slope", 3.0)], &[50.0, 200.0, 2000.0], sr);
    assert!(r[0] < -40.0 && (r[1] + 3.0).abs() < 0.2 && r[2].abs() < 0.1, "{r:?}");
}

#[test]
fn eq_switches_and_choices_apply_to_a_running_eq() {
    // (plugin, settings, the one switch or choice changed while running, test tone)
    let cases: [(&str, &[(&str, f32)], (&str, f32), f32); 6] = [
        ("eq_7band", &[("hpf_freq", 2000.0), ("hpf_slope", 3.0)], ("hpf_on", 1.0), 1000.0),
        ("eq_7band", &[("hpf_freq", 2000.0), ("hpf_slope", 3.0), ("hpf_on", 1.0)], ("hpf_on", 0.0), 1000.0),
        ("eq_7band", &[("hpf_freq", 2000.0), ("hpf_slope", 0.0), ("hpf_on", 1.0)], ("hpf_slope", 3.0), 1000.0),
        ("eq_7band", &[("lpf_freq", 2000.0), ("lpf_slope", 3.0)], ("lpf_on", 1.0), 4000.0),
        ("eq_7band", &[("lpf_freq", 2000.0), ("lpf_slope", 0.0), ("lpf_on", 1.0)], ("lpf_slope", 3.0), 4000.0),
        ("eq_1band", &[("freq", 1000.0)], ("type", 4.0), 10_000.0),
    ];
    let mut stale = Vec::new();
    for (id, setup, (key, value), tone) in cases {
        let x = [sine(tone, 0.5, 24_000)];
        let level = |p: &mut dyn Plugin| gain_to_db(rms(&run(p, &x)[0][12_000..]));
        let build = |settings: &[(&str, f32)]| {
            let mut p = create(id).unwrap();
            p.prepare(SR, BLOCK, 1);
            for &(k, v) in settings {
                assert!(p.set_param(k, v), "{id} {k}");
            }
            p.reset();
            p
        };
        let mut live = build(setup);
        let before = level(live.as_mut());
        assert!(live.set_param(key, value));
        let after = level(live.as_mut());
        let want = level(build(&[setup, &[(key, value)]].concat()).as_mut());
        assert!((before - want).abs() > 3.0, "{id} {key}={value}: the tone must tell the settings apart");
        if (after - want).abs() >= 0.1 {
            stale.push(format!("{id} {key}={value}: live {after:.2} dB, fresh {want:.2} dB, before {before:.2} dB"));
        }
    }
    assert!(stale.is_empty(), "{stale:#?}");
}

#[test]
fn compressor_steady_state_gain_reduction() {
    let mut p = prepared("compressor");
    p.set_param("threshold", -20.0);
    p.set_param("ratio", 4.0);
    p.set_param("knee", 0.0);
    p.set_param("attack", 1.0);
    p.set_param("release", 50.0);
    // Constant level at -10 dBFS: 10 dB over → 7.5 dB of reduction.
    let level = db_to_gain(-10.0);
    let out = run(p.as_mut(), &vec![vec![level; 48_000]; 2]);
    let got = gain_to_db(out[0][47_999]) - -10.0;
    assert!((got + 7.5).abs() < 0.1, "gain change {got}");
    assert!((p.gain_reduction_db() - 7.5).abs() < 0.1);

    // A sine settles near the same reduction (peak detection).
    p.reset();
    let x = sine(1000.0, level, 48_000);
    let out = run(p.as_mut(), &[x.clone(), x]);
    let got = gain_to_db(peak(&out[0][40_000..])) + 10.0;
    assert!((got + 7.5).abs() < 1.0, "sine gain change {got}");

    // Limiter mode with lookahead reports latency.
    p.set_param("limiter", 1.0);
    p.set_param("lookahead", 5.0);
    assert_eq!(p.latency(), 240);
}

/// The level the detector measured is published per block (#326, the operating point): a constant
/// input publishes its own level, and with an external key the key's, which is what the detector
/// sees. Negative control: the publication removed (the trait's default) fails the first check.
#[test]
fn compressor_publishes_its_detector_level() {
    let mut p = prepared("compressor");
    assert_eq!(p.detector_level_db(), Some(transit_dsp::MIN_DB), "silence before any block");
    let level = db_to_gain(-17.0);
    run(p.as_mut(), &vec![vec![level; 4 * BLOCK]; 2]);
    let got = p.detector_level_db().expect("the Compressor publishes its detector level");
    assert!((got - -17.0).abs() < 0.1, "constant input: {got}");
    // The key drives the detector: a quiet input keyed by a loud kick publishes the kick's level.
    let mut io = vec![vec![db_to_gain(-40.0); BLOCK]; 2];
    let key = vec![vec![db_to_gain(-6.0); BLOCK]; 2];
    p.process_with_key(&mut io, &key, BLOCK);
    let got = p.detector_level_db().unwrap();
    assert!((got - -6.0).abs() < 0.1, "external key: {got}");
    // A plug-in with no detector publishes none.
    assert_eq!(prepared("eq_7band").detector_level_db(), None);
}

#[test]
fn gate_closes_below_threshold() {
    let mut p = prepared("expander_gate");
    p.set_param("threshold", -40.0);
    p.set_param("range", 80.0);
    p.set_param("hold", 10.0);
    p.set_param("release", 20.0);
    let quiet = sine(300.0, db_to_gain(-60.0), 48_000);
    let out = run(p.as_mut(), std::slice::from_ref(&quiet));
    let atten = gain_to_db(peak(&out[0][24_000..]) / peak(&quiet[24_000..]));
    assert!(atten < -70.0, "gate attenuation only {atten}");
    let loud = sine(300.0, db_to_gain(-10.0), 48_000);
    let out = run(p.as_mut(), std::slice::from_ref(&loud));
    let g = gain_to_db(peak(&out[0][24_000..]) / peak(&loud[24_000..]));
    assert!(g.abs() < 0.5, "open gate changed level {g}");
}

#[test]
fn reverb_has_tail_and_decays() {
    for id in ["room_reverb", "plate_reverb"] {
        let mut p = prepared(id);
        p.set_param("mix", 100.0);
        p.set_param("decay", 1.0);
        let mut x = vec![vec![0.0; 48_000 * 4]; 2];
        x[0][0] = 1.0;
        x[1][0] = 1.0;
        let out = run(p.as_mut(), &x);
        let early = rms(&out[0][2400..24_000]);
        let late = rms(&out[0][48_000 * 3..]);
        assert!(early > 1e-3, "{id} no reverb");
        assert!(late < early * 1e-2, "{id} not decaying {early} {late}");
        assert!(p.tail_samples() > 48_000);
        // Stereo decorrelation.
        assert!(out[0][2400..4800] != out[1][2400..4800]);
    }
}

/// The wet output of an impulse at frame `at` at 32 kHz, where 1 ms is 32 samples.
fn reverb_impulse(id: &str, pre_delay_samples: f32, at: usize) -> Vec<Vec<f32>> {
    let mut p = create(id).unwrap();
    p.prepare(32_000.0, BLOCK, 2);
    p.set_param("mix", 100.0);
    p.set_param("pre_delay", pre_delay_samples / 32.0);
    p.reset();
    let mut x = vec![vec![0.0; 16_000]; 2];
    x[0][at] = 1.0;
    x[1][at] = 1.0;
    run(p.as_mut(), &x)
}

/// A pre-delay of N samples sounds like an impulse that came N samples later (#953). The modulation
/// runs on its own clock, so both renders meet it in the same phase. The tolerance is for the
/// conversion from milliseconds, which can miss a whole sample by a rounding error.
#[test]
fn reverb_pre_delay_is_as_long_as_set() {
    for id in ["room_reverb", "plate_reverb"] {
        for n in [0, 1, 2, 32, 640, 8000] {
            let delayed = reverb_impulse(id, n as f32, 0);
            assert!(peak(&delayed[0]) > 1e-3, "{id} at {n} samples is silent");
            let later = reverb_impulse(id, 0.0, n);
            for (c, (got, want)) in delayed.iter().zip(&later).enumerate() {
                let error = got.iter().zip(want).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
                assert!(error < 1e-5, "{id} at {n} samples, channel {c}: off by {error}");
            }
        }
    }
}

/// Between two whole samples the pre-delay is the line between them, also below one sample.
#[test]
fn reverb_pre_delay_interpolates_between_samples() {
    for id in ["room_reverb", "plate_reverb"] {
        for n in [0, 1, 32] {
            let (a, b) = (reverb_impulse(id, 0.0, n), reverb_impulse(id, 0.0, n + 1));
            let half = reverb_impulse(id, n as f32 + 0.5, 0);
            for (i, v) in half[0].iter().enumerate() {
                let expected = 0.5 * (a[0][i] + b[0][i]);
                assert!((v - expected).abs() < 1e-5, "{id} at {n}.5 samples, frame {i}: {v} for {expected}");
            }
        }
    }
}

#[test]
fn trim_and_invert() {
    let mut p = prepared("invert");
    let out = run(p.as_mut(), &[vec![0.5; 16]]);
    assert!(out[0].iter().all(|&v| v == -0.5));
    let mut t = prepared("trim");
    t.set_param("gain", -96.0);
    t.reset();
    let out = run(t.as_mut(), &[vec![0.5; 16]]);
    assert!(out[0].iter().all(|&v| v == 0.0));
    t.set_param("gain", 0.0);
    t.set_param("invert", 1.0);
    t.reset();
    let out = run(t.as_mut(), &[vec![0.5; 16]]);
    assert!(out[0].iter().all(|&v| (v + 0.5).abs() < 1e-6));
}

#[test]
fn dc_removal_removes_dc() {
    let mut p = prepared("dc_offset_removal");
    let out = run(p.as_mut(), &[vec![0.3; 96_000]]);
    assert!(out[0][95_999].abs() < 1e-3);
}

#[test]
fn signal_generator_level() {
    let mut p = prepared("signal_generator");
    p.set_param("level", -6.0);
    p.reset();
    let out = run(p.as_mut(), &[vec![0.0; 48_000]]);
    assert!((gain_to_db(peak(&out[0])) + 6.0).abs() < 0.05);
}

#[test]
fn macro_oscillator_note_on_sounds_and_note_off_decays() {
    let mut p = prepared("macro_oscillator");
    p.set_param("decay", 5.0);
    p.note_on(0, 60, 100);
    let out = run(p.as_mut(), &vec![vec![0.0; 24_000]; 2]);
    assert!(rms(&out[0][4800..]) > 0.01, "instrument silent");
    assert_eq!(out[0], out[1]);
    p.note_off(0, 60);
    let out = run(p.as_mut(), &vec![vec![0.0; 96_000]; 2]);
    assert!(peak(&out[0][72_000..]) < 1e-4, "instrument did not decay: {}", peak(&out[0][72_000..]));
    // Polyphony: a chord stays finite and audible; all notes off releases every voice.
    for n in [60, 64, 67, 71, 74, 77, 81, 84, 60, 62, 65, 69, 72, 76, 79, 83, 86, 88] {
        p.note_on(0, n, 127);
    }
    let out = run(p.as_mut(), &vec![vec![0.0; 9600]; 2]);
    assert!(out[0].iter().all(|v| v.is_finite()) && peak(&out[0]) > 0.05);
    p.all_notes_off();
    let out = run(p.as_mut(), &vec![vec![0.0; 96_000]; 2]);
    assert!(peak(&out[0][72_000..]) < 1e-4, "{}", peak(&out[0][72_000..]));
}

#[test]
fn saturator_adds_harmonics_and_stays_bounded() {
    let mut p = prepared("saturator");
    p.set_param("drive", 30.0);
    let out = run(p.as_mut(), &[sine(1000.0, 1.0, 48_000)]);
    assert!(peak(&out[0]) <= 1.01);
    let spec = transit_dsp::spectrum::magnitude_db(&out[0][8192..], 8192);
    let third = (3000.0 / (SR / 8192.0)) as usize;
    assert!(spec[third - 1..=third + 1].iter().cloned().fold(f32::MIN, f32::max) > -30.0);
}
