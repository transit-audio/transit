//! A group's color bar reads as one bracket: from the group's header down through its last
//! visible member, with no break between rows, at every scale and header height. The check reads
//! what the frame painted, not the layout's rectangles: for each physical pixel of the bar's
//! column it finds the topmost shape the backend would show there (clip rectangles become
//! scissors rounded to pixels, filled rectangles are rounded to pixels as the tessellator rounds
//! them) and asserts that shape is the group's bar. A clip, a background or a separator painted
//! over the bar fails it, as does a gap between the rows' rectangles.

use super::*;
use egui::Shape;
use egui::epaint::{ClippedShape, RectShape};

struct Rig {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    shapes: Vec<ClippedShape>,
}

impl Rig {
    fn new(zoom: f32) -> Rig {
        let mut app = crate::tests::app();
        app.ui.show_mixer = false;
        app.ui.show_devices = false;
        app.ui.ui_zoom = zoom;
        Rig { app, ctx: egui::Context::default(), time: 0.0, shapes: Vec::new() }
    }

    fn track(&mut self, kind: &str, name: &str, color: [u8; 3]) -> TrackId {
        let v = self.app.run("track.new", json!({"kind": kind, "name": name})).unwrap();
        let id = TrackId(v["tracks"][0].as_u64().unwrap());
        self.app.engine.session_mut().track_mut(id).unwrap().color = color;
        id
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.time += 1.0 / 60.0;
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0))),
                time: Some(self.time),
                ..Default::default()
            };
            self.app.raw_input_hook(&mut raw);
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.textures_delta.clear();
            self.shapes = out.shapes;
        }
    }

    fn row(&self, id: TrackId) -> &TrackRow {
        self.app.arrange.layout.tracks.iter().find(|r| r.id == id.0).unwrap_or_else(|| panic!("row {id:?} is shown"))
    }

    /// Every track's height, through the engine command.
    fn heights(&mut self, h: f32) {
        let all: Vec<u64> = self.app.engine.session().tracks.iter().map(|t| t.id.0).collect();
        self.app.run("track.height", json!({"tracks": all, "height": h})).unwrap();
    }
}

/// The frame's shapes in paint order, flattened, each with its clip rectangle.
fn flat(shapes: &[ClippedShape]) -> Vec<(Rect, Shape)> {
    fn walk(clip: Rect, s: &Shape, out: &mut Vec<(Rect, Shape)>) {
        match s {
            Shape::Vec(v) => v.iter().for_each(|s| walk(clip, s, out)),
            Shape::Noop => {}
            s => out.push((clip, s.clone())),
        }
    }
    let mut out = Vec::new();
    shapes.iter().for_each(|c| walk(c.clip_rect, &c.shape, &mut out));
    out
}

/// A rectangle in physical pixels, rounded as the tessellator rounds a filled rectangle and as the
/// backend rounds a scissor.
fn px(r: Rect, ppp: f32) -> Rect {
    Rect::from_min_max(pos2((r.min.x * ppp).round(), (r.min.y * ppp).round()), pos2((r.max.x * ppp).round(), (r.max.y * ppp).round()))
}

/// Whether `shape` paints the physical pixel centered at `c` (conservative for anything but
/// rectangles and line segments: its bounding box).
fn covers(shape: &Shape, c: Pos2, ppp: f32) -> bool {
    match shape {
        Shape::Rect(RectShape { rect, fill, stroke, .. }) => {
            let outer = px(*rect, ppp);
            if fill.a() > 0 {
                return outer.contains(c);
            }
            stroke.width > 0.0 && stroke.color.a() > 0 && outer.contains(c) && !outer.shrink(stroke.width * ppp).contains(c)
        }
        Shape::LineSegment { points, stroke } => {
            if stroke.width <= 0.0 || stroke.color.a() == 0 {
                return false;
            }
            Rect::from_two_pos(points[0], points[1]).expand(stroke.width / 2.0).contains(pos2(c.x / ppp, c.y / ppp))
        }
        s => s.visual_bounding_rect().is_positive() && s.visual_bounding_rect().contains(pos2(c.x / ppp, c.y / ppp)),
    }
}

/// The topmost shape the frame shows at physical pixel `(x, y)`.
fn top_at(shapes: &[(Rect, Shape)], x: i32, y: i32, ppp: f32) -> Option<&Shape> {
    let c = pos2(x as f32 + 0.5, y as f32 + 0.5);
    shapes.iter().rev().find(|(clip, s)| px(*clip, ppp).contains(c) && covers(s, c, ppp)).map(|(_, s)| s)
}

/// The group `g` at nesting level `level` reads as one bar: every physical pixel of its column,
/// from the top of its header to the bottom of `last` (its last visible member, lanes included),
/// shows a filled rectangle in the group's color (full on the header, dimmed beside members), and
/// the pixel just below is not the group's bar.
fn assert_bracket(r: &Rig, g: TrackId, level: usize, last: TrackId, what: &str) {
    let ppp = r.ctx.pixels_per_point();
    let shapes = flat(&r.shapes);
    let color = r.app.engine.session().track(g).unwrap().color;
    let full = crate::theme::rgb(color);
    let dim = full.gamma_multiply(crate::groups::BAR_DIM);
    let head = r.row(g);
    let end = r.row(last);
    let x_pt = r.app.arrange.layout.track_list[0] + level as f32 * crate::groups::INDENT + crate::groups::BAR_W / 2.0;
    let x = (x_pt * ppp).floor() as i32;
    let top = (head.header[1] * ppp).round() as i32;
    let bottom = ((end.header[1] + end.stack_height.max(end.height)) * ppp).round() as i32;
    assert!(bottom > top + 10, "{what}: a bracket to check ({top}..{bottom})");
    let mut wrong = Vec::new();
    for y in top..bottom {
        let ok = matches!(top_at(&shapes, x, y, ppp), Some(Shape::Rect(RectShape { fill, .. })) if *fill == full || *fill == dim);
        if !ok {
            wrong.push(y);
        }
    }
    assert!(
        wrong.is_empty(),
        "{what} at {ppp}x: the bar of the group is broken at {} physical rows of column {x} between {top} and {bottom}: {:?}; topmost there: {:?}",
        wrong.len(),
        &wrong[..wrong.len().min(12)],
        top_at(&shapes, x, wrong[0], ppp)
    );
    let below = top_at(&shapes, x, bottom, ppp);
    assert!(
        !matches!(below, Some(Shape::Rect(RectShape { fill, .. })) if *fill == dim),
        "{what} at {ppp}x: the bar ends at the last member's bottom edge, but row {bottom} shows {below:?}"
    );
}

/// A rack of two instrument members, an ungrouped track after it.
fn rack(zoom: f32) -> (Rig, TrackId, TrackId, TrackId) {
    let mut r = Rig::new(zoom);
    let m1 = r.track("midi", "M1", [0x5b, 0x8f, 0xdb]);
    let m2 = r.track("midi", "M2", [0x8f, 0xc0, 0x5a]);
    r.track("audio", "Z", [0xe0, 0x8c, 0x4a]);
    let rack = r.app.group_into_rack(&[m1, m2]).unwrap();
    r.app.engine.session_mut().track_mut(rack).unwrap().color = [0xc7, 0x6a, 0xc0];
    r.app.engine.mark_clean();
    r.frames(3);
    assert_eq!(r.row(m1).folder, Some(rack.0));
    (r, rack, m1, m2)
}

/// Group "Outer" holding A, then group "Inner" holding D; then an ungrouped track Z.
fn nested(zoom: f32) -> (Rig, TrackId, TrackId, TrackId) {
    let mut r = Rig::new(zoom);
    let a = r.track("audio", "A", [0x5b, 0x8f, 0xdb]);
    let inner = r.track("audio", "Inner", [0x4f, 0xb8, 0x8c]);
    let d = r.track("audio", "D", [0xd6, 0xbe, 0x4f]);
    r.track("audio", "Z", [0xe0, 0x8c, 0x4a]);
    let outer = r.app.group_tracks(&[a, inner]).unwrap();
    // Groups made in the interface are one level deep; a nested group comes from the model.
    let mut s = r.app.engine.session().clone();
    s.track_mut(outer).unwrap().color = [0xc7, 0x6a, 0xc0];
    s.track_mut(inner).unwrap().kind = TrackKind::Folder;
    s.track_mut(d).unwrap().folder = Some(inner);
    let at = s.track_index(inner).unwrap() + 1;
    let moved = s.tracks.remove(s.track_index(d).unwrap());
    s.tracks.insert(at, moved);
    r.app.engine.replace_session(s);
    r.frames(3);
    assert_eq!((r.row(d).depth, r.row(inner).depth), (2, 1));
    (r, outer, inner, d)
}

#[test]
fn a_racks_bar_is_unbroken_from_its_header_to_its_last_member() {
    for zoom in crate::layout_gate::SCALES {
        let (r, rack, _, m2) = rack(zoom);
        assert_eq!(r.ctx.pixels_per_point(), zoom);
        assert_bracket(&r, rack, 0, m2, "rack, full headers");
    }
}

#[test]
fn a_racks_bar_is_unbroken_at_compact_header_heights() {
    for zoom in crate::layout_gate::SCALES {
        let (mut r, rack, _, m2) = rack(zoom);
        r.heights(30.0);
        r.frames(3);
        assert!(r.row(m2).height < 46.0, "compact headers");
        assert_bracket(&r, rack, 0, m2, "rack, compact headers");
    }
}

#[test]
fn a_racks_bar_runs_beside_a_members_open_automation_lanes() {
    for zoom in crate::layout_gate::SCALES {
        let (mut r, rack, m1, m2) = rack(zoom);
        r.app.toggle_automation(m1);
        r.frames(3);
        assert!(r.row(m1).stack_height > r.row(m1).height, "M1 shows its lanes");
        assert_bracket(&r, rack, 0, m2, "rack, member lanes open");
    }
}

#[test]
fn each_level_of_nested_groups_has_an_unbroken_bar() {
    for zoom in crate::layout_gate::SCALES {
        for h in [None, Some(30.0)] {
            let (mut r, outer, inner, d) = nested(zoom);
            if let Some(h) = h {
                r.heights(h);
                r.frames(3);
            }
            assert_bracket(&r, outer, 0, d, &format!("outer group, heights {h:?}"));
            assert_bracket(&r, inner, 1, d, &format!("inner group, heights {h:?}"));
        }
    }
}
