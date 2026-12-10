//! The hero's Voice panel (#778): the model card and the per-model text, the exciter well drawn from
//! the voice's own envelope, the modes well from the voice's own bank (the partials and strings on
//! the string models, the filter on the FM Pair), each against an independent reading, the flow
//! arrow, the Brightness/Damping pad and the grouped picker.

use super::hero::{self, NOTE};
use super::models::{CHORD_STRINGS, FM_PAIR, MODEL_TEXT};
use super::test_rig::{T, mid};
use super::wells;
use transit_dsp::plugins::modal_voice::display;
use transit_model::TrackId;

#[test]
fn the_card_and_the_readouts_name_the_model() {
    let (t, tr) = T::open();
    let p = t.panel(tr);
    assert_eq!(p.ins.hero.model_name, "Modal");
    assert_eq!(p.ins.hero.model_desc, "A bank of 52 tuned modes, like a bar, a plate or a bell");
    let texts: Vec<&str> = p.spectrum.readouts.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(texts, ["MODES · 52", "C3 · at rest"]);
    let ex: Vec<&str> = p.excite.readouts.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(ex, ["EXCITE · Contour 100%", "held 2 s", "STRIKE 80%", "BOW 0% · BLOW 0%"]);
    assert_eq!(t.painted("MODES · 52").0, 1);
}

#[test]
fn the_card_labels_and_sub_labels_follow_the_model() {
    let (mut t, tr) = T::open();
    for (m, text) in MODEL_TEXT.iter().enumerate() {
        t.set(tr, "model", m as f32);
        let p = t.panel(tr).ins;
        assert_eq!(p.hero.model_name, text.name);
        assert_eq!(p.hero.model_desc, text.description);
        let knobs: Vec<(String, String)> = ["geometry", "brightness", "damping", "position"]
            .iter()
            .map(|id| (p.knob(id).unwrap().label.clone(), p.knob(id).unwrap().sub.clone()))
            .collect();
        for (i, (label, sub)) in knobs.iter().enumerate() {
            assert_eq!(label, text.labels[i], "{} knob {i}", text.name);
            if !(m == CHORD_STRINGS && i == 0) {
                assert_eq!(sub, text.subs[i], "{} knob {i}", text.name);
            }
        }
    }
}

#[test]
fn the_modes_well_draws_the_voices_own_bank() {
    let (mut t, tr) = T::open();
    for (g, b, d, pos) in [(20.0, 50.0, 25.0, 30.0), (60.0, 80.0, 70.0, 10.0), (0.0, 0.0, 90.0, 50.0)] {
        for (id, v) in [("geometry", g), ("brightness", b), ("damping", d), ("position", pos)] {
            t.set(tr, id, v);
        }
        let s = t.panel(tr).spectrum;
        let m = display::modes(f32::from(NOTE), g / 100.0, b / 100.0, d / 100.0, pos / 100.0);
        assert_eq!(s.bars.len(), m.count, "one bar per sounding mode");
        assert_eq!(s.ghost.len(), m.count);
        // Independently of the well's code: a bar's height is the mode's weight times its ring
        // time over the first mode's, at its ratio's place on the 1x to 64x octave axis.
        for (i, bar) in s.bars.iter().enumerate() {
            let rel = m.modes[i].ring_s / m.modes[0].ring_s;
            let x = (m.modes[i].ratio.log2() / 6.0).clamp(0.0, 1.0);
            assert!((bar[0] - x).abs() < 1e-4 && (bar[1] - (m.modes[i].weight * rel).clamp(0.0, 1.0)).abs() < 1e-4, "mode {i}: {bar:?}");
            assert!(bar[1] <= s.ghost[i][1] + 1e-6, "under its ring time line");
        }
        assert!(s.band.is_none(), "no route: no band");
    }
    // The axis: an octave at a time from 1x to 64x.
    let labels: Vec<String> = t.panel(tr).spectrum.axis.iter().map(|a| a.0.clone()).collect();
    assert_eq!(labels, ["1×", "2×", "4×", "8×", "16×", "32×", "64×"]);
    // Tune moves the key: two octaves up, fewer modes fit under the rate's 0.49.
    t.set(tr, "tune", 24.0);
    assert_eq!(t.panel(tr).spectrum.bars.len(), display::modes(f32::from(NOTE) + 24.0, 0.0, 0.0, 0.9, 0.5).count);
}

#[test]
fn a_route_to_brightness_draws_its_reach_on_the_modes() {
    let (mut t, tr) = T::open();
    t.set(tr, "brightness", 30.0);
    t.set(tr, "mod1_source", 1.0);
    t.set(tr, "mod1_dest", 3.0);
    t.set(tr, "mod1_amount", 50.0);
    let s = t.panel(tr).spectrum;
    assert!(s.band.is_some(), "the band between the ring times now and at the reach");
    // Negative control: a route to Damping draws none on the modes.
    t.set(tr, "mod1_dest", 4.0);
    assert!(t.panel(tr).spectrum.band.is_none());
}

#[test]
fn the_string_models_draw_their_pickup_comb() {
    let (mut t, tr) = T::open();
    t.set(tr, "model", 1.0);
    t.set(tr, "position", 50.0);
    t.set(tr, "geometry", 25.0);
    let p = t.panel(tr);
    assert_eq!(p.spectrum.readouts[0].0, "PARTIALS · plain");
    // Plain, at the middle the pickup passes the odd partials only (|sin(pi x / 2)| at partials a
    // hair off the whole harmonics), every partial that sounds and sits on the axis drawn. Even a
    // plain string's partials rise above the harmonics with frequency: the damping low-pass's
    // delay, which the string's delay compensates at the fundamental, falls off above it.
    let k = |pct: f32| super::models::knob(pct);
    let (b, d) = (k(t.param(tr, "brightness")), k(t.param(tr, "damping")));
    let partials: Vec<f32> = hero::on_axis(display::string_partials(f32::from(NOTE), k(25.0), b, d)).collect();
    assert_eq!(p.spectrum.bars.len(), partials.len());
    assert!(partials.len() > 40 && *partials.last().unwrap() <= 64.0, "{} partials up to 64x", partials.len());
    for (i, (bar, x)) in p.spectrum.bars.iter().zip(&partials).enumerate() {
        assert!((bar[0] - wells::ratio_x(*x, 1.0)).abs() < 1e-6, "partial {}", i + 1);
        assert_eq!(bar[1], display::string_weight_at(0.5, *x));
        if i < 3 {
            let want = if i % 2 == 0 { 1.0 } else { 0.0 };
            assert!((bar[1] - want).abs() < 0.05, "partial {}: {}", i + 1, bar[1]);
        }
    }
    for (g, name) in [(10.0, "bridge"), (25.0, "plain"), (50.0, "stiff"), (90.0, "noisy")] {
        t.set(tr, "geometry", g);
        assert_eq!(t.panel(tr).spectrum.readouts[0].0, format!("PARTIALS · {name}"), "geometry {g}");
    }
    // Stiff: the bars are the stretched partials, off the whole harmonics.
    t.set(tr, "geometry", 70.0);
    let s = t.panel(tr).spectrum;
    let partials: Vec<f32> = hero::on_axis(display::string_partials(f32::from(NOTE), k(70.0), b, d)).collect();
    assert_eq!(s.bars.len(), partials.len());
    for (bar, x) in s.bars.iter().zip(&partials) {
        assert!((bar[0] - wells::ratio_x(*x, 1.0)).abs() < 1e-6);
    }
    let off = s.bars.iter().enumerate().map(|(i, bar)| (bar[0] - wells::ratio_x(i as f32 + 1.0, 1.0)).abs()).fold(0.0f32, f32::max);
    assert!(off > 0.01, "a stiff string's partials are drawn off the harmonics: {off}");
    // Chord Strings: five strings' partials from the octave below, the chord named.
    t.set(tr, "model", CHORD_STRINGS as f32);
    t.set(tr, "geometry", 10.0);
    let s = t.panel(tr).spectrum;
    assert_eq!(s.readouts[0].0, "STRINGS · m7");
    assert_eq!(s.axis.first().map(|a| a.0.as_str()), Some("0.5×"));
    let want: Vec<f32> = display::chord(1)
        .iter()
        .flat_map(|st| hero::on_axis(display::chord_string_partials(f32::from(NOTE), *st, b, d)))
        .map(|x| wells::ratio_x(x, 0.5))
        .collect();
    let got: Vec<f32> = s.bars.iter().map(|b| b[0]).collect();
    assert_eq!(got, want);
    assert!(s.bars.iter().any(|b| (b[0] - wells::ratio_x(0.5, 0.5)).abs() < 0.01), "the octave string below the key");
}

#[test]
fn the_fm_pair_draws_its_envelope_and_its_filter() {
    let (mut t, tr) = T::open();
    t.set(tr, "model", FM_PAIR as f32);
    t.set(tr, "brightness", 35.0);
    t.set(tr, "damping", 60.0);
    let p = t.panel(tr);
    let ex: Vec<&str> = p.excite.readouts.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(ex, ["ENVELOPE · Contour 100%", "held 2 s", "opens filter and VCA"]);
    assert!(p.excite.strike.is_none() && p.excite.live, "no strike; its envelope always opens something");
    // The filter: its cutoff readout and point from the voice's own formula.
    let f = display::fm_filter(f32::from(NOTE), 0.2, 0.35, 0.6, 0.0);
    let hz = f.cutoff * 32_000.0;
    assert_eq!(p.spectrum.readouts[0].0, format!("FILTER · {}", hero::hz_text(hz)));
    let point = p.spectrum.point.expect("the cutoff point");
    assert!((point[0] - wells::hz_x(hz)).abs() < 1e-4);
    // Independently: the cutoff is MIDI 12 + 140 · 0.35 - 2 (the key C3 against 64), 247 Hz.
    assert!((hz - 440.0 * 2f32.powf((12.0 + 49.0 - 2.0 - 69.0) / 12.0)).abs() < 2.0, "{hz}");
    assert!(p.spectrum.band.is_some(), "the envelope's sweep");
    assert!(p.spectrum.bars.is_empty() && p.spectrum.ghost.is_empty());
    let labels: Vec<String> = p.spectrum.axis.iter().map(|a| a.0.clone()).collect();
    assert_eq!(labels, ["20", "100", "1k", "10k"]);
    // The pad names the FM Pair's roles.
    assert_eq!(p.ins.hero.pad_labels, ["CUTOFF →".to_string(), "↑ ENV DEPTH".to_string()]);
}

#[test]
fn the_exciter_well_draws_the_voices_envelope_and_the_strike() {
    let (mut t, tr) = T::open();
    let p = t.panel(tr);
    assert!(!p.excite.live, "neither the bow nor the blow sounds: the contour is drawn as a ghost");
    let plot = p.excite.plot;
    let strike = p.excite.strike.expect("the strike bar");
    // The bar stands at the key down (a quarter of a second into four), 80% of the plot tall.
    let x = plot[0] + (plot[2] - plot[0]) * wells::KEY_DOWN_S / wells::WINDOW_S;
    assert!(((strike[0] + strike[2]) / 2.0 - x).abs() < 0.01);
    assert!(((strike[3] - strike[1]) - 0.8 * (plot[3] - plot[1])).abs() < 0.01);
    t.set(tr, "bow_level", 40.0);
    t.set(tr, "contour", 30.0);
    let p = t.panel(tr);
    assert!(p.excite.live);
    // The curve is the voice's envelope (independent of the well: the display helper's blocks,
    // each column's highest), zero before the key: percussive, it rises to 1 and decays.
    let curve = &p.excite.curve;
    let lead = (wells::KEY_DOWN_S / wells::WINDOW_S * curve.len() as f32).round() as usize;
    assert!(curve[..lead].iter().all(|v| *v == 0.0));
    let blocks = display::contour(0.3, false, 4000, 7500);
    let peaks = wells::column_peaks(&blocks, curve.len() - lead);
    assert_eq!(&curve[lead..], &peaks[..]);
    assert!((curve.iter().copied().fold(0.0, f32::max) - 1.0).abs() < 1e-6);
    assert!(*curve.last().unwrap() < 0.01);
    let ex: Vec<&str> = p.excite.readouts.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(ex[0], "EXCITE · Contour 30%");
    assert_eq!(ex[3], "BOW 40% · BLOW 0%");
    // The flow arrow sits between the two wells.
    assert!(p.arrow[0] >= p.excite.well[2] && p.arrow[2] <= p.spectrum.well[0], "{:?}", p.arrow);
}

#[test]
fn column_peaks_keep_every_blocks_highest() {
    // Each block falls in one column; a spike anywhere shows in its column.
    let mut blocks = vec![0.0f32; 1000];
    for (at, v) in [(0usize, 0.3f32), (333, 0.9), (334, 0.1), (999, 0.5)] {
        blocks[at] = v;
    }
    let p = wells::column_peaks(&blocks, 10);
    assert_eq!(p, [0.3, 0.0, 0.0, 0.9, 0.0, 0.0, 0.0, 0.0, 0.0, 0.5]);
    // Negative control: a column reading only its first block would miss the spike at 333.
    assert_ne!(blocks[300], 0.9);
}

#[test]
fn the_pad_writes_brightness_and_damping_in_one_step() {
    let (mut t, tr) = T::open();
    let pad = t.in_view(tr, |p| p.ins.hero.pad);
    let undo = t.undo_len();
    t.drag(mid(pad), (pad[0] + (pad[2] - pad[0]) * 0.75, pad[1] + (pad[3] - pad[1]) * 0.25), false);
    assert!(
        (t.param(tr, "brightness") - 75.0).abs() < 1.5 && (t.param(tr, "damping") - 75.0).abs() < 1.5,
        "{} {}",
        t.param(tr, "brightness"),
        t.param(tr, "damping")
    );
    assert_eq!(t.undo_len(), undo + 1, "one undo step");
    let h = t.panel(tr).ins.hero;
    assert_eq!(h.pad_labels, ["BRIGHTNESS →".to_string(), "↑ DAMPING".to_string()]);
}

/// The picker's buttons by model.
fn picker(t: &T, tr: TrackId) -> Vec<(usize, [f32; 4], bool)> {
    t.panel(tr).ins.hero.picker
}

#[test]
fn the_picker_groups_the_resonators_and_the_hidden_voice_on_their_own_rows() {
    let (mut t, tr) = T::open();
    let h = t.panel(tr).ins.hero;
    let groups: Vec<&str> = h.groups.iter().map(|g| g.0.as_str()).collect();
    assert_eq!(groups, ["Resonator", "Hidden voice"]);
    let names: Vec<&str> = h.picker_names.iter().map(|n| n.0.as_str()).collect();
    assert_eq!(names, ["Modal", "String", "Chords", "FM Pair"], "each model once");
    let b = picker(&t, tr);
    assert!((b[0].1[1] - b[2].1[1]).abs() < 0.01, "the three resonators on one row");
    assert!(b[3].1[1] > b[0].1[3], "the hidden voice on a row of its own");
    assert!((b[3].1[0] - b[0].1[0]).abs() < 0.01, "in the first column");
    // A click selects in one undo step; the arrows move: down from Modal to the FM Pair, up back.
    let undo = t.undo_len();
    t.click(mid(b[1].1), 1);
    assert_eq!(t.param(tr, "model"), 1.0);
    assert_eq!(t.undo_len(), undo + 1);
    t.key("ArrowLeft");
    assert_eq!(t.param(tr, "model"), 0.0);
    t.key("ArrowDown");
    assert_eq!(t.param(tr, "model"), FM_PAIR as f32, "down keeps the column");
    t.key("ArrowUp");
    assert_eq!(t.param(tr, "model"), 0.0);
    t.key("ArrowRight");
    t.key("ArrowDown");
    assert_eq!(t.param(tr, "model"), 1.0, "nothing under String");
}

#[test]
fn grouped_steps_keep_the_column_and_the_macro_oscillators_are_unchanged() {
    use crate::instrument_editor::hero::{grouped_step, model_step_in};
    use egui::Key;
    let g = super::models::GROUPS;
    assert_eq!(grouped_step(0, Key::ArrowDown, 4, 4, &g), Some(3));
    assert_eq!(grouped_step(3, Key::ArrowUp, 4, 4, &g), Some(0));
    assert_eq!(grouped_step(2, Key::ArrowDown, 4, 4, &g), None);
    assert_eq!(grouped_step(2, Key::ArrowRight, 4, 4, &g), Some(3));
    // The Macro Oscillator's two groups of whole rows step exactly as before.
    let mo = [("Pitched", 0, 2), ("Noise · Perc", 16, 1)];
    for m in 0..24 {
        for k in [Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight] {
            assert_eq!(grouped_step(m, k, 24, 8, &mo), model_step_in(m, k, 24, 8), "{m} {k:?}");
        }
    }
}

#[test]
fn the_wells_data_is_kept_while_its_parameters_stay_and_goes_with_the_editor() {
    use std::sync::Arc;
    let (mut t, tr) = T::open();
    let uid = t.window(tr).uid;
    let a = hero::kept(&t.ctx, uid).expect("an open editor keeps its wells' data");
    t.frames(3);
    let b = hero::kept(&t.ctx, uid).unwrap();
    assert!(Arc::ptr_eq(&a, &b), "unchanged frames reuse the kept data, nothing is computed again");
    // Each parameter it is computed from computes it afresh: the resonator, Contour, Tune.
    let mut last = b;
    for (param, v) in [("geometry", 40.0), ("contour", 30.0), ("tune", 5.0)] {
        t.set(tr, param, v);
        let now = hero::kept(&t.ctx, uid).unwrap();
        assert!(!Arc::ptr_eq(&last, &now), "a changed {param} computes the data afresh");
        last = now;
    }
    t.run("window.close_editors", serde_json::json!({}));
    t.frames(2);
    assert!(t.app.builtin_editor.windows.is_empty(), "the editor closed");
    assert!(hero::kept(&t.ctx, uid).is_none(), "its kept data went with it");
    t.open_card(0);
    assert!(hero::kept(&t.ctx, uid).is_some(), "reopened, it is computed again");
}
