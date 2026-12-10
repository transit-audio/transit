//! The Compressor's knob value fields (#778): decibels, a ratio, a time past a second and a
//! percentage open on their stored values exactly, and an unchanged Enter keeps each bit for bit
//! with no undo step and no gesture.

use super::test_rig::{T, mid};
use transit_model::TrackId;

/// Each knob, a stored value its printed text does not read back to, the printed text and the
/// text the field opens with.
const FORMS: [(&str, f32, &str, &str); 4] = [
    ("threshold", -20.26, "-20.3 dB", "-20.26 dB"),
    ("ratio", 4.26, "4.3:1", "4.26:1"),
    ("release", 1234.5, "1.23 s", "1234.5 ms"),
    ("mix", 46.875, "47%", "46.875%"),
];

fn editor() -> (T, TrackId) {
    let (mut t, tr) = T::open();
    for (param, stored, printed, _) in FORMS {
        t.set(tr, param, stored);
        assert_eq!(t.param(tr, param).to_bits(), stored.to_bits(), "{param}");
        assert_eq!(t.row(tr, param).value, printed, "{param} prints rounded");
    }
    (t, tr)
}

#[test]
fn an_unchanged_enter_keeps_each_compressor_knob_bit_for_bit() {
    let (mut t, tr) = editor();
    for (param, stored, _, open) in FORMS {
        let undo = t.undo_len();
        let value = t.panel(tr).knobs.iter().find(|k| k.param == param).unwrap().knob.value;
        t.click(mid(value), 1);
        let edit_id = super::knob_id(t.window(tr).uid, param).with("editing");
        // The exact text where it fits the value row, else the printed text with the exact one as
        // the tooltip (the maintainer's decision, 2026-12-10).
        let exact = t.ctx.data(|d| d.get_temp::<String>(super::knob_id(t.window(tr).uid, param).with("exact")));
        let opened = t.ctx.data(|d| d.get_temp::<String>(edit_id));
        assert_eq!(exact.or(opened).as_deref(), Some(open), "{param}'s field opens on its exact value, or has it as its tooltip");
        t.key("Enter");
        assert_eq!(t.ctx.data(|d| d.get_temp::<String>(edit_id)), None, "Enter closes {param}'s field");
        assert_eq!(t.param(tr, param).to_bits(), stored.to_bits(), "{param} after an unchanged Enter: {}", t.param(tr, param));
        assert_eq!(t.undo_len(), undo, "an unchanged Enter on {param} adds no undo step");
        assert!(!t.app.builtin_editor.gesture, "an unchanged Enter on {param} starts no gesture");
    }
}
