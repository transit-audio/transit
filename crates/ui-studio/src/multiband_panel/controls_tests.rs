//! The panel's controls write the right parameters (ADR 0053 slice 3a: "controls write the right
//! parameters"): each knob, solo and power button to its parameter and back (a stored value moves
//! the control), a drag or a toggle as one undo step, an automation lane moving the control (ADR
//! 0053 D7: nothing else is drawn), typed values on every knob (the Value entry rule), the factory
//! preset equal to the defaults and recalled whole, and a help entry on every control drawn.

use super::test_rig::{SLOT, T, info, mid};
use serde_json::json;
use transit_model::{AutomationMode, TrackId};

/// Every knob the panel draws, its parameter and label.
const KNOBS: [(&str, &str); 9] = [
    ("depth", "Depth"),
    ("time", "Time"),
    ("downward", "Downward"),
    ("upward", "Upward"),
    ("input", "Input"),
    ("low_gain", "Gain"),
    ("mid_gain", "Gain"),
    ("high_gain", "Gain"),
    ("output", "Output"),
];

#[test]
fn every_control_the_panel_draws_reads_its_parameter_and_nothing_else_is_drawn() {
    let (t, tr) = T::open();
    let p = t.panel(tr);
    let knobs: Vec<(&str, &str)> = p.knobs.iter().map(|k| (k.param.as_str(), k.label.as_str())).collect();
    let mut want = KNOBS.to_vec();
    let mut got = knobs.clone();
    want.sort_unstable();
    got.sort_unstable();
    assert_eq!(got, want);
    let mut buttons: Vec<&str> = p.buttons.iter().map(|b| b.param.as_str()).collect();
    buttons.sort_unstable();
    assert_eq!(buttons, ["high_on", "high_solo", "low_on", "low_solo", "mid_on", "mid_solo"]);
    // The rows are exactly these: the crossovers, thresholds, ratios and times wait for their
    // installments and are not exposed early.
    let mut rows: Vec<String> = t.window(tr).rows.iter().map(|r| r.param.clone()).collect();
    rows.sort();
    let mut all: Vec<String> = KNOBS.iter().map(|(k, _)| k.to_string()).chain(buttons.iter().map(|b| b.to_string())).collect();
    all.sort();
    assert_eq!(rows, all);
    for id in ["xover_low", "xover_high", "low_thr_down", "low_thr_up", "low_ratio_down", "low_attack"] {
        assert!(!rows.contains(&id.to_string()), "{id} is not on the panel yet");
    }
}

#[test]
fn a_stored_value_moves_its_control_and_the_control_writes_its_parameter() {
    let (mut t, tr) = T::open();
    // Parameter to control: every knob shows a stored value.
    for (id, _) in KNOBS {
        let p = info().param(id).unwrap();
        let v = p.from_normalized(0.25);
        t.set(tr, id, v);
        let k = t.panel(tr).knob(id).unwrap().clone();
        assert!((k.knob.pointer_deg - crate::widgets::knob::angle(0.25)).abs() < 0.5, "{id}: the pointer at a quarter: {}", k.knob.pointer_deg);
        assert_eq!(t.row(tr, id).value, super::value_text(&t.app, p, p.clamp(v)), "{id}");
    }
    // Control to parameter: a drag up raises the value it reads, in one undo step.
    for (id, _) in KNOBS {
        let before = t.param(tr, id);
        let undo = t.undo_len();
        let dial = t.panel(tr).knob(id).unwrap().knob.dial;
        let c = mid(dial);
        t.drag(c, (c.0, c.1 - 40.0), false);
        assert!(t.param(tr, id) > before, "{id}: {} after {before}", t.param(tr, id));
        assert_eq!(t.undo_len(), undo + 1, "{id}: one undo step");
    }
}

#[test]
fn solo_and_power_toggle_their_band_in_one_undo_step() {
    let (mut t, tr) = T::open();
    for (band, _) in super::BANDS {
        let (solo, on) = (format!("{band}_solo"), format!("{band}_on"));
        let undo = t.undo_len();
        let r = t.panel(tr).button(&solo).unwrap().rect;
        t.click(mid(r), 1);
        assert_eq!(t.param(tr, &solo), 1.0, "{solo}");
        assert!(t.panel(tr).button(&solo).unwrap().on);
        assert_eq!(t.undo_len(), undo + 1);
        t.click(mid(r), 1);
        assert_eq!(t.param(tr, &solo), 0.0);
        let r = t.panel(tr).button(&on).unwrap().rect;
        t.click(mid(r), 1);
        assert_eq!(t.param(tr, &on), 0.0, "{on}: the band switched off");
        assert_eq!(t.panel(tr).button(&on).unwrap().ink, crate::theme::TOKENS.text_faint, "the glyph in text.faint while off");
        t.click(mid(r), 1);
        assert_eq!(t.param(tr, &on), 1.0);
        assert_eq!(t.panel(tr).button(&on).unwrap().ink, crate::theme::TOKENS.signal);
    }
    // More than one band can be soloed (ADR 0053 settled point 6).
    for band in ["low", "high"] {
        let r = t.panel(tr).button(&format!("{band}_solo")).unwrap().rect;
        t.click(mid(r), 1);
    }
    assert_eq!((t.param(tr, "low_solo"), t.param(tr, "mid_solo"), t.param(tr, "high_solo")), (1.0, 0.0, 1.0));
}

#[test]
fn an_automation_lane_moves_the_control_and_draws_nothing_else() {
    let (mut t, tr) = T::open();
    t.app.set_automation_mode(tr, AutomationMode::Read).unwrap();
    for at in [0, 200_000] {
        t.run("automation.set_point", json!({"track": tr.0, "param": "plugin:a:depth", "at": at, "value": 25.0}));
    }
    t.app.set_cursor(50_000, Some(tr));
    t.frames(3);
    // The stored value is a fresh insert's Depth, 0 % since #816 (the maintainer, 2026-12-13: "A freshly
    // inserted instance should produce no audible change until the musician adjusts a control or
    // deliberately selects a preset."); it was 100 %.
    assert_eq!(t.param(tr, "depth"), 0.0, "the stored value is unchanged");
    assert_eq!(t.row(tr, "depth").value, "25%", "the control shows the lane's value");
    let k = t.panel(tr).knob("depth").unwrap().clone();
    assert!((k.knob.pointer_deg - crate::widgets::knob::angle(0.25)).abs() < 0.5, "the pointer follows the lane");
    assert!(k.knob.mod_deg.is_none() && k.knob.marker.is_none(), "no extra look for an automated control");
    // Negative control: the same knob without a lane in Read shows the stored value.
    t.app.set_automation_mode(tr, AutomationMode::Off).unwrap();
    t.frames(3);
    assert_eq!(t.row(tr, "depth").value, "0%");
}

/// Clicks `id`'s value so its field opens, replaces the text with `text` and presses Enter.
fn type_into(t: &mut T, tr: TrackId, id: &str, text: &str) {
    let v = t.panel(tr).knob(id).unwrap().knob.value;
    t.click(mid(v), 1);
    assert!(t.panel(tr).knob(id).unwrap().knob.editing, "{id}: a click on the value opens its field");
    t.retype(text);
    t.key("Enter");
}

#[test]
fn every_knob_takes_a_typed_value_and_the_field_opens_on_the_stored_value() {
    let (mut t, tr) = T::open();
    // The field opens on the stored value in the base unit (the Value entry rule).
    let v = t.panel(tr).knob("input").unwrap().knob.value;
    t.set(tr, "input", 1.25);
    t.click(mid(v), 1);
    let edit_id = super::knob_id(t.window(tr).uid, "input").with("editing");
    assert_eq!(t.ctx.data(|d| d.get_temp::<String>(edit_id)).as_deref(), Some("1.25 dB"));
    t.key("Escape");
    assert_eq!(t.param(tr, "input"), 1.25, "Escape keeps the value");
    let cases: [(&str, &str, f32); 9] = [
        ("depth", "42", 42.0),
        ("time", "x2.5", 2.5),
        ("downward", "10%", 10.0),
        ("upward", "75", 75.0),
        ("input", "-6 dB", -6.0),
        ("output", "3.5", 3.5),
        ("low_gain", "+4", 4.0),
        ("mid_gain", "-12", -12.0),
        ("high_gain", "99", 24.0),
    ];
    for (id, text, want) in cases {
        let undo = t.undo_len();
        type_into(&mut t, tr, id, text);
        assert_eq!(t.param(tr, id), want, "{id} typed {text:?}");
        assert_eq!(t.undo_len(), undo + 1, "{id}: one undo step");
    }
    // Time also reads a plain factor; text that does not read changes nothing.
    type_into(&mut t, tr, "time", "0.5");
    assert_eq!(t.param(tr, "time"), 0.5);
    let undo = t.undo_len();
    type_into(&mut t, tr, "depth", "loud");
    assert_eq!((t.param(tr, "depth"), t.undo_len()), (42.0, undo), "an unreadable entry writes nothing");
}

/// Two factory presets since #816 (the maintainer, 2026-12-13: "Approve neutral defaults for
/// Multiband Dynamics. A freshly inserted instance should produce no audible change until the
/// musician adjusts a control or deliberately selects a preset. Keep Over the top as a named preset,
/// but tune and qualify it before release."): Neutral, which is the defaults and the name a fresh
/// insert carries, and Over the top, apart from the defaults (until #816 it was them). Recalling
/// either from the title bar's list restores every parameter to its values in one step.
#[test]
fn neutral_is_the_defaults_over_the_top_is_apart_and_each_recall_restores_every_parameter() {
    let factory = crate::presets::factory_for(super::MULTIBAND);
    let names: Vec<&str> = factory.iter().map(|(n, _)| *n).collect();
    assert_eq!(names, [crate::tokens::multiband::DEFAULT_PRESET, crate::tokens::multiband::FACTORY_PRESET]);
    let (neutral, over) = (&factory[0].1, &factory[1].1);
    for p in info().params {
        assert_eq!(neutral.params.get(p.id), Some(&p.default), "{}: Neutral lists every value at its default", p.id);
        assert!(over.params.contains_key(p.id), "{}: Over the top lists every value", p.id);
    }
    assert_eq!((neutral.params.len(), over.params.len()), (info().params.len(), info().params.len()));
    assert_eq!(transit_dsp::builtin_default_preset(super::MULTIBAND), Some(factory[0].0), "the name a fresh insert carries");
    let apart: Vec<&str> = info().params.iter().filter(|p| over.params[p.id] != p.default).map(|p| p.id).collect();
    assert_eq!(
        apart,
        ["depth", "low_ratio_down", "low_ratio_up", "mid_ratio_down", "mid_ratio_up", "high_ratio_down", "high_ratio_up"],
        "Over the top differs from the defaults in Depth and the ratios"
    );
    // After edits, stepping through the title bar's list recalls each preset whole, one undo step each.
    let (mut t, tr) = T::open();
    t.app.services.config_dir = None;
    for (id, v) in [("depth", 10.0), ("low_gain", 5.0), ("xover_low", 120.0), ("mid_solo", 1.0), ("high_on", 0.0)] {
        t.set(tr, id, v);
    }
    let mut seen = Vec::new();
    for _ in 0..2 {
        let undo = t.undo_len();
        let next = t.panel(tr).title.next;
        t.click(mid(next), 1);
        let name = t.app.builtin_at((tr, SLOT)).unwrap().preset.clone();
        let preset = &factory.iter().find(|(n, _)| *n == name).unwrap_or_else(|| panic!("{name} is not a factory preset")).1;
        assert_eq!(t.undo_len(), undo + 1, "{name}: one undo step");
        for p in info().params {
            assert_eq!(t.param(tr, p.id), preset.params[p.id], "{name}: {} restored", p.id);
        }
        seen.push(name);
    }
    seen.sort();
    assert_eq!(seen, ["Neutral", "Over the top"], "both recalled");
}

#[test]
fn every_control_the_panel_draws_has_a_help_entry() {
    let (t, tr) = T::open();
    for r in t.window(tr).rows {
        assert!(super::help(&r.param).is_some(), "{} has no help entry", r.param);
    }
    // Every entry the panel names is in the catalog.
    for id in ["depth", "time", "downward", "upward", "input", "output", "low_gain", "mid_solo", "high_on"] {
        let h = super::help(id).unwrap();
        assert!(crate::help::entry(h).is_some(), "{id}: {} not in the catalog", h.key());
    }
    // Negative control: a parameter the panel does not draw has none yet.
    assert!(super::help("low_thr_down").is_none() && super::help("xover_low").is_none());
}
