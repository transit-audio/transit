//! The Modal Voice's sections (#778): every knob's parameter, label, size and sub-label in its panel;
//! the section titles and hints by model; the region sub-labels following their knobs; Space's
//! freeze mark; the Mallet's range map; the gate line; the FM Pair's ratio knobs printing the ratio.

use super::models::{self, FM_PAIR};
use super::test_rig::{T, mid};
use crate::widgets::knob::Size;

fn contains(outer: [f32; 4], inner: [f32; 4]) -> bool {
    inner[0] >= outer[0] - 0.01 && inner[2] <= outer[2] + 0.01 && inner[1] >= outer[1] - 0.01 && inner[3] <= outer[3] + 0.01
}

#[test]
fn every_knob_sits_in_its_panel_at_its_size() {
    let (t, tr) = T::open();
    let p = t.panel(tr).ins;
    let card = |name: &str| p.panels.iter().find(|x| x.0 == name).unwrap_or_else(|| panic!("panel {name}")).1;
    let want: [(&str, &str, &str, Size); 19] = [
        ("geometry", "Geometry", "resonator", Size::L),
        ("brightness", "Brightness", "resonator", Size::L),
        ("damping", "Damping", "resonator", Size::L),
        ("position", "Position", "resonator", Size::L),
        ("velocity", "Velocity", "play", Size::M),
        ("tune", "Tune", "play", Size::M),
        ("bend_range", "Bend", "play", Size::M),
        ("space", "Space", "output", Size::M),
        ("level", "Level", "output", Size::M),
        ("contour", "Contour", "contour", Size::M),
        ("bow_level", "Level", "bow", Size::M),
        ("bow_timbre", "Timbre", "bow", Size::M),
        ("blow_level", "Level", "blow", Size::M),
        ("flow", "Flow", "blow", Size::M),
        ("blow_timbre", "Timbre", "blow", Size::M),
        ("strike_level", "Level", "strike", Size::M),
        ("mallet", "Mallet", "strike", Size::M),
        ("strike_timbre", "Timbre", "strike", Size::M),
        ("level", "Level", "output", Size::M),
    ];
    for (param, label, panel, size) in want {
        let k = p.knob(param).unwrap_or_else(|| panic!("a knob for {param}"));
        assert_eq!((k.label.as_str(), k.knob.size), (label, size), "{param}");
        assert!(contains(card(panel), k.knob.rect), "{param} in {panel}");
    }
    // The exciter row lines its values up: every knob there has a sub-label line.
    for param in ["contour", "bow_level", "bow_timbre", "blow_level", "flow", "blow_timbre", "strike_level", "mallet", "strike_timbre"] {
        assert!(p.knob(param).unwrap().knob.sub.is_some(), "{param}: a sub-label line");
    }
    let values: Vec<f32> = ["bow_level", "flow", "mallet"].iter().map(|id| p.knob(id).unwrap().knob.value[1]).collect();
    assert!(values.windows(2).all(|w| (w[0] - w[1]).abs() < 0.01), "the values on one line: {values:?}");
    // The exciter row is under the hero row, its four panels side by side.
    let hero = card("voice");
    for name in ["contour", "bow", "blow", "strike"] {
        assert!(card(name)[1] > hero[3], "{name} under the hero");
    }
}

#[test]
fn the_titles_and_hints_follow_the_model() {
    let (mut t, tr) = T::open();
    let titles = |t: &T| t.panel(tr).titles.iter().map(|x| (x.0.clone(), x.1.clone())).collect::<Vec<_>>();
    let hints = |t: &T| t.panel(tr).ins.hints.iter().map(|h| (h.owner.clone(), h.text.clone())).collect::<Vec<_>>();
    let want = |r: &str, b: &str, bl: &str, s: &str| {
        [("resonator", r), ("play", "Play"), ("output", "Output"), ("contour", "Contour"), ("bow", b), ("blow", bl), ("strike", s)]
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .to_vec()
    };
    assert_eq!(titles(&t), want("Resonator", "Bow", "Blow", "Strike"));
    assert_eq!(hints(&t), [("resonator".to_string(), "Labels follow the model".to_string()), ("blow".to_string(), "reed from 67%".to_string())]);
    assert!(t.painted("RESONATOR").0 >= 1, "the section label (the picker's group label reads the same)");
    t.set(tr, "model", FM_PAIR as f32);
    assert_eq!(titles(&t), want("Filter · Motion", "Pair", "Osc 1", "Osc 2"));
    let h: Vec<String> = hints(&t).into_iter().map(|h| h.1).collect();
    assert_eq!(h, ["Labels follow the model", "bow controls", "blow controls", "strike controls"]);
    assert_eq!(t.painted("FILTER · MOTION").0, 1, "the section label in its uppercase role");
    // The FM Pair's labels.
    let p = t.panel(tr).ins;
    let labels: Vec<&str> = ["bow_level", "bow_timbre", "blow_level", "flow", "blow_timbre", "strike_level", "mallet", "strike_timbre"]
        .iter()
        .map(|id| p.knob(id).unwrap().label.as_str())
        .collect();
    assert_eq!(labels, ["Detune", "Feedback", "Level", "Ratio", "FM amount", "Level", "Ratio", "FM amount"]);
    assert_eq!(p.knob("bow_level").unwrap().sub, "Osc 2");
}

#[test]
fn the_region_sub_labels_follow_their_knobs() {
    let (mut t, tr) = T::open();
    let sub = |t: &T, id: &str| t.panel(tr).ins.knob(id).unwrap().sub.clone();
    for (id, values) in [
        ("contour", vec![(30.0, "Percussive"), (50.0, "Partial sustain"), (72.0, "Sustained")]),
        ("blow_level", vec![(0.0, "Breath"), (80.0, "Breath + reed")]),
        ("strike_level", vec![(60.0, "Hit"), (90.0, "Hit + bleed")]),
        ("mallet", vec![(20.0, "Samples"), (52.0, "Mallet"), (70.0, "Plectrum"), (95.0, "Particles")]),
        ("space", vec![(5.0, "Dry"), (50.0, "Spread"), (85.0, "Reverb"), (190.0, "Freeze")]),
    ] {
        for (v, want) in values {
            t.set(tr, id, v);
            assert_eq!(sub(&t, id), want, "{id} at {v}");
        }
    }
    // On the FM Pair the exciters' regions go (its oscillators have no reed, bleed or strike models).
    t.set(tr, "model", FM_PAIR as f32);
    for id in ["blow_level", "strike_level", "mallet"] {
        assert_eq!(sub(&t, id), "", "{id} on the FM Pair");
    }
    assert_eq!(sub(&t, "contour"), "Sustained");
}

#[test]
fn space_carries_its_freeze_mark_and_the_mallet_its_range_map() {
    let (mut t, tr) = T::open();
    let p = t.panel(tr);
    let k = p.ins.knob("space").unwrap().knob.dial;
    let dial = egui::Rect::from_min_max(egui::pos2(k[0], k[1]), egui::pos2(k[2], k[3]));
    // At 175 of 200: 7/8 of the travel, outside the dial's arc.
    let at = crate::instrument_editor::marks::dial_point(dial, crate::tokens::knob::MARK_TO, 0.875);
    let m = p.space_mark;
    assert!((m[0] - at.x).abs() < 0.02 || (m[2] - at.x).abs() < 0.02, "{m:?} at {at:?}");
    let map = p.range_map.expect("the Mallet's range map");
    let zones: Vec<&str> = map.zones.iter().map(|z| z.0.as_str()).collect();
    assert_eq!(zones, ["SAMPLES", "MALLET", "PLECTRUM", "PARTICLES"]);
    let w = map.strip[2] - map.strip[0];
    let widths: Vec<f32> = map.zones.iter().map(|z| ((z.1[2] - z.1[0]) / w * 100.0).round()).collect();
    assert_eq!(widths, [40.0, 20.0, 20.0, 20.0]);
    // The marker follows the Mallet.
    t.set(tr, "mallet", 70.0);
    let map = t.panel(tr).range_map.unwrap();
    let x = (map.mark[0] + map.mark[2]) / 2.0;
    assert!((x - (map.strip[0] + 0.7 * w)).abs() < 0.01);
    assert!(map.mark[0] >= map.zones[2].1[0] && map.mark[2] <= map.zones[2].1[2], "in the plectrum's range");
    // The FM Pair has no strike models: no map.
    t.set(tr, "model", FM_PAIR as f32);
    assert!(t.panel(tr).range_map.is_none());
}

#[test]
fn the_fm_pairs_ratio_knobs_print_the_ratio() {
    let (mut t, tr) = T::open();
    t.set(tr, "model", FM_PAIR as f32);
    t.set(tr, "flow", 46.9);
    t.set(tr, "mallet", 75.0);
    assert_eq!(t.row(tr, "flow").value, "2.00:1");
    assert_eq!(t.row(tr, "mallet").value, "4.00:1");
    assert_eq!(t.painted("2.00:1").0, 1);
    assert_eq!(t.painted("4.00:1").0, 1);
    // The other models print the percent.
    t.set(tr, "model", 0.0);
    assert!(t.row(tr, "flow").value.ends_with('%'), "{}", t.row(tr, "flow").value);
    assert_eq!(t.painted("2.00:1").0, 0);
}

#[test]
fn the_gate_line_sits_beside_contour_and_says_what_the_gate_does() {
    let (mut t, tr) = T::open();
    let p = t.panel(tr);
    assert_eq!(p.gate.text, super::GATE);
    assert!(!p.gate.text.ends_with('·'), "the trailing separator is gone");
    let k = p.ins.knob("contour").unwrap().knob.rect;
    assert!(p.gate.rect[0] > k[2], "right of the knob");
    let card = p.ins.panels.iter().find(|x| x.0 == "contour").unwrap().1;
    assert!(contains(card, p.gate.rect), "in the Contour panel");
    assert_eq!(p.gate.lines.iter().map(|l| l.0.trim_end().to_string()).collect::<Vec<_>>().join(" "), super::GATE, "wrapped, whole");
    t.set(tr, "model", FM_PAIR as f32);
    assert_eq!(t.panel(tr).gate.text, super::GATE_FM);
}

#[test]
fn a_knob_drag_is_one_undo_step_and_writes_its_parameter() {
    let (mut t, tr) = T::open();
    let d = t.knob(tr, "geometry");
    let undo = t.undo_len();
    let c = mid(d);
    t.drag(c, (c.0, c.1 - 60.0), false);
    assert!(t.param(tr, "geometry") > 20.0, "{}", t.param(tr, "geometry"));
    assert_eq!(t.undo_len(), undo + 1);
    let _ = models::MODEL_TEXT;
}

/// The Mallet's range map as painted: each range name's glyphs (clipped as painted) and the
/// `signal` rectangles of the marker inside the marker's extent.
fn painted_map(t: &T, map: &crate::instrument_editor::marks::RangeMapRecord) -> (Vec<(String, egui::Rect)>, Vec<egui::Rect>) {
    let strip = egui::Rect::from_min_max(egui::pos2(map.strip[0], map.strip[1]), egui::pos2(map.strip[2], map.strip[3]));
    let extent = egui::Rect::from_min_max(egui::pos2(map.mark[0], map.mark[1]), egui::pos2(map.mark[2], map.mark[3]));
    let names: Vec<&str> = map.zones.iter().map(|z| z.0.as_str()).collect();
    let (mut texts, mut marks) = (Vec::new(), Vec::new());
    fn walk(s: &egui::Shape, clip: egui::Rect, f: &mut dyn FnMut(&egui::Shape, egui::Rect)) {
        match s {
            egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, clip, f)),
            s => f(s, clip),
        }
    }
    for c in &t.shapes {
        walk(&c.shape, c.clip_rect, &mut |s, clip| match s {
            egui::Shape::Text(x) if names.contains(&x.galley.text()) => {
                let r = x.galley.mesh_bounds.translate(x.pos.to_vec2()).intersect(clip);
                if strip.contains(r.center()) && r.is_positive() {
                    texts.push((x.galley.text().to_string(), r));
                }
            }
            egui::Shape::Rect(r) if r.fill == crate::theme::TOKENS.signal && extent.expand(0.01).contains_rect(r.rect) => marks.push(r.rect),
            _ => {}
        });
    }
    (texts, marks)
}

/// #778: the Mallet's marker never crosses a range's name (at 50%, the default, it sat on `MALLET`).
/// Painted shapes at the design width and the minimum, at 1 and 1.5 pixels per point, over the
/// Mallet's travel: no marker rectangle meets a name's glyphs, the marker still reaches above and
/// below the strip, and it is whole away from the names.
#[test]
fn the_mallet_marker_breaks_around_the_range_names() {
    for ppp in [1.0, 1.5] {
        for width in [super::DESIGN_WIDTH, super::MIN_WIDTH] {
            let (mut t, tr) = super::width_tests::open_at(width, ppp, None);
            t.set(tr, "model", 0.0);
            let mut broken = 0;
            for i in 0..=40 {
                let mallet = i as f32 * 2.5;
                t.set(tr, "mallet", mallet);
                let map = t.panel(tr).range_map.expect("the range map");
                let (texts, marks) = painted_map(&t, &map);
                let at = format!("Mallet {mallet} at {width} @{ppp}");
                assert_eq!(texts.len(), 4, "{at}: the four names painted");
                assert!(!marks.is_empty() && marks.len() <= 2, "{at}: {marks:?}");
                for m in &marks {
                    for (name, r) in &texts {
                        assert!(!m.shrink(0.01).intersects(*r), "{at}: the marker {m:?} crosses {name} {r:?}");
                    }
                }
                let top = marks.iter().map(|m| m.min.y).fold(f32::MAX, f32::min);
                let bottom = marks.iter().map(|m| m.max.y).fold(f32::MIN, f32::max);
                assert!((top - map.mark[1]).abs() < 0.01 && (bottom - map.mark[3]).abs() < 0.01, "{at}: the marker's reach");
                assert!(top < map.strip[1] && bottom > map.strip[3], "{at}: above and below the strip");
                if marks.len() == 2 {
                    broken += 1;
                }
                let painted: Vec<[f32; 4]> = marks.iter().map(|m| [m.min.x, m.min.y, m.max.x, m.max.y]).collect();
                assert_eq!(painted, map.mark_pieces, "{at}: the record is what was painted");
            }
            // At the default it sits on MALLET, so it breaks there; elsewhere it is whole.
            assert!(broken > 0 && broken < 41, "{width} @{ppp}: broken {broken} times");
            t.set(tr, "mallet", 50.0);
            assert_eq!(t.panel(tr).range_map.unwrap().mark_pieces.len(), 2, "{width} @{ppp}: broken at the default");
            t.set(tr, "mallet", 0.0);
            assert_eq!(t.panel(tr).range_map.unwrap().mark_pieces.len(), 1, "{width} @{ppp}: whole at the left end");
        }
    }
}
