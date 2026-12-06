//! The module's sections (Grains, Play, Mix · Output): each knob reads its parameter at the
//! README's size with its sub-label, Mono Grains, Latch and Freeze flip their parameters, Seed is on
//! only while held, the toggles' lines say what each does, Density carries its zone marks and its
//! stream, and the Play header has its hint.

use super::sections::{FREEZE_LINE, HINT, LATCH_LINE, ZONES};
use super::test_rig::{T, info, mid};
use crate::widgets::knob::Size;

/// (parameter, label, size, has a sub-label) of every knob in the three sections.
const KNOBS: [(&str, &str, Size, bool); 14] = [
    ("time", "Time", Size::M, true),
    ("size", "Size", Size::M, true),
    ("shape", "Shape", Size::M, true),
    ("pitch", "Pitch", Size::M, true),
    ("time_random", "Random", Size::S, true),
    ("size_random", "Random", Size::S, true),
    ("shape_random", "Random", Size::S, true),
    ("pitch_random", "Random", Size::S, true),
    ("density", "Density", Size::M, true),
    ("velocity", "Velocity", Size::M, true),
    ("bend_range", "Bend", Size::M, false),
    ("dry_wet", "Dry/Wet", Size::M, true),
    ("reverb", "Reverb", Size::M, false),
    ("level", "Level", Size::M, false),
];

#[test]
fn each_section_knob_reads_its_parameter_with_its_sub_label() {
    let (mut t, tr) = T::open();
    let values = [40.0, 85.0, 60.0, 0.0, 30.0, 0.0, -40.0, 10.0, 20.0, 70.0, 7.0, 85.0, 55.0, -9.0];
    for ((id, ..), v) in KNOBS.iter().zip(values) {
        t.set(tr, id, v);
    }
    let p = t.panel(tr);
    for ((id, label, size, sub), v) in KNOBS.iter().zip(values) {
        let k = p.base.knob(id).unwrap_or_else(|| panic!("a knob for {id}"));
        assert_eq!(k.label, *label, "{id}");
        assert_eq!(k.knob.size, *size, "{id}");
        assert_eq!(t.row(tr, id).value, info().param(id).unwrap().format(v), "{id}: the row prints the value");
        assert_eq!(!k.sub.is_empty(), *sub, "{id}: {:?}", k.sub);
    }
    let sub = |id: &str| p.base.knob(id).unwrap().sub.clone();
    // The mockup's state 1 values, through the synth's rules.
    assert_eq!(sub("time"), "wave 7.0");
    assert_eq!(sub("size"), "949 ms");
    assert_eq!(sub("shape"), "rise 26%");
    assert_eq!(sub("pitch"), "C2 = 130.8 Hz");
    assert_eq!(sub("time_random"), "spread");
    assert_eq!(sub("size_random"), "off");
    assert_eq!(sub("shape_random"), "jumps");
    assert_eq!(sub("pitch_random"), "spread ±2.4 st");
    assert_eq!(sub("density"), "regular · 14.2/s");
    assert_eq!(sub("velocity"), "sets level");
    assert_eq!(sub("dry_wet"), "osc ↔ grains");
    // Each Random sits under its knob; Pitch is bipolar.
    for (a, b) in [("time", "time_random"), ("size", "size_random"), ("shape", "shape_random"), ("pitch", "pitch_random")] {
        let (k, r) = (p.base.knob(a).unwrap().knob.dial, p.base.knob(b).unwrap().knob.dial);
        assert!(((k[0] + k[2]) / 2.0 - (r[0] + r[2]) / 2.0).abs() < 0.01 && r[1] > k[3], "{b} under {a}");
    }
    // Pitch is bipolar: at 0 st its arc is empty at 12 o'clock.
    let pitch = p.base.knob("pitch").unwrap().knob.arc_deg;
    assert!(pitch[0].abs() < 0.01 && pitch[1].abs() < 0.01, "{pitch:?}");
    let names: Vec<&str> = p.base.panels.iter().map(|x| x.0.as_str()).filter(|n| ["grains", "play", "mix"].contains(n)).collect();
    assert_eq!(names, ["grains", "play", "mix"]);
}

#[test]
fn mono_grains_latch_and_freeze_flip_their_parameters() {
    let (mut t, tr) = T::open();
    for (param, text) in [("mono_grains", "MONO GRAINS"), ("seed_latch", "LATCH"), ("freeze", "FREEZE")] {
        let tg = t.panel(tr).base.toggles.iter().find(|x| x.param == param).unwrap_or_else(|| panic!("{param}")).toggle.clone();
        assert_eq!(tg.text, text);
        assert!(!tg.on, "{param} off by default");
        let before = t.undo_len();
        t.click(mid(tg.rect), 1);
        assert_eq!(t.param(tr, param), 1.0, "{param}");
        assert_eq!(t.undo_len(), before + 1);
        assert!(t.panel(tr).base.toggles.iter().find(|x| x.param == param).unwrap().toggle.on);
        t.click(mid(tg.rect), 1);
        assert_eq!(t.param(tr, param), 0.0, "{param} back off");
    }
    // Mono Grains sits in the Grains header, right-aligned.
    let p = t.panel(tr);
    let mono = p.base.toggles.iter().find(|x| x.param == "mono_grains").unwrap().toggle.rect;
    let grains = p.base.panels.iter().find(|x| x.0 == "grains").unwrap().1;
    assert!((mono[2] - (grains[2] - crate::tokens::layout::PANEL_PADDING[1])).abs() < 0.6 && mono[1] < grains[1] + 30.0, "{mono:?}");
}

#[test]
fn seed_is_on_only_while_held() {
    let (mut t, tr) = T::open();
    let (r, lit) = t.panel(tr).sections.seed.expect("the Seed toggle");
    assert!(!lit);
    let at = egui::pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
    let press = |pressed: bool| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    t.frame_with(vec![egui::Event::PointerMoved(at)]);
    t.frame_with(vec![press(true)]);
    t.frames(3);
    assert_eq!(t.param(tr, "seed"), 1.0, "on while held");
    assert!(t.panel(tr).sections.seed.unwrap().1, "lit while held");
    // Moving off it with the button down keeps it held.
    let away = egui::pos2(at.x - 300.0, at.y);
    t.frame_with(vec![egui::Event::PointerMoved(away)]);
    t.frames(2);
    assert_eq!(t.param(tr, "seed"), 1.0, "still held off the button");
    t.frame_with(vec![egui::Event::PointerButton { pos: away, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
    t.frames(3);
    assert_eq!(t.param(tr, "seed"), 0.0, "released: off");
    assert!(!t.panel(tr).sections.seed.unwrap().1);
    // A Seed set elsewhere (automation, MIDI) shows lit and is not written back by the panel.
    t.set(tr, "seed", 1.0);
    t.frames(3);
    assert_eq!(t.param(tr, "seed"), 1.0);
    assert!(t.panel(tr).sections.seed.unwrap().1);
    let toggle = t.panel(tr).base.toggles.iter().find(|x| x.param == "seed").unwrap().toggle.clone();
    assert_eq!(toggle.text, "SEED");
}

#[test]
fn the_toggles_lines_say_what_each_does() {
    let (mut t, tr) = T::open();
    let line = |t: &T, owner: &str| t.panel(tr).base.captions.iter().find(|c| c.owner == owner).unwrap_or_else(|| panic!("{owner}")).text.clone();
    assert_eq!(line(&t, "seed"), "held: grains flow");
    assert_eq!(line(&t, "seed_latch"), LATCH_LINE);
    assert_eq!(line(&t, "freeze"), FREEZE_LINE);
    t.set(tr, "density", 50.0);
    assert_eq!(line(&t, "seed"), "press: one grain");
    t.set(tr, "seed_latch", 1.0);
    assert_eq!(line(&t, "seed"), "no effect with Latch on");
    // Each line sits to the right of its toggle, centered on it.
    let p = t.panel(tr);
    for owner in ["seed", "seed_latch", "freeze"] {
        let c = p.base.captions.iter().find(|c| c.owner == owner).unwrap();
        let tg = p.base.toggles.iter().find(|x| x.param == owner).unwrap().toggle.rect;
        assert!(c.rect[0] > tg[2], "{owner} right of its toggle");
        assert!(((c.rect[1] + c.rect[3]) / 2.0 - (tg[1] + tg[3]) / 2.0).abs() < 1.0, "{owner} centered on it");
    }
}

#[test]
fn density_carries_its_zone_marks_its_stream_and_the_play_hint() {
    let (mut t, tr) = T::open();
    let p = t.panel(tr);
    let zones = p.sections.zones.clone();
    assert_eq!(zones.len(), 2);
    let dial = p.base.knob("density").unwrap().knob.dial;
    let c = egui::pos2((dial[0] + dial[2]) / 2.0, (dial[1] + dial[3]) / 2.0);
    let scale = (dial[2] - dial[0]) / crate::tokens::knob::BOX;
    for (z, at) in zones.iter().zip(ZONES) {
        let deg = crate::widgets::knob::angle(at);
        let a = (deg - 90.0).to_radians();
        let want = |r: f32| (c.x + a.cos() * r * scale, c.y + a.sin() * r * scale);
        let (from, to) = (want(crate::tokens::knob::ZONE_MARK_FROM), want(crate::tokens::knob::ZONE_MARK_TO));
        assert!((z[0] - from.0).abs() < 0.01 && (z[1] - from.1).abs() < 0.01 && (z[2] - to.0).abs() < 0.01 && (z[3] - to.1).abs() < 0.01, "{z:?}");
    }
    // Either side of 12 o'clock, close to it.
    assert!(zones[0][2] < c.x && zones[1][2] > c.x);
    assert_eq!(p.base.hints.iter().find(|h| h.owner == "play").map(|h| h.text.as_str()), Some(HINT));
    // The sub-label follows Density and Latch.
    for (d, latched, want) in
        [(20.0, 0.0, "regular · 14.2/s"), (50.0, 0.0, "one per note"), (80.0, 0.0, "random · ≈8.1/s"), (28.0, 1.0, "every 6th note")]
    {
        t.set(tr, "density", d);
        t.set(tr, "seed_latch", latched);
        assert_eq!(t.panel(tr).base.knob("density").unwrap().sub, want, "{d} {latched}");
    }
}

#[test]
fn a_routed_knob_rings_and_a_drag_is_one_undo_step() {
    let (mut t, tr) = T::open();
    t.set(tr, "mod1_source", 1.0);
    t.set(tr, "mod1_dest", 16.0);
    t.set(tr, "mod1_amount", 40.0);
    let p = t.panel(tr);
    assert!(p.base.knob("dry_wet").unwrap().knob.mod_deg.is_some(), "a route to Dry/Wet rings its knob");
    assert!(p.base.knob("velocity").unwrap().knob.mod_deg.is_none(), "Velocity takes no route");
    let k = t.knob(tr, "reverb");
    let before = t.undo_len();
    t.drag(mid(k), (mid(k).0, mid(k).1 - 40.0), false);
    assert!(t.param(tr, "reverb") > 30.0);
    assert_eq!(t.undo_len(), before + 1);
}
