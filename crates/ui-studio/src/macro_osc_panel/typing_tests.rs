//! #778 sweep: a value typed into a knob's field, in the parameter's base unit or another unit the
//! field takes, is stored as the field reads it, and the field reopens on the stored value in the
//! base unit: hertz, milliseconds, percent, decibels and semitones. Driven like a user: a click on
//! the value opens the field, the text replaces it, Enter commits.

use super::test_rig::{T, mid};
use serde_json::json;
use transit_midi::MiddleC;

/// Each knob, the typed text, the value stored and the text the field reopens with.
const CASES: [(&str, &str, f32, &str); 17] = [
    ("cutoff", "1234.5", 1234.5, "1234.5 Hz"),
    ("cutoff", "440 Hz", 440.0, "440 Hz"),
    ("cutoff", "2.5k", 2500.0, "2500 Hz"),
    ("cutoff", "15000", 15000.0, "15000 Hz"),
    ("amp_attack", "12.34", 12.34, "12.34 ms"),
    ("amp_attack", "1.5s", 1500.0, "1500 ms"),
    ("amp_attack", "250 ms", 250.0, "250 ms"),
    ("timbre", "33.3", 33.3, "33.3%"),
    ("timbre", "46.875%", 46.875, "46.875%"),
    ("timbre", "100", 100.0, "100%"),
    ("level", "-12.34", -12.34, "-12.34 dB"),
    ("level", "-6 dB", -6.0, "-6 dB"),
    ("level", "3.5", 3.5, "3.5 dB"),
    ("tune", "7", 7.0, "7 st"),
    ("tune", "-12 st", -12.0, "-12 st"),
    ("tune", "30", 24.0, "24 st"),
    ("drive", "12.5", 12.5, "12.5 dB"),
];

#[test]
fn a_typed_knob_value_reopens_on_what_was_stored() {
    let (mut t, tr) = T::open();
    // The filter and envelope knobs are in the Shaper section.
    t.expand(tr);
    let uid = t.window(tr).uid;
    let info = super::test_rig::info();
    for (param, typed, stored, reopened) in CASES {
        let p = info.param(param).unwrap();
        let read = crate::device_editor::parse(p, typed, MiddleC::C3).unwrap_or_else(|| panic!("{param}: {typed:?} reads"));
        assert_eq!(read.to_bits(), stored.to_bits(), "{param}: {typed:?} reads as {read}");
        let id = param.to_string();
        let edit_id = egui::Id::new(("macro_osc_knob", uid, p.id)).with("editing");
        let open = |t: &mut T| {
            let v = t.in_view(tr, |l| l.knob(&id).unwrap_or_else(|| panic!("a knob for {id}")).knob.value);
            t.click(mid(v), 1);
            t.ctx.data(|d| d.get_temp::<String>(edit_id)).unwrap_or_else(|| panic!("{param}: a click on the value opens its field"))
        };
        open(&mut t);
        t.send("ui.key", json!({"key": "A", "command": true}));
        t.send("ui.text", json!({"text": typed}));
        t.key("Enter");
        assert_eq!(t.ctx.data(|d| d.get_temp::<String>(edit_id)), None, "{param}: Enter closes the field");
        assert_eq!(t.param(tr, param).to_bits(), stored.to_bits(), "{param}: {typed:?} is stored as {}", t.param(tr, param));
        assert_eq!(open(&mut t), reopened, "{param}: {typed:?} reopens");
        // Committed as it opened, it writes nothing.
        t.key("Enter");
        assert_eq!(t.param(tr, param).to_bits(), stored.to_bits(), "{param}: the reopened text keeps {stored}");
    }
}
