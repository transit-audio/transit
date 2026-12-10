//! The module's sections (Resonator, Strike, Pitch, Output): each knob reads its parameter and
//! prints its unit at the README's size, Tonic sits in the Resonator header, the Strike header has
//! its hint, Voices is a segmented control with its derived caption, and routes draw rings.

use super::test_rig::{T, info, mid};
use crate::widgets::knob::Size;

/// (parameter, label, size) of every knob in the four sections.
const KNOBS: [(&str, &str, Size); 9] = [
    ("structure", "Structure", Size::L),
    ("brightness", "Brightness", Size::L),
    ("damping", "Damping", Size::L),
    ("position", "Position", Size::L),
    ("accent", "Accent", Size::M),
    ("tune", "Tune", Size::M),
    ("bend_range", "Bend", Size::M),
    ("spread", "Spread", Size::M),
    ("level", "Level", Size::M),
];

#[test]
fn each_section_knob_reads_its_parameter_and_prints_its_unit() {
    let (mut t, tr) = T::open();
    let values = [30.0, 40.0, 60.0, 20.0, 70.0, -5.0, 7.0, 25.0, -9.0];
    for ((id, ..), v) in KNOBS.iter().zip(values) {
        t.set(tr, id, v);
    }
    let p = t.panel(tr);
    for ((id, label, size), v) in KNOBS.iter().zip(values) {
        let k = p.knob(id).unwrap_or_else(|| panic!("a knob for {id}"));
        assert_eq!(k.label, *label, "{id}");
        assert_eq!(k.knob.size, *size, "{id}");
        let want = info().param(id).unwrap().format(v);
        assert_eq!(t.row(tr, id).value, want, "{id}: the row prints the value");
        let unit = match *id {
            "tune" | "bend_range" => " st",
            "level" => " dB",
            _ => "%",
        };
        assert!(want.ends_with(unit), "{id}: {want}");
        // The four macros carry their sub-labels; the others have none.
        assert_eq!(k.knob.sub.is_some(), *size == Size::L, "{id}");
    }
    // The macros are the hero knobs (L) above Strike and Pitch (M).
    let (s, a) = (p.knob("structure").unwrap().knob.dial, p.knob("accent").unwrap().knob.dial);
    assert!((s[2] - s[0] - crate::tokens::knob::L).abs() < 0.02, "{s:?}");
    assert!((a[2] - a[0] - crate::tokens::knob::M).abs() < 0.02, "{a:?}");
    assert!(s[3] < a[1], "Resonator above Strike");
    let tune = p.knob("tune").unwrap().knob.arc_deg;
    assert!(tune[0] < 0.0 && tune[1] <= 0.5, "Tune is bipolar: {tune:?}");
}

#[test]
fn turning_a_macro_writes_its_parameter_in_one_undo_step() {
    let (mut t, tr) = T::open();
    let dial = t.knob(tr, "position");
    let before = t.undo_len();
    let start = t.param(tr, "position");
    t.drag(mid(dial), (mid(dial).0, mid(dial).1 - 40.0), false);
    assert!(t.param(tr, "position") > start, "turned up");
    assert_eq!(t.undo_len(), before + 1);
}

#[test]
fn tonic_sits_in_the_resonator_header_and_lists_the_notes() {
    let (mut t, tr) = T::open();
    // A screen tall enough for the 61 notes' list to show whole.
    t.screen = egui::vec2(1400.0, 2400.0);
    t.frames(2);
    let p = t.panel(tr);
    let (_, d, text) = p.dropdowns.iter().find(|d| d.0 == "tonic").cloned().expect("the Tonic dropdown");
    assert_eq!(text, "C1");
    let res = p.panels.iter().find(|x| x.0 == "resonator").unwrap().1;
    let structure = p.knob("structure").unwrap().knob.dial;
    assert!(d[2] <= res[2] && d[1] >= res[1] && d[3] < structure[1], "in the header, above the knobs: {d:?}");
    let label = t.painted("Tonic").1.expect("Tonic's label");
    assert!(label.0 < d[0] && label.1 > d[1] && label.1 < d[3], "the label left of its dropdown");
    // A pick writes the parameter (the list is the notes in the Middle C setting).
    t.click(mid(d), 1);
    let at = t.listed(d, "C2").expect("C2 in the list");
    t.click(at, 1);
    assert_eq!(t.param(tr, "tonic"), 36.0, "C2 is MIDI 48, entry 36");
    assert_eq!(t.row(tr, "tonic").value, "C2");
}

#[test]
fn the_strike_header_carries_its_hint() {
    let (t, tr) = T::open();
    let p = t.panel(tr);
    let hint = p.hints.iter().find(|h| h.owner == "strike").expect("the Strike hint");
    assert_eq!(hint.text, "Soft notes darker");
    let strike = p.panels.iter().find(|x| x.0 == "strike").unwrap().1;
    assert!(hint.rect[0] >= strike[0] && hint.rect[2] <= strike[2] && hint.rect[3] < p.knob("accent").unwrap().knob.dial[1], "{:?}", hint.rect);
}

#[test]
fn voices_is_segmented_and_its_caption_follows_the_count() {
    let (mut t, tr) = T::open();
    let p = t.panel(tr);
    let seg = p.segments.iter().find(|s| s.param == "polyphony").expect("the Voices control");
    assert_eq!(seg.options, ["1", "2", "4"]);
    assert_eq!(seg.segmented.selected, 2, "4 voices by default");
    let caption = |t: &T| t.panel(tr).captions.iter().find(|c| c.owner == "polyphony").expect("the Voices caption").text.clone();
    assert_eq!(caption(&t), "Odd voices left, even voices right");
    let one = seg.segmented.segments[0];
    let before = t.undo_len();
    t.click(mid(one), 1);
    assert_eq!(t.param(tr, "polyphony"), 0.0);
    assert_eq!(t.undo_len(), before + 1);
    assert_eq!(caption(&t), "Left and right: the two sets of modes or pickups");
    let p = t.panel(tr);
    let out = p.panels.iter().find(|x| x.0 == "output").unwrap().1;
    let c = p.captions[0].rect;
    assert!(c[0] >= out[0] && c[2] <= out[2] && c[3] <= out[3], "the caption in the Output panel: {c:?} {out:?}");
}

#[test]
fn a_routed_macro_shows_its_ring_around_the_base_value() {
    let (mut t, tr) = T::open();
    t.set(tr, "mod1_source", 1.0);
    t.set(tr, "mod1_dest", 5.0);
    t.set(tr, "mod1_amount", 25.0);
    let k = t.panel(tr).knob("position").unwrap().knob.clone();
    let m = k.mod_deg.expect("Position draws a ring");
    // LFO 1 swings both ways (#653): a quarter of the travel below the value and above it.
    let want = [(k.pointer_deg - 67.5).max(-135.0), (k.pointer_deg + 67.5).min(135.0)];
    assert!((m[0] - want[0]).abs() < 0.01 && (m[1] - want[1]).abs() < 0.01, "both sides of the base value: {m:?}, want {want:?}");
    // Spread has no destination: no ring however many routes.
    assert!(t.panel(tr).knob("spread").unwrap().knob.mod_deg.is_none());
}
