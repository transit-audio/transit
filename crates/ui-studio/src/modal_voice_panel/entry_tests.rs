//! A knob's value field in the designed instrument editors (#778), one knob per parameter form: the
//! field opens on the stored value exactly (not the rounded text the knob prints), an unchanged
//! Enter or click elsewhere keeps the value bit for bit with no undo step and no gesture, and a
//! typed new value still commits once.

use super::test_rig::{T, mid};
use serde_json::json;
use transit_model::TrackId;

/// One knob per form, a stored value the knob's printed text does not read back to, the printed
/// text and the text the field opens with.
const FORMS: [(&str, f32, &str, &str); 7] = [
    ("contour", 46.875, "47%", "46.875%"),
    ("level", -12.34, "-12.3 dB", "-12.34 dB"),
    ("tune", 3.4, "3 st", "3.4 st"),
    ("amp_attack", 2.345, "2.35 ms", "2.345 ms"),
    ("cutoff", 1234.5, "1.23 kHz", "1234.5 Hz"),
    ("lfo2_rate", 2.345, "2.3 Hz", "2.345 Hz"),
    // A sync division opens on its name: no exact form to show, so only the unchanged commit
    // protects it.
    ("lfo1_division", 5.0, "", ""),
];

/// The Modal Voice with both extension sections open, LFO 1 synced (its Division knob drawn), and
/// every knob of [`FORMS`] at its stored value.
fn editor() -> (T, TrackId) {
    let (mut t, tr) = T::open();
    t.set(tr, "shaper", 1.0);
    t.set(tr, "mod1_source", 1.0);
    t.set(tr, "mod1_dest", 3.0);
    t.set(tr, "lfo1_sync", 1.0);
    t.expand(tr);
    for (param, stored, printed, _) in FORMS {
        t.set(tr, param, stored);
        assert_eq!(t.param(tr, param).to_bits(), stored.to_bits(), "{param}");
        if !printed.is_empty() {
            assert_eq!(t.row(tr, param).value, printed, "{param} prints rounded");
        }
    }
    (t, tr)
}

/// The text `param`'s field opens with (a division: its name).
fn opens_with(param: &str) -> String {
    let (_, stored, _, open) = FORMS.iter().copied().find(|f| f.0 == param).unwrap();
    if open.is_empty() { transit_dsp::plugin_info(super::MODAL_VOICE).unwrap().param(param).unwrap().format(stored) } else { open.to_string() }
}

/// Clicks `param`'s value so its field opens, and checks the text it opens with.
fn open_field(t: &mut T, tr: TrackId, param: &str) {
    let id = param.to_string();
    let v = t.in_view(tr, |p| p.ins.knob(&id).unwrap_or_else(|| panic!("a knob for `{id}`")).knob.value);
    t.click(mid(v), 1);
    assert!(t.panel(tr).ins.knob(param).unwrap().knob.editing, "a click on {param}'s value opens its field");
    let knob_id = egui::Id::new(("macro_osc_knob", t.window(tr).uid, param));
    let text = t.ctx.data(|d| d.get_temp::<String>(knob_id.with("editing")));
    // The exact text where it fits the value row, else the printed text with the exact one as the
    // tooltip (the maintainer's decision, 2026-12-10).
    let exact = t.ctx.data(|d| d.get_temp::<String>(knob_id.with("exact")));
    assert_eq!(exact.or(text), Some(opens_with(param)), "{param}'s field opens on its exact value, or has it as its tooltip");
}

fn click_elsewhere(t: &mut T, tr: TrackId) {
    let w = t.panel(tr).ins.window;
    t.click((w[0] + 6.0, (w[1] + w[3]) / 2.0), 1);
}

#[test]
fn an_unchanged_enter_keeps_every_form_bit_for_bit_with_no_undo_step_or_gesture() {
    let (mut t, tr) = editor();
    for (param, stored, ..) in FORMS {
        let undo = t.undo_len();
        open_field(&mut t, tr, param);
        t.key("Enter");
        assert!(!t.panel(tr).ins.knob(param).unwrap().knob.editing, "Enter closes {param}'s field");
        assert_eq!(t.param(tr, param).to_bits(), stored.to_bits(), "{param} after an unchanged Enter: {}", t.param(tr, param));
        assert_eq!(t.undo_len(), undo, "an unchanged Enter on {param} adds no undo step");
        // A write is a gesture (touch and merge) that only a pointer release ends; Enter is none.
        assert!(!t.app.builtin_editor.gesture, "an unchanged Enter on {param} starts no gesture");
    }
}

#[test]
fn an_unchanged_click_elsewhere_keeps_every_form_bit_for_bit_with_no_undo_step() {
    let (mut t, tr) = editor();
    for (param, stored, ..) in FORMS {
        let undo = t.undo_len();
        open_field(&mut t, tr, param);
        click_elsewhere(&mut t, tr);
        assert!(!t.panel(tr).ins.knob(param).unwrap().knob.editing, "a click elsewhere closes {param}'s field");
        assert_eq!(t.param(tr, param).to_bits(), stored.to_bits(), "{param} after a focus-loss commit: {}", t.param(tr, param));
        assert_eq!(t.undo_len(), undo, "a focus-loss commit on {param} adds no undo step");
    }
}

#[test]
fn a_typed_value_commits_once_with_one_undo_step() {
    let (mut t, tr) = editor();
    // Division 6 is `1/16` in the table (stored 5, `1/8`).
    for (param, typed, want) in [("contour", "60", 60.0f32), ("level", "-6 dB", -6.0), ("cutoff", "1.5k", 1500.0), ("lfo1_division", "1/16", 6.0)] {
        let undo = t.undo_len();
        open_field(&mut t, tr, param);
        t.send("ui.key", json!({"key": "A", "command": true}));
        t.send("ui.text", json!({"text": typed}));
        t.key("Enter");
        assert_eq!(t.param(tr, param), want, "{param} typed `{typed}`");
        assert_eq!(t.undo_len(), undo + 1, "one undo step for {param}");
        assert!(t.app.builtin_editor.gesture, "the typed write is a gesture (the observable the unchanged test reads)");
        t.frames(4);
        assert_eq!(t.undo_len(), undo + 1, "{param}: the commit does not repeat");
    }
}

#[test]
fn every_open_field_keeps_its_value_box_at_the_reference_scale_in_the_shipped_fonts() {
    // 1.5 pixels per point, the IBM Plex fonts the app ships: each field opens in the value row's
    // box, no knob grows, and no opening text is wider than the box: an exact text that does not
    // fit opens on the printed text (the maintainer's decision, 2026-12-10; it scrolled before).
    let (mut t, tr) = editor();
    t.ctx.set_pixels_per_point(1.5);
    t.frames(3);
    let (mut scrolled, mut rounded) = (0, 0);
    for (param, ..) in FORMS {
        let before = t.panel(tr).ins.knob(param).unwrap().knob.rect;
        open_field(&mut t, tr, param);
        let k = t.panel(tr).ins.knob(param).unwrap().knob.clone();
        let (field, text_w) = k.field.unwrap_or_else(|| panic!("{param}'s open field is recorded"));
        assert!(field[0] >= k.value[0] - 0.01 && field[2] <= k.value[2] + 0.01, "{param}: the field {field:?} keeps the value box {:?}", k.value);
        assert_eq!(k.rect[2] - k.rect[0], before[2] - before[0], "{param}: the knob does not widen");
        scrolled += usize::from(text_w > field[2] - field[0]);
        rounded += usize::from(k.field_exact.is_some());
        t.key("Escape");
    }
    // Some exact texts are wider than their box (two of these when written): the rounded path is
    // exercised, not only texts that fit, and none scrolls.
    assert_eq!(scrolled, 0, "no opening text is wider than its box");
    assert!(rounded > 0, "{rounded} fields opened on the printed text");
}
