//! The live modulation marker (#653; README, Knob: Live modulation marker): where it is painted at
//! the ends and the middle of the travel at 1.0 and 1.5 pixels per point, in both themes; the swept
//! span; the clipped rest at a stop; no marker without a ring, with a depth of 0, on a disabled
//! knob or without a reading; and a repaint only while the reading changes.

use super::knob::{self, Knob, Live, Size};
use super::test_support::Rig;
use crate::theme::{DARK, LIGHT, Tokens};
use crate::tokens::{alpha, knob as geo};
use egui::epaint::{CircleShape, ClippedShape};
use egui::{Color32, Pos2, Shape, pos2};

fn id() -> egui::Id {
    egui::Id::new("k")
}

/// A knob at `value` with a ring of `depth` and the marker at `now` (no sweep).
fn knob(size: Size, value: f32, depth: Option<f32>, live: Option<Live>) -> Knob<'static> {
    Knob { size, modulation: depth.map(knob::one_sided), live, ..Knob::new("Cutoff", "1.20 kHz", value) }
}

fn still(now: f32) -> Option<Live> {
    Some(Live { now, lo: now, hi: now })
}

fn circles(shapes: &[ClippedShape]) -> Vec<CircleShape> {
    fn walk(s: &Shape, out: &mut Vec<CircleShape>) {
        match s {
            Shape::Circle(c) => out.push(*c),
            Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    shapes.iter().for_each(|s| walk(&s.shape, &mut out));
    out
}

// The pointer lies inside the cap, so a dot outside the cap is never on it.
const _: () = assert!(geo::POINTER_TO < geo::CAP_RADIUS);

/// The point at `deg` (clockwise from 12) and `r` from `c`.
fn polar(c: Pos2, r: f32, deg: f32) -> Pos2 {
    let a = (deg - 90.0).to_radians();
    c + egui::vec2(a.cos(), a.sin()) * r
}

#[test]
fn the_marker_sits_on_the_ring_at_the_ends_and_the_middle_at_both_scales_and_in_both_themes() {
    for (theme, t) in [(egui::Theme::Dark, &DARK), (egui::Theme::Light, &LIGHT)] {
        for ppp in [1.0f32, 1.5] {
            for size in [Size::S, Size::M, Size::L] {
                for (now, want_deg) in [(0.0f32, -135.0f32), (0.5, 0.0), (1.0, 135.0)] {
                    let mut rig = Rig::themed(theme);
                    rig.ctx.set_pixels_per_point(ppp);
                    // A base at the middle and a full-width ring both ways, so every position is
                    // inside a drawn ring.
                    let k = knob(size, 0.5, Some(if now < 0.5 { -0.5 } else { 0.5 }), still(now));
                    rig.idle(|ui| knob::show(ui, id(), &k));
                    let (out, shapes) = rig.shapes(|ui| knob::show(ui, id(), &k));
                    let l = out.layout;
                    let at = format!("{theme:?} {ppp} {size:?} at {now}");
                    let m = l.marker.unwrap_or_else(|| panic!("{at}: a marker"));
                    assert_eq!(m.deg, want_deg, "{at}");
                    assert!(!m.clipped, "{at}: inside the travel");
                    let s = size.diameter() / geo::BOX;
                    let dial = egui::Rect::from_min_max(pos2(l.dial[0], l.dial[1]), pos2(l.dial[2], l.dial[3]));
                    let want = polar(dial.center(), geo::MOD_RING_RADIUS * s, want_deg);
                    assert!((pos2(m.center[0], m.center[1]) - want).length() < 1e-3, "{at}: {:?} on the ring at {want:?}", m.center);
                    assert_eq!(m.diameter, (geo::MOD_MARKER_SIZE * s).max(geo::MOD_MARKER_MIN), "{at}");
                    assert!(m.diameter * ppp >= 4.0, "{at}: at least 4 device pixels across");
                    // Painted: the dot in `text` over its `surface.panel` ring, last of the dial.
                    let cs = circles(&shapes);
                    let dot = cs.iter().position(|c| (c.center - want).length() < 1e-3 && c.fill == t.text && c.radius == m.diameter / 2.0);
                    let halo = cs.iter().position(|c| {
                        (c.center - want).length() < 1e-3 && c.fill == t.surface_panel && c.radius == m.diameter / 2.0 + geo::MOD_MARKER_RING
                    });
                    let (dot, halo) = (dot.unwrap_or_else(|| panic!("{at}: the dot")), halo.unwrap_or_else(|| panic!("{at}: its ring")));
                    assert!(halo < dot, "{at}: the ring under the dot");
                    // Told apart from the pointer by place, not color: the dot is on the outer
                    // ring, the pointer inside the cap.
                    assert!((want - dial.center()).length() - m.diameter / 2.0 - geo::MOD_MARKER_RING > geo::CAP_RADIUS * s, "{at}");
                }
            }
        }
    }
}

#[test]
fn the_pointer_keeps_the_set_value_while_the_marker_moves() {
    let mut rig = Rig::new();
    for now in [0.2f32, 0.6, 0.9] {
        let l = rig.idle(|ui| knob::show(ui, id(), &knob(Size::M, 0.3, Some(0.6), still(now)))).layout;
        assert_eq!(l.pointer_deg, knob::angle(0.3), "automation moves the control, modulation moves a marker");
        assert_eq!(l.marker.unwrap().deg, knob::angle(now));
    }
}

#[test]
fn a_value_past_a_stop_rests_the_marker_there_and_says_it_clipped() {
    let mut rig = Rig::new();
    for (live, deg) in [(Live::from_sums(0.8, 0.5, 0.5, 0.5), 135.0), (Live::from_sums(0.2, -0.4, -0.4, -0.4), -135.0)] {
        let m = rig.idle(|ui| knob::show(ui, id(), &knob(Size::M, 0.8, Some(0.5), Some(live)))).layout.marker.unwrap();
        assert_eq!((m.deg, m.clipped), (deg, true), "{live:?}");
    }
    // Negative control: a value inside the travel is not clipped.
    let m = rig.idle(|ui| knob::show(ui, id(), &knob(Size::M, 0.2, Some(0.5), still(0.6)))).layout.marker.unwrap();
    assert!(!m.clipped);
}

#[test]
fn the_span_swept_since_the_last_frame_is_drawn_along_the_ring() {
    for (theme, t) in [(egui::Theme::Dark, &DARK), (egui::Theme::Light, &LIGHT)] {
        let mut rig = Rig::themed(theme);
        let k = knob(Size::L, 0.5, Some(0.5), Some(Live::from_sums(0.5, 0.2, 0.0, 0.4)));
        rig.idle(|ui| knob::show(ui, id(), &k));
        let (out, shapes) = rig.shapes(|ui| knob::show(ui, id(), &k));
        let m = out.layout.marker.unwrap();
        assert_eq!(m.sweep_deg, Some([knob::angle(0.5), knob::angle(0.9)]), "{theme:?}");
        let ink = t.text.gamma_multiply(alpha::MOD_SWEEP);
        assert!(painted_line(&shapes, ink), "{theme:?}: the sweep in text at {}", alpha::MOD_SWEEP);
        // Negative control: a still value draws no sweep.
        let k = knob(Size::L, 0.5, Some(0.5), still(0.7));
        let (out, shapes) = rig.shapes(|ui| knob::show(ui, id(), &k));
        assert_eq!(out.layout.marker.unwrap().sweep_deg, None);
        assert!(!painted_line(&shapes, ink), "{theme:?}");
    }
}

fn painted_line(shapes: &[ClippedShape], ink: Color32) -> bool {
    fn walk(s: &Shape, ink: Color32) -> bool {
        match s {
            Shape::Path(p) => p.stroke.color == egui::epaint::ColorMode::Solid(ink),
            Shape::Vec(v) => v.iter().any(|s| walk(s, ink)),
            _ => false,
        }
    }
    shapes.iter().any(|s| walk(&s.shape, ink))
}

#[test]
fn no_ring_no_depth_disabled_or_no_reading_draws_no_marker() {
    let mut rig = Rig::new();
    let marker = |rig: &mut Rig, k: &Knob| rig.idle(|ui| knob::show(ui, id(), k)).layout.marker;
    assert!(marker(&mut rig, &knob(Size::M, 0.4, Some(0.3), still(0.5))).is_some(), "negative control: a ring and a reading");
    assert_eq!(marker(&mut rig, &knob(Size::M, 0.4, None, still(0.5))), None, "no route: no ring, no marker");
    assert_eq!(marker(&mut rig, &knob(Size::M, 0.4, Some(0.0), still(0.5))), None, "a depth of 0 draws no ring");
    assert_eq!(marker(&mut rig, &knob(Size::M, 0.4, Some(0.3), None)), None, "no voice, or a bypassed device: no reading");
    let off = Knob { disabled: true, ..knob(Size::M, 0.4, Some(0.3), still(0.5)) };
    assert_eq!(marker(&mut rig, &off), None, "a disabled knob hides its ring and its marker");
    // The ring itself stays without a reading (the arc stays, the marker is gone).
    assert!(rig.idle(|ui| knob::show(ui, id(), &knob(Size::M, 0.4, Some(0.3), None))).layout.mod_deg.is_some());
}

/// One frame of `k` alone; returns how soon the frame asked to be drawn again (`None`: not at all).
fn repaint_after(rig: &mut Rig, k: &Knob) -> Option<std::time::Duration> {
    let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0))), ..Default::default() };
    let mut out = rig.ctx.run_ui(raw, |ui| {
        knob::show(ui, id(), k);
    });
    out.textures_delta.clear();
    let d = out.viewport_output.get(&egui::ViewportId::ROOT).map_or(std::time::Duration::MAX, |v| v.repaint_delay);
    (d != std::time::Duration::MAX).then_some(d)
}

#[test]
fn the_knob_asks_for_a_repaint_only_while_the_reading_changes() {
    let mut rig = Rig::new();
    let at = |now: f32| knob(Size::M, 0.4, Some(0.5), still(now));
    // Settle the first frames (egui's own start-up repaints).
    for _ in 0..3 {
        repaint_after(&mut rig, &at(0.5));
    }
    assert_eq!(repaint_after(&mut rig, &at(0.5)), None, "a still marker asks for nothing");
    // egui takes its predicted frame time off the delay asked for.
    assert!(repaint_after(&mut rig, &at(0.6)).is_some_and(|d| d <= knob::LIVE_REPAINT), "a moved marker asks for the next frame");
    assert_eq!(repaint_after(&mut rig, &at(0.6)), None, "still again: nothing");
    assert_eq!(repaint_after(&mut rig, &knob(Size::M, 0.4, Some(0.5), None)), None, "no reading: nothing");
    assert_eq!(repaint_after(&mut rig, &knob(Size::M, 0.4, None, still(0.9))), None, "no ring: nothing, whatever the reading");
    // Negative control: the reading coming back is a change.
    assert!(repaint_after(&mut rig, &at(0.6)).is_some_and(|d| d <= knob::LIVE_REPAINT));
}

/// Every color a path, segment or circle in `shapes` is painted with.
fn inks(shapes: &[ClippedShape]) -> Vec<Color32> {
    fn walk(s: &Shape, out: &mut Vec<Color32>) {
        match s {
            Shape::Path(p) => {
                if let egui::epaint::ColorMode::Solid(c) = p.stroke.color {
                    out.push(c);
                }
            }
            Shape::LineSegment { stroke, .. } => out.push(stroke.color),
            Shape::Circle(c) => out.extend([c.fill, c.stroke.color]),
            Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    shapes.iter().for_each(|s| walk(&s.shape, &mut out));
    out
}

/// A knob with no modulation paints as it always has (#653 changed only the ring): the track, the
/// value arc, the cap and the pointer, nothing in `mod` and no marker, whatever reading it is
/// handed, at 1.0 and 1.5 pixels per point, every size, both themes; the mixer's pan dial
/// (`paint_dial`, no modulation) the same.
#[test]
fn a_knob_without_modulation_paints_unchanged() {
    for (theme, t) in [(egui::Theme::Dark, &DARK), (egui::Theme::Light, &LIGHT)] {
        for ppp in [1.0f32, 1.5] {
            for size in [Size::S, Size::M, Size::L] {
                let mut rig = Rig::themed(theme);
                rig.ctx.set_pixels_per_point(ppp);
                let at = format!("{theme:?} {ppp} {size:?}");
                let plain = knob(size, 0.4, None, None);
                let handed = knob(size, 0.4, None, still(0.7));
                rig.idle(|ui| knob::show(ui, id(), &plain));
                let (a, plain_shapes) = rig.shapes(|ui| knob::show(ui, id(), &plain));
                let (b, handed_shapes) = rig.shapes(|ui| knob::show(ui, id(), &handed));
                assert_eq!((a.layout.mod_deg, a.layout.marker, b.layout.mod_deg, b.layout.marker), (None, None, None, None), "{at}");
                assert_eq!(a.layout.state, knob::State::Default, "{at}");
                assert_eq!(inks(&plain_shapes), inks(&handed_shapes), "{at}: a reading changes nothing without a ring");
                assert!(!inks(&plain_shapes).contains(&t.modulation), "{at}: nothing in mod");
                // The dial alone: track, value arc, cap, pointer.
                let dial = egui::Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(size.diameter(), size.diameter()));
                let (d, shapes) = rig.shapes(|ui| knob::paint_dial(ui.painter(), dial, 0.4, false, None, knob::State::Default));
                let (dl, shapes_live) =
                    rig.shapes(|ui| knob::paint_dial_live(ui.painter(), dial, 0.4, false, None, still(0.7), knob::State::Default));
                assert_eq!(shapes.len(), 4, "{at}: track, value arc, cap, pointer");
                assert_eq!(d, dl, "{at}");
                assert_eq!(shapes.iter().map(|s| &s.shape).collect::<Vec<_>>(), shapes_live.iter().map(|s| &s.shape).collect::<Vec<_>>(), "{at}");
                assert_eq!((d.mod_deg, d.marker, d.arc_deg, d.pointer_deg), (None, None, knob::arc_span(0.4, false), knob::angle(0.4)), "{at}");
                assert_eq!(inks(&shapes), vec![t.line, t.signal, t.knob_cap, t.line_strong, t.text], "{at}: in the knob's tokens");
            }
        }
    }
}

#[test]
fn marker_tokens_are_the_design_values() {
    let t: &Tokens = &DARK;
    assert_eq!((geo::MOD_MARKER_SIZE, geo::MOD_MARKER_MIN, geo::MOD_MARKER_RING, geo::MOD_MARKER_SWEEP_STROKE), (7.0, 4.0, 1.0, 3.5));
    assert_eq!(alpha::MOD_SWEEP, 0.6);
    assert_ne!(t.text, t.modulation, "the dot is not the ring's color");
}
