//! Typing into the FM Pair's ratio knobs (Flow and Mallet print the quantized ratio, `2.00:1`): the
//! field opens on the parameter's own percentage, an unchanged commit (Enter or a click elsewhere)
//! and Escape keep the stored value bit for bit and add no undo step, a typed percentage sets the
//! parameter, and ratio syntax is refused rather than read as its number.

use super::models::FM_PAIR;
use super::test_rig::{T, mid};
use serde_json::json;
use transit_model::TrackId;

/// Each ratio knob, the value it is stored at (one the knob's own percent text, `46.9%` and
/// `75.0%`, would not read back to), and the field's opening text.
const RATIO_KNOBS: [(&str, f32, &str); 2] = [("flow", 46.875, "46.875%"), ("mallet", 74.96, "74.96%")];

/// The FM Pair with Flow on the 2:1 plateau and Mallet on the 4:1 plateau.
fn fm_pair() -> (T, TrackId) {
    let (mut t, tr) = T::open();
    t.set(tr, "model", FM_PAIR as f32);
    for (param, stored, _) in RATIO_KNOBS {
        t.set(tr, param, stored);
        assert_eq!(t.param(tr, param).to_bits(), stored.to_bits());
    }
    assert_eq!(t.row(tr, "flow").value, "2.00:1");
    assert_eq!(t.row(tr, "mallet").value, "4.00:1");
    (t, tr)
}

/// Clicks `param`'s value row so its field opens for typing; it opens on the parameter's own
/// percentage, never the printed ratio.
fn open_field(t: &mut T, tr: TrackId, param: &str) {
    let id = param.to_string();
    let v = t.in_view(tr, |p| p.ins.knob(&id).unwrap().knob.value);
    t.click(mid(v), 1);
    assert!(t.panel(tr).ins.knob(param).unwrap().knob.editing, "a click on {param}'s value opens its field");
    let uid = t.window(tr).uid;
    let knob_id = egui::Id::new(("macro_osc_knob", uid, param));
    let text = t.ctx.data(|d| d.get_temp::<String>(knob_id.with("editing")));
    // Where the exact percentage does not fit, the field opens on the parameter's own rounded
    // percentage (never the ratio) with the exact one as the tooltip (2026-12-10).
    let exact = t.ctx.data(|d| d.get_temp::<String>(knob_id.with("exact")));
    let want = RATIO_KNOBS.iter().find(|k| k.0 == param).unwrap().2;
    assert_eq!(exact.or(text.clone()).as_deref(), Some(want), "{param}'s field opens on its percentage, or has it as its tooltip");
    assert!(text.is_some_and(|t| t.ends_with('%')), "{param}: the field opens on a percentage, never the printed ratio");
}

/// Replaces the field's text with `text` (Ctrl+A, then the text).
fn retype(t: &mut T, text: &str) {
    t.send("ui.key", json!({"key": "A", "command": true}));
    t.send("ui.text", json!({"text": text}));
}

/// A click on the window's empty left margin: the field loses the keyboard.
fn click_elsewhere(t: &mut T, tr: TrackId) {
    let w = t.panel(tr).ins.window;
    t.click((w[0] + 6.0, (w[1] + w[3]) / 2.0), 1);
}

#[test]
fn an_unchanged_enter_keeps_the_ratio_knobs_value_and_history() {
    let (mut t, tr) = fm_pair();
    for (param, stored, _) in RATIO_KNOBS {
        let undo = t.undo_len();
        open_field(&mut t, tr, param);
        t.key("Enter");
        assert!(!t.panel(tr).ins.knob(param).unwrap().knob.editing, "Enter closes {param}'s field");
        assert_eq!(t.param(tr, param).to_bits(), stored.to_bits(), "{param} after an unchanged Enter: {}", t.param(tr, param));
        assert_eq!(t.undo_len(), undo, "an unchanged Enter on {param} adds no undo step");
        assert_eq!(t.row(tr, param).value, if param == "flow" { "2.00:1" } else { "4.00:1" }, "the ratio prints again");
    }
}

#[test]
fn an_unchanged_click_elsewhere_keeps_the_ratio_knobs_value_and_history() {
    let (mut t, tr) = fm_pair();
    for (param, stored, _) in RATIO_KNOBS {
        let undo = t.undo_len();
        open_field(&mut t, tr, param);
        click_elsewhere(&mut t, tr);
        assert!(!t.panel(tr).ins.knob(param).unwrap().knob.editing, "a click elsewhere closes {param}'s field");
        assert_eq!(t.param(tr, param).to_bits(), stored.to_bits(), "{param} after a focus-loss commit: {}", t.param(tr, param));
        assert_eq!(t.undo_len(), undo, "a focus-loss commit on {param} adds no undo step");
    }
}

#[test]
fn escape_keeps_the_ratio_knobs_value_and_history() {
    let (mut t, tr) = fm_pair();
    for (param, stored, _) in RATIO_KNOBS {
        let undo = t.undo_len();
        open_field(&mut t, tr, param);
        retype(&mut t, "12");
        t.key("Escape");
        assert!(!t.panel(tr).ins.knob(param).unwrap().knob.editing, "Escape closes {param}'s field");
        assert_eq!(t.param(tr, param).to_bits(), stored.to_bits(), "{param} after Escape: {}", t.param(tr, param));
        assert_eq!(t.undo_len(), undo, "Escape on {param} adds no undo step");
    }
}

#[test]
fn a_typed_percentage_sets_a_ratio_knob() {
    let (mut t, tr) = fm_pair();
    for (param, typed, want) in [("flow", "60", 60.0f32), ("mallet", "12.5%", 12.5)] {
        let undo = t.undo_len();
        open_field(&mut t, tr, param);
        retype(&mut t, typed);
        t.key("Enter");
        assert_eq!(t.param(tr, param), want, "{param} typed `{typed}`");
        assert_eq!(t.undo_len(), undo + 1, "one undo step for {param}");
    }
}

#[test]
fn ratio_syntax_never_becomes_a_percentage() {
    let (mut t, tr) = fm_pair();
    for (param, stored, _) in RATIO_KNOBS {
        for typed in ["3:1", "2.00:1", "8 : 1"] {
            let undo = t.undo_len();
            open_field(&mut t, tr, param);
            retype(&mut t, typed);
            t.key("Enter");
            assert_eq!(t.param(tr, param).to_bits(), stored.to_bits(), "{param} typed `{typed}`: {}", t.param(tr, param));
            assert_eq!(t.undo_len(), undo, "`{typed}` on {param} adds no undo step");
        }
    }
}
