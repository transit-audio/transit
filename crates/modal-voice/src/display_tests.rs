//! The editor's pictures of the voice (#778) against the code that plays and against independent
//! references: the modes' band-pass coefficients are the bank's own, bit for bit, and the FM
//! filter's the FM pair's; the ratios, weights and ring times follow hand-derived expectations and
//! a measured impulse; the chord table and names, the FM ratios and detunes follow hand-written
//! tables; the FM filter's response is the filter's measured gain; the contour follows the
//! envelope's own table.

use super::*;
use crate::dsp::{Mode as SvfMode, Svf};
use crate::modal::ModalResonator;

/// Settings across each control's travel (geometry, brightness, damping, position).
const SETTINGS: [[f32; 4]; 6] = [
    [0.0, 0.0, 0.0, 0.0],
    [0.2, 0.5, 0.25, 0.3],
    [0.27, 1.0, 0.6, 0.5],
    [0.6, 0.3, 0.9, 0.9],
    [0.9995, 0.9995, 0.9995, 0.9995],
    [0.45, 0.8, 0.1, 0.15],
];

#[test]
fn the_voice_runs_the_modes_the_display_lists() {
    let mut v = crate::voice::Voice::default();
    v.init();
    assert_eq!(v.modal_resolution(), MODES);
}

#[test]
fn every_modes_band_pass_is_the_banks_own() {
    for note in [36.0, 60.0, 84.0, 96.0] {
        for [geometry, brightness, damping, position] in SETTINGS {
            let frequency = crate::part::note_frequency(F(note));
            let (count, filters) = ModalResonator::tuned(MODES, frequency, F(geometry), F(brightness), F(damping));
            let (n, bank) = bank(frequency, geometry, brightness, damping, position);
            assert_eq!(n, count, "note {note} {geometry}/{brightness}/{damping}");
            assert_eq!(modes(note, geometry, brightness, damping, position).count, count);
            for (i, ((g, r), b)) in filters.iter().zip(bank).enumerate() {
                assert_eq!((b.g, b.r), (*g, *r), "mode {i}, note {note} {geometry}/{brightness}/{damping}");
            }
        }
    }
    // Negative control: another damping tunes other band-passes.
    let frequency = crate::part::note_frequency(F(60.0));
    let (_, filters) = ModalResonator::tuned(MODES, frequency, F(0.2), F(0.5), F(0.7));
    assert_ne!(bank(frequency, 0.2, 0.5, 0.25, 0.3).1[0].r, filters[0].1);
}

#[test]
fn the_ratios_are_harmonic_without_stiffness_and_stretch_with_it() {
    // The stiffness table is zero from index 64 to 76 (geometry 0.25 to 0.297): the modes are the
    // harmonics, as many as fit under 0.49 of the rate, at most 52. C3 (MIDI 60) is 261.63 Hz:
    // 0.49 · 32000 / 261.63 = 59.9, so all 52; C6 (MIDI 96, 2093 Hz) fits 7.
    let m = modes(60.0, 0.27, 0.5, 0.25, 0.3);
    assert_eq!(m.count, 52);
    for (k, mode) in m.modes.iter().enumerate() {
        assert!((mode.ratio - (k + 1) as f32).abs() < 1e-4 * (k + 1) as f32, "mode {k}: {}", mode.ratio);
    }
    assert_eq!(modes(96.0, 0.27, 0.5, 0.25, 0.3).count, 7);
    // An independent double-precision reading of the recurrence: the stretch accumulates the
    // stiffness, which shrinks by 2% a mode (7% while negative).
    for geometry in [0.0f32, 0.1, 0.6, 0.9] {
        let lut = |x: f64| {
            let i = (x * 256.0).floor() as usize;
            let f = x * 256.0 - i as f64;
            f64::from(LUT_STIFFNESS[i]) + (f64::from(LUT_STIFFNESS[(i + 1).min(256)]) - f64::from(LUT_STIFFNESS[i])) * f
        };
        let (mut stiffness, mut stretch) = (lut(f64::from(geometry)), 1.0f64);
        let m = modes(60.0, geometry, 0.5, 0.25, 0.3);
        for (k, mode) in m.modes.iter().enumerate().take(m.count) {
            let want = (k + 1) as f64 * stretch;
            assert!((f64::from(mode.ratio) - want).abs() < 2e-4 * want, "geometry {geometry}, mode {k}: {} vs {want}", mode.ratio);
            stretch += stiffness;
            stiffness *= if stiffness < 0.0 { 0.93 } else { 0.98 };
        }
        let last = m.modes[m.count - 1].ratio;
        if geometry > 0.3 {
            assert!(last > m.count as f32, "stiff: the top mode is stretched above its harmonic ({last})");
        } else {
            assert!(last < m.count as f32, "soft: the top mode is pulled below its harmonic ({last})");
        }
    }
}

#[test]
fn the_weights_are_the_position_comb() {
    // The comb is stmlib's approximate cosine oscillator at the position: a two-pole recursion
    // with coefficient c = ±16 f (1 - 2 f), f the position folded around a quarter (+ below 0.25
    // and above 0.75, - between), started so that mode k (from 0) weighs 0.5 + 0.5 cos(k θ) with
    // 2 cos θ = c. Written here from that description, in double precision.
    for position in [0.0f64, 0.1, 0.3, 0.5, 0.77, 0.9] {
        let f = position - 0.25;
        let c = if f < 0.0 {
            16.0 * -f * (1.0 + 2.0 * f)
        } else if f > 0.5 {
            16.0 * (f - 0.5) * (1.0 - 2.0 * (f - 0.5))
        } else {
            -16.0 * f * (1.0 - 2.0 * f)
        };
        let theta = (c / 2.0).clamp(-1.0, 1.0).acos();
        let m = modes(60.0, 0.27, 0.5, 0.25, position as f32);
        for (k, mode) in m.modes.iter().enumerate().take(24) {
            let want = 0.5 + 0.5 * (k as f64 * theta).cos();
            assert!((f64::from(mode.weight) - want).abs() < 2e-3, "position {position}, mode {k}: {} vs {want}", mode.weight);
        }
        // It approximates the cosine at the position: θ within 0.06 rad of 2 pi p (folded).
        let exact = 2.0 * std::f64::consts::PI * position.min(1.0 - position);
        assert!((theta - exact).abs() < 0.06, "position {position}: θ {theta} vs {exact}");
    }
    // At position 0 every mode weighs 1; at 0.5 the odd modes (the 2nd, 4th, ...) vanish.
    assert!(modes(60.0, 0.27, 0.5, 0.25, 0.0).modes.iter().all(|m| (m.weight - 1.0).abs() < 1e-6));
    let half = modes(60.0, 0.27, 0.5, 0.25, 0.5);
    assert!(half.modes[1].weight.abs() < 1e-3 && (half.modes[2].weight - 1.0).abs() < 1e-3);
}

/// The seconds to fall 60 dB, measured on the voice's band-pass ringing from an impulse: the energy
/// in two equal windows (each twenty periods or more) half a ring time apart.
fn measured_ring(g: F, r: F, frequency: f32, predicted_s: f32) -> f32 {
    let mut svf = Svf::default();
    svf.set_g_r(g, r);
    let n60 = (predicted_s * crate::SAMPLE_RATE) as usize;
    let span = ((20.0 / frequency) as usize).max(n60 / 20);
    let (n1, n2) = (n60 / 10, n60 * 6 / 10);
    let mut energy = [0.0f64; 2];
    for n in 0..n2 + span {
        let y = f64::from(svf.process(F(if n == 0 { 1.0 } else { 0.0 }), SvfMode::BandPass).0);
        if (n1..n1 + span).contains(&n) {
            energy[0] += y * y;
        }
        if (n2..n2 + span).contains(&n) {
            energy[1] += y * y;
        }
    }
    let db_per_sample = 10.0 * (energy[0] / energy[1]).log10() / (n2 - n1) as f64;
    (60.0 / db_per_sample / f64::from(crate::SAMPLE_RATE)) as f32
}

#[test]
fn the_ring_times_are_the_band_passes_measured_decay() {
    for (note, [geometry, brightness, damping, position]) in [(60.0, SETTINGS[1]), (48.0, SETTINGS[2]), (72.0, SETTINGS[5])] {
        let frequency = crate::part::note_frequency(F(note));
        let (_, bank) = bank(frequency, geometry, brightness, damping, position);
        let m = modes(note, geometry, brightness, damping, position);
        for k in [0, 3, 11] {
            let predicted = m.modes[k].ring_s;
            let got = measured_ring(bank[k].g, bank[k].r, bank[k].frequency.0, predicted);
            assert!((got - predicted).abs() < 0.02 * predicted, "note {note} mode {k}: measured {got} s, predicted {predicted} s");
        }
    }
    // Brightness is how fast the high modes die away: at full brightness the twelfth mode rings
    // far longer, relative to the first, than at none.
    let rel = |b: f32| {
        let m = modes(60.0, 0.27, b, 0.5, 0.3);
        m.modes[11].ring_s / m.modes[0].ring_s
    };
    assert!(rel(1.0) > 4.0 * rel(0.0), "{} vs {}", rel(1.0), rel(0.0));
    // Damping is how long it rings.
    assert!(modes(60.0, 0.27, 0.5, 0.9, 0.3).modes[0].ring_s > 10.0 * modes(60.0, 0.27, 0.5, 0.1, 0.3).modes[0].ring_s);
}

#[test]
fn a_strings_harmonic_weights_are_its_pickup_comb() {
    // c = 0.5 - 0.98 |p - 0.5|: at the middle c = 0.5 and only the odd harmonics pass; near an end
    // (p = 0, c = 0.01) the low harmonics are faint: sin(0.01 pi k).
    let expected = [
        (0.5f32, [1.0f32, 0.0, 1.0, 0.0, 1.0]),
        (0.0, [0.031_41, 0.062_79, 0.094_11, 0.125_33, 0.156_43]),
        (0.25, [0.718_13, 0.999_51, 0.673_01, 0.062_79, 0.760_41]),
    ];
    for (position, want) in expected {
        for (k, w) in want.iter().enumerate() {
            let got = string_weight(position, k as u32 + 1);
            assert!((got - w).abs() < 2e-4, "position {position}, harmonic {}: {got} vs {w}", k + 1);
        }
    }
}

#[test]
fn every_chord_has_its_expected_strings_and_name() {
    // Written from the firmware's table by hand: the name, then the five transpositions.
    let table: [(&str, [f32; 5]); 11] = [
        ("Octave", [0.0, -12.0, 0.0, 0.01, 12.0]),
        ("m7", [0.0, -12.0, 3.0, 7.0, 10.0]),
        ("m", [0.0, -12.0, 3.0, 7.0, 12.0]),
        ("m(add9)", [0.0, -12.0, 3.0, 7.0, 14.0]),
        ("m(add11)", [0.0, -12.0, 3.0, 7.0, 17.0]),
        ("5", [0.0, -12.0, 7.0, 12.0, 19.0]),
        ("add11", [0.0, -12.0, 4.0, 7.0, 17.0]),
        ("add9", [0.0, -12.0, 4.0, 7.0, 14.0]),
        ("maj", [0.0, -12.0, 4.0, 7.0, 12.0]),
        ("maj7", [0.0, -12.0, 4.0, 7.0, 11.0]),
        ("sus4", [0.0, -12.0, 5.0, 7.0, 12.0]),
    ];
    // The name the pitch classes spell (the third, the fifth, and what is added).
    let spelled = |t: &[f32; 5]| -> &'static str {
        let pcs: Vec<i32> = t.iter().map(|s| (s.round() as i32).rem_euclid(12)).collect();
        let has = |p: i32| pcs.contains(&p);
        match (has(3), has(4), has(5), has(7), has(10), has(11), has(2)) {
            (false, false, false, false, false, false, false) => "Octave",
            (true, false, false, true, true, false, false) => "m7",
            (true, false, false, true, false, false, false) => "m",
            (true, false, false, true, false, false, true) => "m(add9)",
            (true, false, true, true, false, false, false) => "m(add11)",
            (false, false, false, true, false, false, false) => "5",
            (false, true, true, true, false, false, false) => "add11",
            (false, true, false, true, false, false, true) => "add9",
            (false, true, false, true, false, false, false) => "maj",
            (false, true, false, true, false, true, false) => "maj7",
            (false, false, true, true, false, false, false) => "sus4",
            _ => "?",
        }
    };
    for (i, (name, strings)) in table.iter().enumerate() {
        assert_eq!(chord(i), *strings, "chord {i}");
        assert_eq!(chord_name(i), *name, "chord {i}");
        assert_eq!(spelled(strings), *name, "chord {i}: the strings spell the name");
    }
    assert_eq!(chord_name(42), "sus4", "clamped");
    // The geometry picks the nearest chord of geometry · 10 (0.9995 is the knob's top).
    for (geometry, want) in [(0.0, 0), (0.049, 0), (0.051, 1), (0.2, 2), (0.349, 3), (0.351, 4), (0.9995, 10)] {
        assert_eq!(chord_index(geometry), want, "geometry {geometry}");
    }
    // Negative control: a wrong name is caught by the spelling.
    assert_ne!(spelled(&table[1].1), "m");
}

#[test]
fn the_fm_ratios_and_detunes_are_the_quantizer_tables_plateaus() {
    // Meta control (index / 128) and the ratio on that plateau: an octave down, unison, a tritone,
    // an octave, a twelfth, two octaves, two octaves and a major third, three octaves.
    let ratios = [(0.0f32, 0.5f32), (30.0, 1.0), (42.0, std::f32::consts::SQRT_2), (60.0, 2.0), (83.0, 3.0), (96.0, 4.0), (110.0, 5.0), (127.9, 8.0)];
    for (index, want) in ratios {
        let got = fm_ratio(index / 128.0);
        assert!((got - want).abs() < 2e-4 * want, "meta {index}/128: {got} vs {want}");
    }
    // Between plateaus the ratio glides.
    let (a, b) = (fm_ratio(31.0 / 128.0), fm_ratio(36.0 / 128.0));
    assert!(a < b && fm_ratio(34.0 / 128.0) > a && fm_ratio(34.0 / 128.0) < b);
    // The detune: two octaves down at 0, none in the middle, an octave up at 47/64, two at the top.
    for (index, want) in [(0.0f32, -24.0f32), (32.0, 0.0), (47.0, 12.0), (64.0, 24.0)] {
        assert!((fm_detune(index / 64.0) - want).abs() < 1e-4, "level {index}/64");
    }
    // Negative control: a plateau's neighbor is another ratio.
    assert!((fm_ratio(60.0 / 128.0) - fm_ratio(83.0 / 128.0)).abs() > 0.5);
}

#[test]
fn the_fm_filter_is_the_fm_pairs_own_and_its_cutoff_follows_the_knobs() {
    // The FM pair's filter after a block with the gate down (its envelope closed): the display's
    // coefficients at a closed envelope are the voice's, bit for bit.
    for (note, geometry, brightness) in [(60.0f32, 0.0f32, 0.3f32), (48.0, 0.6, 0.5), (72.0, 0.9995, 0.1), (60.0, 0.4, 0.0)] {
        let mut v = crate::fm_pair::FmPairVoice::default();
        v.init();
        let p = crate::part::FPatch {
            resonator_geometry: F(geometry),
            resonator_brightness: F(brightness),
            resonator_damping: F(0.7),
            ..Default::default()
        };
        let silence = [F::ZERO; 16];
        let (mut raw, mut c, mut s) = ([F::ZERO; 16], [F::ZERO; 16], [F::ZERO; 16]);
        v.process(&p, F(note), F::ZERO, false, &silence, &silence, &mut raw, &mut c, &mut s);
        let (g, r) = v.filter_coefficients();
        let d = fm_filter(note, geometry, brightness, 0.7, 0.0);
        assert_eq!((F(d.g), F(d.r)), (g, r), "note {note} geometry {geometry} brightness {brightness}");
        // Independently: the cutoff is MIDI 12 + 140 · brightness + (note - 64) / 2, in Hz.
        let midi = 12.0 + 140.0 * brightness + 0.5 * (note - 64.0);
        let hz = 440.0 * 2f32.powf((midi - 69.0) / 12.0);
        assert!((d.cutoff * crate::SAMPLE_RATE - hz).abs() < 0.005 * hz, "{} Hz vs {hz} Hz", d.cutoff * crate::SAMPLE_RATE);
    }
    // The envelope opens it by up to 120 semitones times 1.1 · damping.
    let (closed, open) = (fm_filter(60.0, 0.5, 0.2, 0.5, 0.0), fm_filter(60.0, 0.5, 0.2, 0.5, 0.1));
    let semis = 12.0 * (open.cutoff / closed.cutoff).log2();
    assert!((semis - 6.6).abs() < 0.05, "{semis} semitones");
}

#[test]
fn the_fm_filters_response_is_its_measured_gain() {
    for (geometry, brightness) in [(0.0f32, 0.35f32), (0.25, 0.35), (0.5, 0.3), (0.6, 0.35), (0.85, 0.3), (0.9995, 0.4)] {
        let d = fm_filter(60.0, geometry, brightness, 0.0, 0.0);
        assert!(d.cutoff < 0.2, "a cutoff the sines below Nyquist can probe: {}", d.cutoff);
        for ratio in [0.25f32, 0.7, 1.0, 1.6, 3.0] {
            let f = d.cutoff * ratio;
            if f >= 0.45 {
                continue;
            }
            let mut svf = Svf::default();
            svf.set_g_r(F(d.g), F(d.r));
            let n = 24_000;
            let mut x: Vec<F> = (0..n).map(|i| F((2.0 * std::f64::consts::PI * f64::from(f) * i as f64).sin() as f32 * 0.25)).collect();
            let input_rms = (x[n / 2..].iter().map(|v| f64::from(v.0).powi(2)).sum::<f64>() / (n / 2) as f64).sqrt();
            svf.process_multimode(&mut x, F(geometry));
            let rms = (x[n / 2..].iter().map(|v| f64::from(v.0).powi(2)).sum::<f64>() / (n / 2) as f64).sqrt();
            let measured = (20.0 * (rms / input_rms).log10()) as f32;
            let predicted = d.response_db(f);
            if predicted < -60.0 {
                assert!(measured < -50.0, "geometry {geometry} at {ratio} x cutoff: {measured} dB");
                continue;
            }
            assert!((measured - predicted).abs() < 0.25, "geometry {geometry} at {ratio} x cutoff: measured {measured} dB, predicted {predicted} dB");
        }
    }
}

#[test]
fn the_contour_follows_the_envelopes_own_stages() {
    let held = 4000;
    // Percussive (30%): it rises to 1, decays to nothing while held, and the gain is 5 - 10 · 0.3.
    let c = contour(0.3, false, held, 8000);
    let peak = c.iter().copied().fold(0.0, f32::max);
    assert!((peak - 1.0).abs() < 1e-6, "{peak}");
    assert!(c[held - 1] < 0.01 && c[7999] < 1e-3, "{} {}", c[held - 1], c[7999]);
    assert!((contour_gain(0.3, false) - 2.0).abs() < 1e-6);
    // From 40% to 60% the sustain is (shape - 0.4) · 5: at 50%, half, held once the attack (time
    // 0.45, about 530 blocks in the table) and the decay (time 0.81, about 6100 blocks) are done.
    let c = contour(0.5, false, 8000, 16_000);
    assert!((c[7999] - 0.5).abs() < 1e-5, "{}", c[7999]);
    assert!(c[15_999] < 0.01, "the release falls: {}", c[15_999]);
    // Sustained at the top: the attack's time is 0.15, an increment of 0.0553 a block in the table,
    // so it is at 1 within 19 blocks; it holds at 1 and falls on release.
    let c = contour(0.9995, false, held, 8000);
    assert!((c[19] - 1.0).abs() < 1e-6 && (c[held - 1] - 1.0).abs() < 1e-6, "{} {}", c[19], c[held - 1]);
    assert!(c[8] < 0.95, "the attack takes time: {}", c[8]);
    assert!(c[held + 400] < 0.01, "a short release: {}", c[held + 400]);
    // The FM pair's has no attack: at 1 on the second block.
    let c = contour(0.9995, true, held, 100);
    assert!((c[1] - 1.0).abs() < 1e-6, "{}", c[1]);
    assert_eq!(contour_gain(0.3, true), 1.0);
    // Negative control: the two voices' envelopes differ in their attack.
    assert!(contour(0.9995, false, held, 100)[1] < 0.5);
}
