//! The design knob: geometry from tokens.json, the layout under the dial, the tokens per state,
//! and the gestures (drag, Shift drag, double-click, scroll, click the value and type).

use super::knob::{self, Knob, KnobOut, Size, State};
use super::test_support::{Rig, inside, mid, size};
use crate::theme::{DARK, LIGHT};
use egui::{Event, Key, Modifiers, vec2};

fn id() -> egui::Id {
    egui::Id::new("k")
}

fn draw(ui: &mut egui::Ui, k: &Knob) -> KnobOut {
    knob::show(ui, id(), k)
}

#[test]
fn the_sweep_is_270_degrees_from_7_oclock_and_bipolar_arcs_start_at_12() {
    assert_eq!((knob::angle(0.0), knob::angle(0.5), knob::angle(1.0)), (-135.0, 0.0, 135.0));
    assert_eq!(knob::angle(3.0), 135.0, "clamped");
    assert_eq!(knob::arc_span(0.25, false), [-135.0, -67.5], "unipolar from 7 o'clock");
    assert_eq!(knob::arc_span(0.25, true), [-67.5, 0.0], "bipolar from 12 o'clock, toward the value");
    assert_eq!(knob::arc_span(0.75, true), [0.0, 67.5]);
    assert_eq!(knob::mod_span(0.5, knob::one_sided(0.25)), [0.0, 67.5], "base to base plus depth");
    assert_eq!(knob::mod_span(0.5, knob::one_sided(-0.25)), [-67.5, 0.0], "negative depth runs backward");
    assert_eq!(knob::mod_span(0.9, knob::one_sided(0.5)), [108.0, 135.0], "clamped at the stop");
    assert_eq!(knob::mod_span(0.5, [-0.25, 0.25]), [-67.5, 67.5], "a reach both ways spans both sides of the value");
    assert_eq!(knob::mod_span(0.25, [-0.5, 0.5]), [-135.0, 67.5], "an end past a stop clamped there");
}

#[test]
fn sizes_and_radii_scale_the_100_unit_box() {
    let mut rig = Rig::new();
    for (size, d) in [(Size::L, 72.0), (Size::M, 44.0), (Size::S, 38.0)] {
        let out = rig.idle(|ui| draw(ui, &Knob { size, ..Knob::new("Cutoff", "1.20 kHz", 0.5) }));
        let l = out.layout;
        assert_eq!(size_of(l.dial), (d, d), "{size:?}");
        let s = d / 100.0;
        assert_eq!(l.radii, [40.0 * s, 47.0 * s, 28.0 * s], "{size:?}: track, ring, cap radii");
        // Label below the dial, value below the label, all inside the cell.
        assert!(l.label[1] >= l.dial[3] && l.value[1] >= l.label[3], "{l:?}");
        for r in [l.dial, l.label, l.value] {
            assert!(inside(r, l.rect), "{r:?} in {:?}", l.rect);
        }
    }
}

fn size_of(r: [f32; 4]) -> (f32, f32) {
    size(r)
}

#[test]
fn each_state_paints_its_tokens_in_both_themes() {
    for (theme, t) in [(egui::Theme::Dark, &DARK), (egui::Theme::Light, &LIGHT)] {
        let mut rig = Rig::themed(theme);
        let l = rig.idle(|ui| draw(ui, &Knob::new("Cutoff", "1.20 kHz", 0.3))).layout;
        assert_eq!((l.state, l.cap, l.arc, l.pointer), (State::Default, t.knob_cap, t.signal, t.text), "{theme:?}");
        assert_eq!(l.mod_deg, None, "no ring without modulation");
        let ring = Some(knob::one_sided(0.2));
        let l = rig.idle(|ui| draw(ui, &Knob { modulation: ring, ..Knob::new("Cutoff", "1.20 kHz", 0.3) })).layout;
        assert_eq!(l.state, State::Modulated);
        assert_eq!(l.mod_deg, Some(knob::mod_span(0.3, knob::one_sided(0.2))));
        let l = rig.idle(|ui| draw(ui, &Knob { disabled: true, modulation: ring, ..Knob::new("Cutoff", "1.20 kHz", 0.3) })).layout;
        assert_eq!((l.state, l.arc, l.pointer), (State::Disabled, t.ink_ghost, t.ink_arrow), "{theme:?}");
        assert_eq!(l.mod_deg, None, "a disabled knob hides its ring");
        // Hovered: the cap lifts.
        let at = mid(l.dial);
        let l = rig.frame(vec![Event::PointerMoved(at)], |ui| draw(ui, &Knob::new("Cutoff", "1.20 kHz", 0.3))).layout;
        assert_eq!((l.state, l.cap), (State::Active, t.knob_cap_active), "{theme:?}");
    }
}

#[test]
fn dragging_up_raises_shift_is_ten_times_finer_and_a_disabled_knob_ignores_it() {
    let mut rig = Rig::new();
    let dial = rig.idle(|ui| draw(ui, &Knob::new("Gain", "0.0 dB", 0.5))).layout.dial;
    let moved = |rig: &mut Rig, disabled: bool| -> f32 {
        let mut v = 0.5;
        rig.drag(mid(dial), vec2(0.0, -40.0), 4, |ui| {
            let out = draw(ui, &Knob { disabled, ..Knob::new("Gain", "0.0 dB", v) });
            if let Some(n) = out.value {
                v = n;
            }
        });
        v
    };
    let coarse = moved(&mut rig, false);
    assert!((coarse - (0.5 + 40.0 / knob::DRAG_PX)).abs() < 1e-4, "{coarse}");
    rig.modifiers = Modifiers::SHIFT;
    let fine = moved(&mut rig, false);
    assert!((fine - (0.5 + 40.0 / knob::DRAG_PX / 10.0)).abs() < 1e-4, "{fine}");
    rig.modifiers = Modifiers::NONE;
    assert_eq!(moved(&mut rig, true), 0.5);
}

#[test]
fn double_click_resets_to_the_default() {
    let mut rig = Rig::new();
    let k = |v| Knob { default: 0.25, ..Knob::new("Gain", "0.0 dB", v) };
    let dial = rig.idle(|ui| draw(ui, &k(0.8))).layout.dial;
    let at = mid(dial);
    let mut got = None;
    for events in
        [Rig::press(at, Modifiers::NONE), Rig::release(at, Modifiers::NONE), Rig::press(at, Modifiers::NONE), Rig::release(at, Modifiers::NONE)]
    {
        let out = rig.frame(events, |ui| draw(ui, &k(0.8)));
        got = got.or(out.value);
    }
    assert_eq!(got, Some(0.25));
}

/// A double click soon after any other click is a triple click to egui (within twice
/// `max_double_click_delay` of the click before last); it resets all the same (326-X), as three
/// clicks on the dial do.
#[test]
fn a_triple_click_resets_too() {
    let k = |v| Knob { default: 0.25, ..Knob::new("Gain", "0.0 dB", v) };
    for elsewhere in [true, false] {
        let mut rig = Rig::new();
        let dial = rig.idle(|ui| draw(ui, &k(0.8))).layout.dial;
        let at = mid(dial);
        // The first click: elsewhere on the screen (a track, another control), or on the dial.
        let first = if elsewhere { egui::pos2(700.0, 500.0) } else { at };
        let mut clicks = vec![Rig::press(first, Modifiers::NONE), Rig::release(first, Modifiers::NONE)];
        for _ in 0..2 {
            clicks.push(Rig::press(at, Modifiers::NONE));
            clicks.push(Rig::release(at, Modifiers::NONE));
        }
        let mut on_triple = Vec::new();
        for events in clicks {
            let out = rig.frame(events, |ui| draw(ui, &k(0.8)));
            if out.response.triple_clicked() {
                // Negative control: egui reports this click as a triple and not as a double, so
                // only the triple branch can reset on it.
                assert!(!out.response.double_clicked());
                on_triple.push(out.value);
            }
        }
        assert_eq!(on_triple, [Some(0.25)], "the triple click resets (elsewhere first: {elsewhere})");
    }
}

#[test]
fn ctrl_scrolling_nudges_by_one_step_per_notch_and_a_plain_wheel_does_nothing() {
    let mut rig = Rig::new();
    let dial = rig.idle(|ui| draw(ui, &Knob::new("Gain", "0.0 dB", 0.5))).layout.dial;
    let out = rig.frame(Rig::wheel(mid(dial), 40.0, Modifiers::COMMAND), |ui| draw(ui, &Knob::new("Gain", "0.0 dB", 0.5)));
    assert_eq!(out.value, Some(0.51));
    let out = rig.frame(Rig::wheel(mid(dial), -40.0, Modifiers::CTRL), |ui| draw(ui, &Knob::new("Gain", "0.0 dB", 0.5)));
    assert_eq!(out.value, Some(0.49));
    // A plain wheel is the scroll area's, never the knob's.
    let out = rig.frame(Rig::wheel(mid(dial), 40.0, Modifiers::NONE), |ui| draw(ui, &Knob::new("Gain", "0.0 dB", 0.5)));
    assert_eq!(out.value, None);
    assert!((knob::nudged(0.5, 1.0, true) - (0.5 + 0.001)).abs() < 1e-6, "Shift nudges finer");
}

#[test]
fn clicking_the_value_opens_a_field_and_enter_returns_the_typed_text() {
    let mut rig = Rig::new();
    let k = Knob::new("Cutoff", "1.20 kHz", 0.5);
    let value = rig.idle(|ui| draw(ui, &k)).layout.value;
    let out = rig.click(mid(value), |ui| draw(ui, &k));
    let out = if out.layout.editing { out } else { rig.idle(|ui| draw(ui, &k)) };
    assert!(out.layout.editing, "the value field opens");
    rig.frame(vec![Event::Key { key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND }], |ui| draw(ui, &k));
    rig.frame(vec![Event::Text("440 Hz".into())], |ui| draw(ui, &k));
    let out = rig
        .frame(vec![Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }], |ui| draw(ui, &k));
    assert_eq!(out.typed.as_deref(), Some("440 Hz"));
    assert!(!out.layout.editing, "Enter closes the field");
    assert_eq!(out.value, None, "typing reports text; the caller parses it");
}

#[test]
fn a_drag_accumulates_so_a_rounding_caller_follows_a_slow_pointer() {
    // A caller that rounds to 4 steps (a Choice) and passes the rounded value back. Each frame's
    // 2 points are 1 percent of the travel, far under the half step of 12.5 percent.
    let round = |n: f32| (n * 4.0).round() / 4.0;
    let mut rig = Rig::new();
    let dial = rig.idle(|ui| draw(ui, &Knob::new("Rate", "1/4", 0.5))).layout.dial;
    let mut shown = 0.5;
    let mut painted = Vec::new();
    rig.drag(mid(dial), vec2(0.0, -160.0), 40, |ui| {
        let out = draw(ui, &Knob::new("Rate", "1/4", shown));
        painted.push(out.layout.pointer_deg);
        if let Some(n) = out.value {
            shown = round(n);
        }
    });
    assert_eq!(shown, 1.0, "160 points up is 80 percent: it reaches the top step");
    // The dial painted only stored values, never the raw position between steps.
    for deg in painted {
        assert!([0.0, 67.5, 135.0, -67.5, -135.0].iter().any(|s| (deg - s).abs() < 0.01), "{deg}");
    }
    // Negative control: without the gesture's memory (each frame from the rounded value) it never moves.
    let stuck = (0..40).fold(0.5, |n, _| round(knob::dragged(n, -4.0, false)));
    assert_eq!(stuck, 0.5);
}

/// The knob and a second text field (the browser's search, say) side by side.
fn with_field(ui: &mut egui::Ui, k: &Knob, other: &mut String) -> (KnobOut, egui::Response) {
    let out = draw(ui, k);
    let field =
        ui.put(egui::Rect::from_min_size(egui::pos2(300.0, 40.0), vec2(120.0, 20.0)), egui::TextEdit::singleline(other).id(egui::Id::new("other")));
    (out, field)
}

#[test]
fn a_click_elsewhere_commits_the_typed_value_and_hands_the_keyboard_on() {
    // #484: the value field asked for the keyboard every frame, so a click in another field never
    // took it, the typing went on into the value field, and the app's shortcuts stayed dead.
    let mut rig = Rig::new();
    let k = Knob::new("Cutoff", "1.20 kHz", 0.5);
    let mut other = String::new();
    let value = rig.idle(|ui| with_field(ui, &k, &mut other)).0.layout.value;
    rig.click(mid(value), |ui| with_field(ui, &k, &mut other));
    let out = rig.idle(|ui| with_field(ui, &k, &mut other)).0;
    assert!(out.layout.editing, "the value field opens");
    rig.frame(vec![Event::Key { key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND }], |ui| {
        with_field(ui, &k, &mut other)
    });
    rig.frame(vec![Event::Text("440 Hz".into())], |ui| with_field(ui, &k, &mut other));
    // Press in the other field: the knob commits what was typed in that frame.
    let field_at = egui::pos2(360.0, 50.0);
    let mut typed = None;
    for events in [Rig::press(field_at, Modifiers::NONE), Rig::release(field_at, Modifiers::NONE)] {
        let out = rig.frame(events, |ui| with_field(ui, &k, &mut other)).0;
        typed = typed.or(out.typed);
    }
    assert_eq!(typed.as_deref(), Some("440 Hz"), "a click elsewhere commits the typing");
    let (out, field) = rig.idle(|ui| with_field(ui, &k, &mut other));
    assert!(!out.layout.editing, "the value field closed");
    assert!(crate::widgets::value_typing::holds_keyboard(&field), "the clicked field has the keyboard");
    rig.frame(vec![Event::Text("kick".into())], |ui| with_field(ui, &k, &mut other));
    assert_eq!(other, "kick", "typing goes to the clicked field");
    // A click on empty space releases the keyboard altogether.
    rig.click(egui::pos2(600.0, 400.0), |ui| with_field(ui, &k, &mut other));
    assert!(!rig.ctx.egui_wants_keyboard_input(), "nothing holds the keyboard");
}

#[test]
fn escape_gives_the_typing_up_and_nothing_is_returned() {
    let mut rig = Rig::new();
    let k = Knob::new("Cutoff", "1.20 kHz", 0.5);
    let value = rig.idle(|ui| draw(ui, &k)).layout.value;
    rig.click(mid(value), |ui| draw(ui, &k));
    rig.frame(vec![Event::Text("9".into())], |ui| draw(ui, &k));
    let out = rig.frame(vec![Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }], |ui| {
        draw(ui, &k)
    });
    assert_eq!(out.typed, None, "Escape returns no text");
    assert!(!out.layout.editing, "Escape closes the field");
    assert!(!rig.ctx.egui_wants_keyboard_input());
}

fn enter() -> Vec<Event> {
    vec![Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]
}

/// Opens the value field of `k` (the field opens on `edit_text`).
fn open(rig: &mut Rig, k: &Knob) {
    let value = rig.idle(|ui| draw(ui, k)).layout.value;
    rig.click(mid(value), |ui| draw(ui, k));
    assert!(rig.idle(|ui| draw(ui, k)).layout.editing, "the value field opens");
}

#[test]
fn an_unchanged_enter_or_click_elsewhere_commits_nothing() {
    // #778: the field opened on the rounded `47%`, and an Enter without typing wrote 47 back.
    let k = Knob { edit_text: Some("46.875%"), ..Knob::new("Flow", "47%", 0.46875) };
    let mut rig = Rig::new();
    open(&mut rig, &k);
    let out = rig.frame(enter(), |ui| draw(ui, &k));
    assert!(!out.layout.editing, "Enter closes the field");
    assert_eq!((out.typed, out.value, out.reset, out.wheeled), (None, None, false, false), "an unchanged Enter reports nothing");
    let mut other = String::new();
    let mut rig = Rig::new();
    rig.idle(|ui| with_field(ui, &k, &mut other));
    open(&mut rig, &k);
    let field_at = egui::pos2(360.0, 50.0);
    for events in [Rig::press(field_at, Modifiers::NONE), Rig::release(field_at, Modifiers::NONE)] {
        let out = rig.frame(events, |ui| with_field(ui, &k, &mut other)).0;
        assert_eq!((out.typed, out.value), (None, None), "an unchanged click elsewhere reports nothing");
    }
    assert!(!rig.idle(|ui| draw(ui, &k)).layout.editing, "the click closed the field");
}

#[test]
fn text_typed_back_to_what_the_field_opened_with_commits_nothing_and_a_new_text_commits_once() {
    let k = Knob { edit_text: Some("46.875%"), ..Knob::new("Flow", "47%", 0.46875) };
    let mut rig = Rig::new();
    open(&mut rig, &k);
    // The field opens on the exact text where it fits, else on the printed one (2026-12-10).
    let (opened_on, other) = if rig.idle(|ui| draw(ui, &k)).layout.field_exact.is_some() { ("47%", "46.875%") } else { ("46.875%", "47%") };
    let select_all = || vec![Event::Key { key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND }];
    rig.frame(select_all(), |ui| draw(ui, &k));
    rig.frame(vec![Event::Text(opened_on.into())], |ui| draw(ui, &k));
    assert_eq!(rig.frame(enter(), |ui| draw(ui, &k)).typed, None, "the same text again is no change");
    open(&mut rig, &k);
    rig.frame(select_all(), |ui| draw(ui, &k));
    rig.frame(vec![Event::Text(other.into())], |ui| draw(ui, &k));
    let mut typed = vec![rig.frame(enter(), |ui| draw(ui, &k)).typed];
    typed.extend((0..3).map(|_| rig.idle(|ui| draw(ui, &k)).typed));
    assert_eq!(typed, [Some(other.to_string()), None, None, None], "a changed text commits once");
}

#[test]
fn a_long_exact_text_opens_on_the_printed_text_inside_the_value_box_at_the_reference_scale() {
    // The exact text of a stored value is longer than the printed one (`1234.5677 Hz` for
    // `1.23 kHz`); at 1.5 pixels per point the field keeps the value row's box and, as the exact
    // text does not fit it, opens on the printed text with the exact one as its tooltip, unclipped
    // (the maintainer's decision, 2026-12-10; it scrolled before).
    for size in [Size::S, Size::M, Size::L] {
        let k = Knob { size, edit_text: Some("1234.5677 Hz"), ..Knob::new("Cutoff", "1.23 kHz", 0.7) };
        let mut rig = Rig::new();
        rig.ctx.set_pixels_per_point(1.5);
        open(&mut rig, &k);
        let l = rig.idle(|ui| draw(ui, &k)).layout;
        let (field, text_w) = l.field.expect("the open field is recorded");
        assert!(field[0] >= l.value[0] - 0.01 && field[2] <= l.value[2] + 0.01, "{size:?}: the field {field:?} keeps the value box {:?}", l.value);
        assert_eq!(l.field_exact.as_deref(), Some("1234.5677 Hz"), "{size:?}: the exact text is the tooltip");
        assert!(text_w <= size_of(field).0, "{size:?}: the printed text ({text_w}) fits the field ({})", size_of(field).0);
        assert_eq!(size_of(l.rect).0, knob::cell(size).x, "{size:?}: the knob does not widen");
    }
}

#[test]
fn the_open_value_field_is_the_value_rows_box_with_its_text_on_the_printed_texts_line() {
    // The typed-value editor sizes itself like the other readouts' (`value_field_layout_tests`):
    // the value row's box, centered, and the text where the printed text was.
    let y_of = |shapes: &[egui::epaint::ClippedShape], text: &str| {
        let ys: Vec<f32> = shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == text => Some(t.galley.rect.translate(t.pos.to_vec2()).center().y),
                _ => None,
            })
            .collect();
        assert_eq!(ys.len(), 1, "{text:?} painted once: {ys:?}");
        ys[0]
    };
    for ppp in [1.0f32, 1.5, 2.0] {
        for size in [Size::S, Size::M, Size::L] {
            let k = Knob { size, ..Knob::new("Cutoff", "1.20 kHz", 0.5) };
            let mut rig = Rig::new();
            rig.ctx.set_pixels_per_point(ppp);
            rig.idle(|ui| draw(ui, &k));
            let (closed, shapes) = rig.shapes(|ui| draw(ui, &k));
            let closed_y = y_of(&shapes, "1.20 kHz");
            open(&mut rig, &k);
            let (out, shapes) = rig.shapes(|ui| draw(ui, &k));
            let (field, _) = out.layout.field.expect("the open field is recorded");
            let v = closed.layout.value;
            assert!((field[3] - field[1] - (v[3] - v[1])).abs() < 0.01, "{size:?} at {ppp}: the field is the value row's height: {field:?} vs {v:?}");
            let open_y = y_of(&shapes, "1.20 kHz");
            assert!((open_y - closed_y).abs() <= 1.0, "{size:?} at {ppp}: the text stays on its line: {open_y} vs {closed_y}");
        }
    }
}
