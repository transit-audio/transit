//! The hero's Model panel (#778): the model card and the per-model text, the strike well drawn from
//! the instrument's own render (deterministic, inline in tests, no real time), the chord's name on
//! Chord Strings, the Brightness/Damping pad, the six-column picker, and the strums and rate lines.

use super::models::{CHORD_STRINGS, MODEL_TEXT};
use super::test_rig::{T, info, mid};
use transit_dsp::plugins::resonator::MODELS;
use transit_dsp::plugins::resonator::preview::{self, Request};
use transit_model::TrackId;

fn sent(t: &T, tr: TrackId) -> Request {
    t.app.builtin_editor.devices.strike.sent(t.window(tr).uid).expect("the well sent a request")
}

#[test]
fn the_card_and_the_readouts_name_the_model() {
    let (t, tr) = T::open();
    let h = t.panel(tr).hero;
    assert_eq!(h.model_name, "Modal");
    assert_eq!(h.model_desc, "A bank of tuned modes, like a bar, a bell or a plate");
    let s = t.panel(tr).strike.expect("the strike well");
    assert_eq!(s.readout, "STRIKE · Modal");
    assert!(s.right.starts_with("C3 · ") && s.right.ends_with(" s window"), "{}", s.right);
    assert_eq!(t.painted("STRIKE · Modal").0, 1);
}

#[test]
fn the_per_model_text_is_complete_short_and_unique() {
    assert_eq!(MODEL_TEXT.len(), MODELS.len());
    for (m, text) in MODEL_TEXT.iter().enumerate() {
        assert_eq!(text.name, MODELS[m]);
        assert!(text.short.chars().count() <= 12, "{}: {}", text.name, text.short);
        assert!(!text.description.is_empty() && text.knobs.iter().all(|k| !k.is_empty()), "{}", text.name);
        assert_eq!(MODEL_TEXT.iter().filter(|o| o.short == text.short).count(), 1, "{}: unique", text.short);
    }
}

#[test]
fn the_card_and_the_sub_labels_follow_the_model() {
    let (mut t, tr) = T::open();
    for (m, text) in MODEL_TEXT.iter().enumerate() {
        t.set(tr, "model", m as f32);
        let p = t.panel(tr);
        assert_eq!(p.hero.model_name, text.name);
        assert_eq!(p.hero.model_desc, text.description);
        let subs: Vec<String> = ["structure", "brightness", "damping", "position"].iter().map(|id| p.knob(id).unwrap().sub.clone()).collect();
        assert_eq!(subs, text.knobs, "{}", text.name);
        // The labels stay the parameters' names: only the sub-labels follow the model.
        assert_eq!(p.knob("structure").unwrap().label, "Structure");
    }
}

#[test]
fn the_well_renders_one_strike_at_c3_from_every_parameter() {
    let (mut t, tr) = T::open();
    let req = sent(&t, tr);
    assert_eq!(req.values.len(), info().params.len());
    assert_eq!(req, Request::defaults(), "a fresh instance: the defaults");
    // The well draws the render the worker made of that request (inline in tests).
    let want = preview::render(&req);
    let s = t.panel(tr).strike.unwrap();
    assert_eq!(s.right, format!("C3 · {:.1} s window", want.window_s as f32));
    assert_eq!(s.ticks.len(), want.window_s + 1);
    assert_eq!(s.bars.len(), want.partials.len());
    assert!(s.columns > 100, "the outline spans the plot: {} columns", s.columns);
    assert!(s.outline[0] < s.outline[1] - 20.0, "the strike has height: {:?}", s.outline);
    // Any parameter reaches the request: the shaper's too.
    t.set(tr, "amp_release", 50.0);
    let i = info().params.iter().position(|p| p.id == "amp_release").unwrap();
    assert_eq!(sent(&t, tr).values[i], 50.0);
    // Damping moves the window: a fully damped strike is shorter than a ringing one.
    t.set(tr, "damping", 0.0);
    let short = t.panel(tr).strike.unwrap().ticks.len();
    t.set(tr, "damping", 100.0);
    let long = t.panel(tr).strike.unwrap().ticks.len();
    assert!(long > short, "{short} -> {long} ticks");
    assert_eq!(long, preview::MAX_SECONDS + 1);
}

#[test]
fn the_outline_and_the_bars_stay_inside_the_well() {
    let (t, tr) = T::open();
    let s = t.panel(tr).strike.unwrap();
    assert!(s.outline[0] >= s.plot[1] - 0.01 && s.outline[1] <= s.plot[3] + 0.01, "{:?} in {:?}", s.outline, s.plot);
    for b in &s.bars {
        assert!(
            b[0] >= s.strip[0] - 0.01 && b[2] <= s.strip[2] + 0.01 && b[1] >= s.strip[1] - 0.01 && b[3] <= s.strip[3] + 0.01,
            "{b:?} in {:?}",
            s.strip
        );
    }
    for (label, r) in &s.ticks {
        assert!(r[0] >= s.well[0] && r[2] <= s.well[2], "{label} {r:?}");
    }
    assert_eq!(s.ticks.first().map(|x| x.0.as_str()), Some("0"));
}

#[test]
fn chord_strings_names_its_chord_from_structure_and_voices() {
    let (mut t, tr) = T::open();
    t.set(tr, "model", CHORD_STRINGS as f32);
    // Structure 40% picks chord 4 of 11 (the module's scaler: round(0.4 * 10)): m7 at 1 or 2 voices.
    t.set(tr, "structure", 40.0);
    t.set(tr, "polyphony", 1.0);
    assert_eq!(t.panel(tr).strike.unwrap().readout, "STRIKE · Chord Strings · CHORD m7");
    t.set(tr, "structure", 100.0);
    assert_eq!(t.panel(tr).strike.unwrap().readout, "STRIKE · Chord Strings · CHORD maj");
    // At 4 voices a voice is two strings: the row names an interval.
    t.set(tr, "polyphony", 2.0);
    t.set(tr, "structure", 40.0);
    assert_eq!(t.panel(tr).strike.unwrap().readout, "STRIKE · Chord Strings · CHORD 4th");
    // Negative control: another model names no chord.
    t.set(tr, "model", 0.0);
    assert_eq!(t.panel(tr).strike.unwrap().readout, "STRIKE · Modal");
}

#[test]
fn dragging_the_pad_sets_brightness_and_damping_in_one_undo_step() {
    let (mut t, tr) = T::open();
    let pad = t.in_view(tr, |p| p.hero.pad);
    let before = t.undo_len();
    let at = (pad[0] + (pad[2] - pad[0]) * 0.25, pad[1] + (pad[3] - pad[1]) * 0.25);
    t.drag(mid(pad), at, false);
    let (b, d) = (t.param(tr, "brightness"), t.param(tr, "damping"));
    assert!((b - 25.0).abs() < 2.0 && (d - 75.0).abs() < 2.0, "brightness {b}, damping {d}");
    assert_eq!(t.undo_len(), before + 1, "one undo step");
    let h = t.panel(tr).hero;
    assert_eq!(h.pad_labels, ["BRIGHTNESS →".to_string(), "↑ DAMPING".to_string()]);
    assert_eq!((h.timbre_text.as_str(), h.morph_text.as_str()), (t.row(tr, "brightness").value.as_str(), t.row(tr, "damping").value.as_str()));
    assert!(t.painted("B").0 >= 1 && t.painted("D").0 >= 1, "the readouts' letters");
    // A double click resets both to their defaults.
    t.age_clicks();
    let pad = t.in_view(tr, |p| p.hero.pad);
    t.click(mid(pad), 2);
    let def = |id: &str| info().param(id).unwrap().default;
    assert_eq!((t.param(tr, "brightness"), t.param(tr, "damping")), (def("brightness"), def("damping")));
}

/// Presses at `at`, moves down `steps` points one point a frame (synthetic frames, no clock) and
/// releases; whether the pad held the drag on the last move.
fn press_and_move_down(t: &mut T, tr: TrackId, at: egui::Pos2, steps: usize) -> bool {
    use egui::{Event, Modifiers, PointerButton};
    let pad = egui::Id::new(("resonator_pad", t.window(tr).uid));
    t.frame_with(vec![Event::PointerMoved(at)]);
    t.frame_with(vec![Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }]);
    let mut end = at;
    for k in 1..=steps {
        end = egui::pos2(at.x, at.y + k as f32);
        t.frame_with(vec![Event::PointerMoved(end)]);
    }
    let held = t.ctx.dragged_id() == Some(pad);
    t.frame_with(vec![Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }]);
    t.frames(1);
    held
}

#[test]
fn the_dot_at_the_top_edge_takes_a_press_on_its_upper_half() {
    // Damping at its top puts the dot on the pad's top edge, half of it above the pad: a press on
    // that half missed the pad, so the dot would not move at a high Damping and moved once lowered.
    let (mut t, tr) = T::open();
    t.set(tr, "damping", 100.0);
    let pad = t.in_view(tr, |p| p.hero.pad);
    let dot = t.panel(tr).hero.pad_point;
    let press = egui::pos2(dot[0], dot[1] - 6.0);
    assert!(press.y < pad[1], "the press is on the dot, above the pad's rect ({} over {})", press.y, pad[1]);
    let before = t.undo_len();
    let brightness = t.param(tr, "brightness");
    assert!(press_and_move_down(&mut t, tr, press, 40), "the pad holds the drag");
    // The dot retains the six-point grab offset: all 40 points lower Damping.
    let h = pad[3] - pad[1] - 2.0;
    let want = 100.0 * (1.0 - 40.0 / h);
    let d = t.param(tr, "damping");
    assert!((d - want).abs() < 0.001, "damping {d}, the travel's {want}");
    assert_eq!(t.param(tr, "brightness"), brightness, "the other axis does not jump");
    assert!((t.panel(tr).hero.pad_point[1] - (dot[1] + 40.0)).abs() < 0.001, "the dot retains the grab offset");
    assert_eq!(t.undo_len(), before + 1, "one undo step for the outer-half grab");
    t.app.run("edit.undo", serde_json::json!({})).unwrap();
    t.frames(1);
    assert_eq!(t.param(tr, "damping"), 100.0);
    assert_eq!(t.param(tr, "brightness"), brightness);
    // Negative control: a press above the pad away from the dot (past its rim) grabs nothing.
    t.set(tr, "damping", 100.0);
    let dot = t.panel(tr).hero.pad_point;
    let off = egui::pos2(dot[0], dot[1] - crate::instrument_editor::hero::GRAB - 2.0);
    assert!(!press_and_move_down(&mut t, tr, off, 40), "outside the pad and the dot: no drag");
    assert_eq!(t.param(tr, "damping"), 100.0);
}

#[test]
fn edge_and_corner_grabs_each_make_one_undo_step_at_every_scale() {
    use egui::{Event, Modifiers, PointerButton, pos2, vec2};
    for scale in [1.0, 1.5, 2.0] {
        let (mut t, tr) = T::open();
        t.ctx.set_pixels_per_point(scale);
        t.frames(3);
        assert_eq!(t.ctx.pixels_per_point(), scale);
        for (values, outward) in [
            ([100.0, 50.0], vec2(1.0, 0.0)),
            ([50.0, 100.0], vec2(0.0, -1.0)),
            ([0.0, 50.0], vec2(-1.0, 0.0)),
            ([50.0, 0.0], vec2(0.0, 1.0)),
            ([100.0, 100.0], vec2(0.6, -0.8)),
        ] {
            t.set(tr, "brightness", values[0]);
            t.set(tr, "damping", values[1]);
            let pad = t.in_view(tr, |p| p.hero.pad);
            let dot = t.panel(tr).hero.pad_point;
            let press = pos2(dot[0], dot[1]) + outward * 6.0;
            let before = t.undo_len();
            t.frame_with(vec![Event::PointerMoved(press)]);
            t.frame_with(vec![Event::PointerButton { pos: press, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }]);
            // Several recognized frames must merge into the same undo entry.
            for step in [10.0, 15.0, 20.0] {
                t.frame_with(vec![Event::PointerMoved(press - outward * step)]);
            }
            let end = press - outward * 20.0;
            t.frame_with(vec![Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }]);
            t.frames(1);
            let want = [values[0] - outward.x * 2000.0 / (pad[2] - pad[0] - 2.0), values[1] + outward.y * 2000.0 / (pad[3] - pad[1] - 2.0)];
            for (id, expected) in [("brightness", want[0]), ("damping", want[1])] {
                assert!((t.param(tr, id) - expected).abs() < 0.001, "{id}: {} != {expected}", t.param(tr, id));
            }
            assert_eq!(t.undo_len(), before + 1);
            t.app.run("edit.undo", serde_json::json!({})).unwrap();
            t.frames(1);
            assert_eq!([t.param(tr, "brightness"), t.param(tr, "damping")], values);
        }
    }
}

#[test]
fn a_route_to_brightness_draws_its_trail_on_the_pad() {
    let (mut t, tr) = T::open();
    assert!(t.panel(tr).hero.pad_trails.is_empty());
    t.set(tr, "mod1_source", 1.0);
    t.set(tr, "mod1_dest", 3.0);
    t.set(tr, "mod1_amount", 30.0);
    let trails = t.panel(tr).hero.pad_trails;
    assert_eq!(trails.len(), 1);
    assert!(trails[0][2] > trails[0][0] && (trails[0][3] - trails[0][1]).abs() < 0.01, "across: {trails:?}");
    // Damping's route trails up.
    t.set(tr, "mod2_source", 2.0);
    t.set(tr, "mod2_dest", 4.0);
    t.set(tr, "mod2_amount", 30.0);
    let trails = t.panel(tr).hero.pad_trails;
    assert!(trails.iter().any(|x| x[3] < x[1] && (x[2] - x[0]).abs() < 0.01), "up: {trails:?}");
}

#[test]
fn the_picker_lists_six_models_in_one_row_without_a_group_column_and_selects_on_click() {
    let (mut t, tr) = T::open();
    let h = t.panel(tr).hero;
    assert_eq!(h.picker.len(), 6);
    assert!(h.groups.is_empty(), "one group: no label column");
    let row = h.picker[0].1[1];
    assert!(h.picker.iter().all(|(_, r, _)| (r[1] - row).abs() < 0.01), "one row");
    assert!((h.picker[0].1[0] - (h.panel[0] + crate::tokens::layout::PANEL_PADDING[1])).abs() < 0.6, "the grid starts at the panel's padding");
    let names: Vec<&str> = h.picker_names.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["Modal", "Sympathetic", "Inharmonic", "FM Voice", "Chords", "Str + Reverb"]);
    let fm = h.picker.iter().find(|p| p.0 == 3).unwrap().1;
    let before = t.undo_len();
    t.click(mid(fm), 1);
    assert_eq!(t.param(tr, "model"), 3.0);
    assert_eq!(t.undo_len(), before + 1);
    assert!(t.panel(tr).hero.picker.iter().find(|p| p.0 == 3).unwrap().2, "selected");
    // The arrows move within the six while the picker has the focus.
    t.key("ArrowRight");
    assert_eq!(t.param(tr, "model"), 4.0);
    t.key("ArrowDown");
    assert_eq!(t.param(tr, "model"), 4.0, "one row: down goes nowhere");
}

#[test]
fn the_strums_and_rate_lines_sit_under_the_picker() {
    let (t, tr) = T::open();
    let p = t.panel(tr);
    let texts: Vec<&str> = p.notes.iter().map(|n| n.0.as_str()).collect();
    assert_eq!(texts, [super::STRUMS, super::RATE]);
    let picker_bottom = p.hero.picker.iter().map(|x| x.1[3]).fold(0.0, f32::max);
    assert!(p.notes.iter().all(|n| n.1[1] >= picker_bottom && n.1[3] <= p.hero.panel[3]), "{:?}", p.notes);
}

#[test]
fn the_note_follows_the_middle_c_setting() {
    let (mut t, tr) = T::open();
    assert!(t.panel(tr).strike.unwrap().right.starts_with("C3 · "));
    t.app.run("options.middle_c", serde_json::json!({"value": "C4"})).unwrap();
    t.frames(1);
    assert!(t.panel(tr).strike.unwrap().right.starts_with("C4 · "));
    assert_eq!(sent(&t, tr), Request::defaults(), "the setting names the note; the strike is the same");
}
