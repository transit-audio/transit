//! The hero's Cloud panel (#778): the bank and the stream in its header, the Bank picker writing
//! bank centers, lighting the default's bank alone and marking both banks on a line, the Quality
//! picker, the wave well
//! drawn from the synth's wavetable, the grain lane from its trigger generator and envelope, the
//! envelope well, the Time/Size pad with its routes and random band.

use super::hero::bank_states;
use super::pickers::ButtonState;
use super::test_rig::{T, info, mid};
use super::text;
use super::wells::{self, CYCLE_POINTS, ENV_COLS, LANE_NOTES};
use transit_dsp::plugins::texture_synth::view;

#[test]
fn the_header_names_the_bank_and_what_the_notes_do() {
    let (mut t, tr) = T::open();
    let p = t.panel(tr);
    // A fresh instance: Bank at its default, bank 3's center.
    assert_eq!(p.base.hero.model_name, "Bank 3");
    assert_eq!(p.base.hero.model_desc, "Wavetable grains · a regular stream while a key is held, 8.2 grains/s");
    assert_eq!(t.painted("Bank 3").0, 1);
    t.set(tr, "seed_latch", 1.0);
    t.set(tr, "density", 28.0);
    assert_eq!(t.panel(tr).base.hero.model_desc, "Wavetable grains · notes clock the grains, every 6th note starts one");
    t.set(tr, "seed_latch", 0.0);
    t.set(tr, "seed", 1.0);
    t.set(tr, "density", 20.0);
    assert_eq!(t.panel(tr).base.hero.model_desc, "Wavetable grains · a regular stream while Seed is held, 14.2 grains/s");
}

#[test]
fn the_bank_picker_writes_bank_centers_and_marks_both_banks_on_a_line() {
    let (mut t, tr) = T::open();
    let c = t.panel(tr).cloud;
    assert_eq!(c.banks.len(), 12);
    // The default is the value bank 3's button writes, and that button alone is lit.
    let default = info().param("feedback").unwrap().default;
    assert_eq!(default, text::bank_center(2), "the default is bank 3's center");
    assert_eq!(t.param(tr, "feedback"), default);
    let states: Vec<ButtonState> = c.banks.iter().map(|b| b.state).collect();
    assert_eq!(states, bank_states(default));
    assert_eq!(c.banks[2].state, ButtonState::On, "bank 3 lit");
    assert_eq!(c.banks.iter().filter(|b| b.state == ButtonState::Off).count(), 11, "and no other marked");
    assert_eq!(c.wave.bank, 2, "the wave well draws bank 3");
    assert_eq!(c.row_labels[0].0, "Bank");
    let names: Vec<&str> = c.banks.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["01", "02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12"]);
    // A click writes that bank's center, one undo step, and lights it alone.
    let before = t.undo_len();
    t.click(mid(c.banks[6].rect), 1);
    assert!((t.param(tr, "feedback") - 6.5 / 12.0 * 100.0).abs() < 1e-3, "{}", t.param(tr, "feedback"));
    assert_eq!(t.undo_len(), before + 1);
    let c = t.panel(tr).cloud;
    assert_eq!(c.banks[6].state, ButtonState::On);
    assert_eq!(c.banks.iter().filter(|b| b.state == ButtonState::Off).count(), 11);
    assert_eq!(t.panel(tr).base.hero.model_name, "Bank 7");
    assert_eq!(c.wave.bank, 6, "the wave well draws the bank picked");
    // The first bank and the last.
    t.click(mid(c.banks[0].rect), 1);
    assert!((t.param(tr, "feedback") - 0.5 / 12.0 * 100.0).abs() < 1e-3);
    let c = t.panel(tr).cloud;
    t.click(mid(c.banks[11].rect), 1);
    assert!((t.param(tr, "feedback") - 11.5 / 12.0 * 100.0).abs() < 1e-3);
    // A value from automation or a preset on another line marks that line's two banks.
    t.set(tr, "feedback", 50.0);
    let c = t.panel(tr).cloud;
    assert_eq!((c.banks[5].state, c.banks[6].state), (ButtonState::Either, ButtonState::Either));
    assert_eq!(t.panel(tr).base.hero.model_name, "Bank 6 or 7");
    assert_eq!(c.wave.bank, 5, "on a line the well draws the lower bank, a fresh instance's");
    // The row is the parameter's: its value text in the record.
    assert_eq!(t.row(tr, "feedback").value, "50%");
}

#[test]
fn the_quality_picker_shows_each_resolution_and_selects_on_click() {
    let (mut t, tr) = T::open();
    let c = t.panel(tr).cloud;
    let got: Vec<(&str, &str)> = c.qualities.iter().map(|b| (b.tag.as_str(), b.name.as_str())).collect();
    assert_eq!(got, [("4-BIT", "Dirty Tape"), ("16/6-BIT", "Clean Tape"), ("7-BIT", "Vintage Digital"), ("16-BIT", "Digital")]);
    assert_eq!(c.qualities[3].state, ButtonState::On, "Digital by default");
    assert_eq!(c.row_labels[1].0, "Quality");
    let before = t.undo_len();
    t.click(mid(c.qualities[0].rect), 1);
    assert_eq!(t.param(tr, "quality"), 0.0);
    assert_eq!(t.undo_len(), before + 1);
    assert_eq!(t.panel(tr).cloud.qualities[0].state, ButtonState::On);
    // The two rows sit one under the other, below the displays, inside the panel.
    let c = t.panel(tr).cloud;
    let hero = t.panel(tr).base.hero.panel;
    assert!(c.banks[0].rect[3] < c.qualities[0].rect[1] && c.qualities[0].rect[3] <= hero[3]);
    assert!(c.lane.well[3] < c.banks[0].rect[1]);
}

#[test]
fn the_wave_well_draws_the_banks_wave_at_time_and_the_grains_range() {
    let (mut t, tr) = T::open();
    let w = t.panel(tr).cloud.wave;
    assert_eq!(w.readout, "WAVE · BANK 3 · 8.5 / 16");
    assert_eq!(w.right, "grains read wave 8.5");
    assert_eq!(w.bank, 2, "the default's bank, 3");
    assert_eq!(w.points, CYCLE_POINTS);
    assert_eq!(w.ghosts, 0);
    assert!(w.band.is_none() && w.trail.is_none());
    assert_eq!(w.cells.len(), 16);
    // The trace is the synth's wave: its extremes on screen are the cycle's, scaled to the plot.
    let mut v = [0.0f32; CYCLE_POINTS];
    view::cycle(2, 0.5, &mut v);
    let (lo, hi) = v.iter().fold((f32::MAX, f32::MIN), |(a, b), x| (a.min(*x), b.max(*x)));
    let mid_y = (w.plot[1] + w.plot[3]) / 2.0;
    let half = (w.plot[3] - w.plot[1]) / 2.0;
    assert!(
        (w.trace_y[0] - (mid_y - hi.min(1.0) * half)).abs() < 0.01 && (w.trace_y[1] - (mid_y - lo.max(-1.0) * half)).abs() < 0.01,
        "{:?}",
        w.trace_y
    );
    // Time's place in the strip: wave 8.5 sits halfway between the cells of waves 8 and 9.
    let cell = |k: usize| (w.cells[k][0] + w.cells[k][2]) / 2.0;
    assert!((w.time_x - (cell(7) + cell(8)) / 2.0).abs() < 0.01, "{} between {} and {}", w.time_x, cell(7), cell(8));
    // A Random amount draws the range: the readout, the two ghosts and the band.
    t.set(tr, "time", 40.0);
    t.set(tr, "time_random", 30.0);
    let w = t.panel(tr).cloud.wave;
    assert_eq!(w.right, "grains read waves 5.2–9.7");
    assert_eq!(w.ghosts, 2);
    let band = w.band.expect("the random band");
    let x_of = |wave: f32| w.strip[0] + (wave - 1.0 + 0.5) * (w.strip[2] - w.strip[0]) / 16.0;
    assert!((band[0] - x_of(5.2)).abs() < 0.05 && (band[1] - x_of(9.7)).abs() < 0.05, "{band:?}");
    // A route to Time draws its reach.
    t.set(tr, "mod1_source", 1.0);
    t.set(tr, "mod1_dest", 2.0);
    t.set(tr, "mod1_amount", 20.0);
    let w = t.panel(tr).cloud.wave;
    let trail = w.trail.expect("the route's trail");
    assert!(trail[1] > trail[0] && (trail[0] - w.time_x).abs() < 0.01, "{trail:?}");
}

#[test]
fn the_grain_lane_draws_the_trigger_generators_stream_with_each_grains_envelope() {
    let (mut t, tr) = T::open();
    // Defaults: Density 25% (regular, 8.18 per second), Size 75%, Shape 50%.
    let l = t.panel(tr).cloud.lane;
    assert_eq!(l.readout, "GRAINS · REGULAR · 8.2 /s");
    assert_eq!(l.right, "364 ms each · ≈3 overlap of 32");
    let mut on = Vec::new();
    view::held_onsets(0.25, 96_000, &mut on);
    assert_eq!(l.grains.len(), on.len(), "every grain the generator starts in two seconds");
    assert_eq!(on.len(), 17, "one at the note, then every 1 / 8.18 s");
    let w = l.plot[2] - l.plot[0];
    for (g, f) in l.grains.iter().zip(&on) {
        assert!((g[0] - (l.plot[0] + w * *f as f32 / 96_000.0)).abs() < 0.01, "a grain at its start");
    }
    // Equal-power heights: the first alone at full height, later ones under 1 / sqrt(n + 1).
    assert_eq!(l.grains[0][3], 1.0);
    assert!(l.grains[5][3] < 0.75 && l.grains[5][3] > 0.4, "{}", l.grains[5][3]);
    let labels: Vec<&str> = l.ticks.iter().map(|x| x.0.as_str()).collect();
    assert_eq!(labels, ["0", "0.50 s", "1.00 s", "1.50 s", "2.00 s"]);
    assert!(l.freeze_x.is_none());
    // Freeze: no grain after the line at one second, the sounding ones held.
    t.set(tr, "freeze", 1.0);
    let l = t.panel(tr).cloud.lane;
    let fx = l.freeze_x.expect("the freeze line");
    assert!((fx - (l.plot[0] + w / 2.0)).abs() < 0.01);
    assert!(l.grains.iter().all(|g| g[0] < fx), "no grain starts after it");
    assert!(l.held >= 1, "the grains sounding at the line hold");
    assert_eq!(l.right, "FROZEN · no new grains, levels hold");
    // Latch: the axis counts notes; every 6th of sixteen starts a grain at Density 28%.
    t.set(tr, "freeze", 0.0);
    t.set(tr, "seed_latch", 1.0);
    t.set(tr, "density", 28.0);
    let l = t.panel(tr).cloud.lane;
    assert_eq!(l.readout, "GRAINS · CLOCKED BY NOTES · ÷6");
    assert_eq!(l.axis, "each tick a note · a grain on every 6th note");
    assert_eq!(l.grains.len(), 3, "notes 1, 7 and 13 of {LANE_NOTES}");
    let cw = w / LANE_NOTES as f32;
    for (g, note) in l.grains.iter().zip([0.0, 6.0, 12.0]) {
        assert!(((g[0] + g[1]) / 2.0 - (l.plot[0] + (note + 0.5) * cw)).abs() < 0.01);
    }
    t.set(tr, "density", 50.0);
    assert!(t.panel(tr).cloud.lane.grains.is_empty(), "latched at the center: no grain");
    // Latch and Freeze: the marker at the middle of the sixteen notes and the stopped future bars
    // (notes 1 and 7 only); no held-level line, the note spacing being unknown.
    t.set(tr, "density", 28.0);
    t.set(tr, "freeze", 1.0);
    let l = t.panel(tr).cloud.lane;
    assert!(l.freeze_x.is_some(), "the Freeze marker stays");
    assert_eq!(l.grains.len(), 2, "notes 1 and 7 start before the freeze, 13 does not");
    assert_eq!(l.held, 0, "a latched lane draws no held level");
}

#[test]
fn the_heights_and_the_envelope_points_are_the_rules() {
    // Equal power: n earlier grains still sounding give 1 / sqrt(n + 1).
    let h = wells::heights(&[0.0, 0.1, 0.2, 0.5, 2.0], 0.35);
    let want = [1.0, 1.0 / 2f32.sqrt(), 1.0 / 3f32.sqrt(), 1.0 / 2f32.sqrt(), 1.0];
    for (a, b) in h.iter().zip(want) {
        assert!((a - b).abs() < 1e-6, "{h:?}");
    }
    // The envelope's points hold each span's own highest value (each column in exactly one point).
    let env: Vec<f32> = (0..ENV_COLS).map(|i| if i == 37 || i == 300 { 0.9 } else { 0.1 }).collect();
    for n in [1usize, 7, 64, 511, 512] {
        let pts = wells::env_points(&env, n);
        let reference: Vec<f32> = (0..n)
            .map(|k| {
                let (a, b) = (k * ENV_COLS / n, ((k + 1) * ENV_COLS / n).max(k * ENV_COLS / n + 1));
                env[a..b].iter().copied().fold(0.0, f32::max)
            })
            .collect();
        assert_eq!(pts, reference, "{n} points");
        assert_eq!(pts.iter().filter(|v| **v == 0.9).count(), if n == 1 { 1 } else { 2 }, "{n}: both spikes seen once");
    }
}

#[test]
fn the_envelope_well_draws_one_grain_as_the_synth_renders_it() {
    let (mut t, tr) = T::open();
    let e = t.panel(tr).cloud.envelope;
    assert_eq!(e.readout, "GRAIN · 364 ms");
    assert_eq!(e.right, "rise 6%");
    assert!((e.top_y - e.plot[1]).abs() < 0.5, "the peak at full level reaches the top");
    t.set(tr, "shape", 15.0);
    assert_eq!(t.panel(tr).cloud.envelope.right, "hold 55%");
    // The kept envelope is the synth's (`view::envelope`) at the panel's values.
    let c = wells::compute(75.0, 15.0, 25.0, false);
    let mut want = vec![0.0; ENV_COLS];
    let s = view::envelope(75.0 / 100.0, 15.0 / 100.0, &mut want);
    assert_eq!(c.envelope, want);
    assert_eq!(c.seconds, s);
    assert_eq!(text::seconds_text(s), t.panel(tr).cloud.envelope.readout.trim_start_matches("GRAIN · "));
}

#[test]
fn dragging_the_pad_sets_time_and_size_in_one_undo_step() {
    let (mut t, tr) = T::open();
    let pad = t.in_view(tr, |p| p.base.hero.pad);
    let before = t.undo_len();
    let at = (pad[0] + (pad[2] - pad[0]) * 0.25, pad[1] + (pad[3] - pad[1]) * 0.25);
    t.drag(mid(pad), at, false);
    let (x, y) = (t.param(tr, "time"), t.param(tr, "size"));
    assert!((x - 25.0).abs() < 2.0 && (y - 75.0).abs() < 2.0, "time {x}, size {y}");
    assert_eq!(t.undo_len(), before + 1, "one undo step");
    let h = t.panel(tr).base.hero;
    assert_eq!(h.pad_labels, ["TIME →".to_string(), "↑ SIZE".to_string()]);
    assert_eq!((h.timbre_text.as_str(), h.morph_text.as_str()), (t.row(tr, "time").value.as_str(), t.row(tr, "size").value.as_str()));
    // A double click resets both.
    t.age_clicks();
    let pad = t.in_view(tr, |p| p.base.hero.pad);
    t.click(mid(pad), 2);
    let def = |id: &str| info().param(id).unwrap().default;
    assert_eq!((t.param(tr, "time"), t.param(tr, "size")), (def("time"), def("size")));
}

#[test]
fn the_pad_draws_routes_and_the_grains_random_range() {
    let (mut t, tr) = T::open();
    assert!(t.panel(tr).base.hero.pad_trails.is_empty());
    assert!(t.panel(tr).cloud.pad_band.is_none(), "no Random: no band");
    t.set(tr, "mod1_source", 1.0);
    t.set(tr, "mod1_dest", 3.0);
    t.set(tr, "mod1_amount", 30.0);
    let trails = t.panel(tr).base.hero.pad_trails;
    assert!(trails.iter().any(|x| x[3] < x[1] && (x[2] - x[0]).abs() < 0.01), "a route to Size trails up: {trails:?}");
    // Time's Random spreads the band across, Size's up.
    t.set(tr, "time", 40.0);
    t.set(tr, "time_random", 30.0);
    t.set(tr, "size_random", -20.0);
    let p = t.panel(tr);
    let pad = p.base.hero.pad;
    let band = p.cloud.pad_band.expect("the band");
    let (w, h) = (pad[2] - pad[0] - 2.0, pad[3] - pad[1] - 2.0);
    assert!((band[0] - (pad[0] + 1.0 + 0.28 * w)).abs() < 0.05 && (band[2] - (pad[0] + 1.0 + 0.58 * w)).abs() < 0.05, "{band:?}");
    // Size 75% with Random -20%: from 75% x (1 - 0.6) = 30% to 75% + 25% x 0.6 = 90%.
    assert!((band[3] - (pad[3] - 1.0 - 0.30 * h)).abs() < 0.05 && (band[1] - (pad[3] - 1.0 - 0.90 * h)).abs() < 0.05, "{band:?}");
}

#[test]
fn the_pitch_sub_label_follows_the_middle_c_setting() {
    let (mut t, tr) = T::open();
    assert_eq!(t.panel(tr).base.knob("pitch").unwrap().sub, "C2 = 130.8 Hz");
    t.app.run("options.middle_c", serde_json::json!({"value": "C4"})).unwrap();
    t.frames(1);
    assert_eq!(t.panel(tr).base.knob("pitch").unwrap().sub, "C3 = 130.8 Hz");
}
