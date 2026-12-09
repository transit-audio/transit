//! A group's color bar reads as one bracket: from the group's header down through its last
//! visible member, with no break between rows, at every scale and header height, and nothing it
//! paints covers a lane header or the drop feedback of a header drag.
//!
//! What the checks guarantee, exactly: they read the frame's shapes in paint order and, for one
//! physical pixel at a time, composite the shapes that cover it. Coverage is modeled exactly only
//! for filled rectangles with no stroke, no corner radius, no rotation or blur, and not so thin
//! that the tessellator draws them as a line (2 physical pixels or less): such a rectangle covers
//! the pixels inside it after rounding its edges to pixels, as the tessellator rounds them. Clip
//! rectangles become scissors rounded to pixels, as the backend rounds them. Any other shape
//! (text, paths, strokes, rounded or thin rectangles) is "unknown" within a pixel of its bounds,
//! and a pixel whose result depends on an unknown shape fails a color assertion. Blending is the
//! premultiplied "over" in 8 bits per channel; the test does not claim the GPU's exact rounding.

use super::*;
use egui::epaint::{ClippedShape, CornerRadius, RectShape};
use egui::{Event, PointerButton, Shape};
use transit_model::ClipContent;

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

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0))),
            time: Some(self.time),
            events,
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

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(Vec::new());
        }
    }

    fn row(&self, id: TrackId) -> &TrackRow {
        self.app.arrange.layout.tracks.iter().find(|r| r.id == id.0).unwrap_or_else(|| panic!("row {id:?} is shown"))
    }

    fn id(&self, name: &str) -> TrackId {
        self.app.engine.session().tracks.iter().find(|t| t.name == name).unwrap().id
    }

    /// Every track's height, through the engine command.
    fn heights(&mut self, h: f32) {
        let all: Vec<u64> = self.app.engine.session().tracks.iter().map(|t| t.id.0).collect();
        self.app.run("track.height", json!({"tracks": all, "height": h})).unwrap();
    }

    fn inactive(&mut self, id: TrackId) {
        self.app.engine.session_mut().track_mut(id).unwrap().inactive = true;
    }

    /// The header fill of a row (its backing under a dimmed bar).
    fn fill(&self, id: u64) -> Color32 {
        let s = self.app.engine.session();
        if s.edit.selected_tracks.contains(&TrackId(id)) || self.app.chosen_track() == Some(TrackId(id)) {
            TOKENS.header_selected
        } else {
            TOKENS.header
        }
    }

    /// Press at `from` (a header's name) and drag to `to` (points), holding the button.
    fn hold_drag(&mut self, from: Pos2, to: Pos2) {
        self.frame(vec![Event::PointerMoved(from)]);
        self.frame(vec![Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
        for k in 1..=8 {
            self.frame(vec![Event::PointerMoved(from + (to - from) * (k as f32 / 8.0))]);
        }
        self.frames(2);
        assert!(self.app.arrange.header_drag.is_some(), "the header drag is under way");
    }

    /// The point on a row's header name.
    fn name_at(&self, id: TrackId) -> Pos2 {
        let h = self.row(id).header;
        pos2(h[0] + 60.0, (h[1] + h[3]) / 2.0)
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

#[derive(Debug, Clone, Copy, PartialEq)]
enum Cover {
    No,
    Full(Color32),
    Unknown,
}

/// How `shape` covers the physical pixel centered at `c` (see the module comment).
fn cover(shape: &Shape, c: Pos2, ppp: f32) -> Cover {
    if let Shape::Rect(RectShape { rect, corner_radius, fill, stroke, round_to_pixels, blur_width, brush, angle, .. }) = shape {
        let thin = rect.width() <= 2.0 / ppp || rect.height() <= 2.0 / ppp;
        let plain = stroke.width == 0.0
            && *corner_radius == CornerRadius::ZERO
            && *angle == 0.0
            && *blur_width == 0.0
            && brush.is_none()
            && *round_to_pixels != Some(false)
            && !thin;
        if plain {
            return if fill.a() > 0 && px(*rect, ppp).contains(c) { Cover::Full(*fill) } else { Cover::No };
        }
    }
    let b = shape.visual_bounding_rect();
    if b.is_positive() && px(b, ppp).expand(1.0).contains(c) { Cover::Unknown } else { Cover::No }
}

fn center(x: i32, y: i32) -> Pos2 {
    pos2(x as f32 + 0.5, y as f32 + 0.5)
}

/// Premultiplied `s` over `d`.
fn over(d: Color32, s: Color32) -> Color32 {
    let k = 255 - u32::from(s.a());
    let m = |d: u8, s: u8| (u32::from(s) + (u32::from(d) * k + 127) / 255).min(255) as u8;
    Color32::from_rgba_premultiplied(m(d.r(), s.r()), m(d.g(), s.g()), m(d.b(), s.b()), m(d.a(), s.a()))
}

/// The composite the frame's shapes give at physical pixel `(x, y)`; `None` when it depends on a
/// shape the model cannot cover exactly.
fn shown_at(shapes: &[(Rect, Shape)], x: i32, y: i32, ppp: f32) -> Option<Color32> {
    let c = center(x, y);
    let mut acc = Some(Color32::TRANSPARENT);
    for (clip, s) in shapes {
        if !px(*clip, ppp).contains(c) {
            continue;
        }
        match cover(s, c, ppp) {
            Cover::No => {}
            Cover::Unknown => acc = None,
            Cover::Full(f) if f.a() == 255 => acc = Some(f),
            Cover::Full(f) => acc = acc.map(|a| over(a, f)),
        }
    }
    acc
}

/// The fill of the topmost exactly covering rectangle at `(x, y)`.
fn top_fill(shapes: &[(Rect, Shape)], x: i32, y: i32, ppp: f32) -> Option<Color32> {
    let c = center(x, y);
    shapes.iter().rev().filter(|(clip, _)| px(*clip, ppp).contains(c)).find_map(|(_, s)| match cover(s, c, ppp) {
        Cover::Full(f) => Some(f),
        _ => None,
    })
}

/// Group `g` at nesting level `level` reads as one bar down to `last` (its last visible member,
/// lanes included). Every physical pixel of its column, from the top of its header (or of the
/// list, when the header is scrolled above it) to the bottom of `last`, shows exactly: the group's
/// own stripe at full strength in the group's own row (header, handle strip, lanes), and beside
/// every member row the dimmed bar over that row's header fill. The pixel just below is fully known
/// to the model and shows neither.
fn assert_bracket(r: &Rig, g: TrackId, level: usize, last: TrackId, what: &str) {
    let ppp = r.ctx.pixels_per_point();
    let shapes = flat(&r.shapes);
    let gt = r.app.engine.session().track(g).unwrap().clone();
    let full = stripe_color(&gt);
    let dim = crate::theme::rgb(gt.color).gamma_multiply(crate::groups::BAR_DIM);
    assert_eq!((full.a(), TOKENS.header.a(), TOKENS.header_selected.a()), (255, 255, 255), "opaque stripe and fills");
    let list = r.app.arrange.layout.track_list;
    let end = r.row(last);
    let x_pt = list[0] + level as f32 * crate::groups::INDENT + crate::groups::BAR_W / 2.0;
    let x = (x_pt * ppp).floor() as i32;
    let top = (r.row(g).header[1].max(list[1]) * ppp).round() as i32;
    let bottom = ((end.header[1] + end.stack_height.max(end.height)) * ppp).round() as i32;
    assert!(bottom > top + 10, "{what}: a bracket to check ({top}..{bottom})");
    let mut wrong = Vec::new();
    for y in top..bottom {
        let yc = (y as f32 + 0.5) / ppp;
        let row = r.app.arrange.layout.tracks.iter().find(|w| yc >= w.header[1] && yc < w.header[1] + w.stack_height.max(w.height)).unwrap();
        let want = if row.id == g.0 { full } else { over(r.fill(row.id), dim) };
        let got = shown_at(&shapes, x, y, ppp);
        if got != Some(want) {
            wrong.push((y, row.name.clone(), want, got));
        }
    }
    assert!(
        wrong.is_empty(),
        "{what} at {ppp}x, column {x}, rows {top}..{bottom}: {} pixels wrong, first: {:?}",
        wrong.len(),
        &wrong[..wrong.len().min(6)]
    );
    let shown = shown_at(&shapes, x, bottom, ppp);
    let tip = top_fill(&shapes, x, bottom, ppp);
    let bar = [full, dim, over(TOKENS.header, dim), over(TOKENS.header_selected, dim)];
    // The pixel below must be fully known, as every pixel inside: a shape the model cannot
    // evaluate there (a rounded or stroked extension, say) fails rather than passes.
    let known = shown.unwrap_or_else(|| panic!("{what} at {ppp}x: row {bottom} below the bracket depends on a shape the model cannot evaluate"));
    assert!(
        !bar.iter().any(|b| known == *b || tip == Some(*b)),
        "{what} at {ppp}x: the bar ends at the last member's bottom edge, but row {bottom} shows {known:?} (top fill {tip:?})"
    );
}

/// No pixel of a lane header's left part (the columns a group bar could reach, three levels deep)
/// has a group bar or the bars' backing on top: the lane header's own content stays uncovered.
fn assert_lane_clear(r: &Rig, rect: [f32; 4], groups: &[TrackId], what: &str) {
    let ppp = r.ctx.pixels_per_point();
    let shapes = flat(&r.shapes);
    let s = r.app.engine.session();
    let mut bad: Vec<Color32> = vec![TOKENS.header, TOKENS.header_selected];
    for g in groups {
        let t = s.track(*g).unwrap();
        bad.extend([stripe_color(t), crate::theme::rgb(t.color).gamma_multiply(crate::groups::BAR_DIM)]);
    }
    let (x0, x1) = ((rect[0] * ppp).ceil() as i32, ((rect[0] + 3.0 * crate::groups::INDENT) * ppp) as i32);
    let (y0, y1) = ((rect[1] * ppp).ceil() as i32, (rect[3] * ppp) as i32 - 1);
    assert!(x1 > x0 && y1 > y0, "{what}: a lane header to check {rect:?}");
    for x in x0..x1 {
        for y in y0..y1 {
            let f = top_fill(&shapes, x, y, ppp);
            assert!(!f.is_some_and(|f| bad.contains(&f)), "{what} at {ppp}x: a bracket covers lane header {rect:?} at pixel ({x}, {y})");
        }
    }
}

/// Nothing painted after the drop feedback covers any of its pixels in the track list (corners
/// excepted, where the outline is rounded).
fn assert_drop_feedback_whole(r: &Rig, what: &str) {
    let ppp = r.ctx.pixels_per_point();
    let shapes = flat(&r.shapes);
    let drop = r.app.arrange.layout.drop.unwrap_or_else(|| panic!("{what}: a drop indicator"));
    let drop = Rect::from_min_max(pos2(drop[0], drop[1]), pos2(drop[2], drop[3]));
    let list_right = r.app.arrange.layout.track_list[2];
    let is_line = |s: &Shape| matches!(s, Shape::Rect(RectShape { rect, fill, .. }) if *fill == TOKENS.accent && *rect == drop);
    let is_outline = |s: &Shape| matches!(s, Shape::Rect(RectShape { rect, stroke, .. }) if stroke.color == TOKENS.accent && stroke.width == 2.0 && *rect == drop.shrink(1.0));
    let at = shapes.iter().rposition(|(_, s)| is_line(s) || is_outline(s)).unwrap_or_else(|| panic!("{what}: the drop feedback is painted"));
    let outline = is_outline(&shapes[at].1);
    let band = if outline { drop.shrink(1.0) } else { drop };
    let outer = px(band, ppp);
    let inner = px(band.shrink(2.0), ppp);
    let corner = (crate::theme::RADIUS_SM + 1.0) * ppp;
    let mut pixels = 0;
    for y in outer.min.y as i32..outer.max.y as i32 {
        for x in outer.min.x as i32..(outer.max.x.min(list_right * ppp)) as i32 {
            let c = center(x, y);
            let in_corner = (c.x < outer.min.x + corner || c.x > outer.max.x - corner) && (c.y < outer.min.y + corner || c.y > outer.max.y - corner);
            if outline && (inner.contains(c) || in_corner) {
                continue;
            }
            pixels += 1;
            let later = shapes[at + 1..].iter().find(|(clip, s)| px(*clip, ppp).contains(c) && cover(s, c, ppp) != Cover::No);
            assert!(later.is_none(), "{what} at {ppp}x: pixel ({x}, {y}) of the drop feedback is covered by {later:?}");
        }
    }
    assert!(pixels > 20, "{what}: feedback pixels checked ({pixels})");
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

/// Group "Outer" holding A, then group "Inner" holding audio track D; then an ungrouped track Z.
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

/// Three levels: `nested`, with D a group too, holding audio track E.
fn nested3(zoom: f32) -> (Rig, TrackId, TrackId, TrackId, TrackId) {
    let (mut r, outer, inner, d) = nested(zoom);
    let e = r.track("audio", "E", [0x8e, 0x74, 0xd6]);
    let mut s = r.app.engine.session().clone();
    s.track_mut(d).unwrap().kind = TrackKind::Folder;
    s.track_mut(e).unwrap().folder = Some(d);
    let at = s.track_index(d).unwrap() + 1;
    let moved = s.tracks.remove(s.track_index(e).unwrap());
    s.tracks.insert(at, moved);
    r.app.engine.replace_session(s);
    (r, outer, inner, d, e)
}

fn wav() -> Vec<u8> {
    let frames = 4096u32;
    let size = frames * 2;
    let mut b = Vec::new();
    b.extend(b"RIFF");
    b.extend((36 + size).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(48_000u32.to_le_bytes());
    b.extend(96_000u32.to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend(size.to_le_bytes());
    for i in 0..frames {
        b.extend((if i % 2 == 0 { 16000i16 } else { -16000i16 }).to_le_bytes());
    }
    b
}

/// Two takes on audio track `t`, their lanes shown.
fn take_lanes(r: &mut Rig, t: TrackId) {
    transit_engine::io::import_audio_bytes(&mut r.app.engine, "take.wav", &wav(), None, Some(t), 0).unwrap();
    let mut clip = r.app.engine.session().track(t).unwrap().clips()[0].clone();
    clip.take = Some(1);
    let mut other = clip.clone();
    other.id = r.app.engine.session_mut().new_clip_id();
    other.take = Some(2);
    if let ClipContent::Audio { source, offset, anchor } = other.content {
        let audio = r.app.engine.session().pool.get(source).unwrap().clone();
        let distinct = transit_model::SourceId(source.0 + 100);
        r.app.engine.session_mut().pool.insert(distinct, audio);
        other.content = ClipContent::Audio { source: distinct, offset, anchor };
    }
    r.app.engine.session_mut().track_mut(t).unwrap().playlists =
        vec![transit_model::Playlist { name: "one".into(), clips: vec![clip] }, transit_model::Playlist { name: "two".into(), clips: vec![other] }];
    r.app.ui.takes_open.push(t);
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
fn a_racks_bar_runs_beside_open_lanes_on_the_first_and_the_last_member() {
    for zoom in crate::layout_gate::SCALES {
        for on_last in [false, true] {
            let (mut r, rack, m1, m2) = rack(zoom);
            let open = if on_last { m2 } else { m1 };
            r.app.toggle_automation(open);
            r.frames(3);
            assert!(r.row(open).stack_height > r.row(open).height, "the member shows its lanes");
            assert_bracket(&r, rack, 0, m2, &format!("rack, lanes open on {}", r.row(open).name));
        }
    }
}

#[test]
fn inactive_groups_and_members_keep_an_unbroken_bar() {
    for zoom in crate::layout_gate::SCALES {
        let (mut r, rack, _, m2) = rack(zoom);
        r.inactive(m2);
        r.frames(3);
        assert_bracket(&r, rack, 0, m2, "rack, inactive last member");
        r.inactive(rack);
        r.app.toggle_automation(rack);
        r.frames(3);
        assert_eq!(stripe_color(r.app.engine.session().track(rack).unwrap()), TOKENS.ink_ghost);
        assert!(r.row(rack).stack_height > r.row(rack).height, "the rack shows its lanes");
        assert_bracket(&r, rack, 0, m2, "inactive rack with its own lanes open");
    }
}

#[test]
fn a_collapsed_group_has_no_bar_below_its_header() {
    for zoom in crate::layout_gate::SCALES {
        let (mut r, rack, _, _) = rack(zoom);
        r.app.toggle_group(rack);
        r.frames(3);
        let ppp = r.ctx.pixels_per_point();
        let shapes = flat(&r.shapes);
        let row = r.row(rack).clone();
        let full = crate::theme::rgb(r.app.engine.session().track(rack).unwrap().color);
        let x = ((row.header[0] + crate::groups::BAR_W / 2.0) * ppp).floor() as i32;
        let strip = (((row.header[3] - track_height::HANDLE_H) * ppp).round() as i32)..((row.header[3] * ppp).round() as i32);
        assert!(!strip.is_empty());
        assert_eq!(top_fill(&shapes, x, strip.start - 1, ppp), Some(full), "{ppp}x: the stripe itself is drawn");
        for y in strip {
            assert_ne!(top_fill(&shapes, x, y, ppp), Some(full), "{ppp}x: a collapsed group's stripe stops above its handle strip (row {y})");
        }
        assert!(r.app.arrange.layout.tracks.iter().all(|w| w.group_bars.is_empty()));
    }
}

#[test]
fn a_groups_bar_runs_on_when_its_header_is_scrolled_above_the_list() {
    for zoom in crate::layout_gate::SCALES {
        let (mut r, rack, _, m2) = rack(zoom);
        for k in 0..20 {
            r.track("audio", &format!("Filler {k}"), [0x9a, 0x9c, 0xa3]);
        }
        r.app.toggle_automation(rack);
        r.frames(3);
        let head = r.row(rack).clone();
        assert!(head.stack_height > head.height + 20.0, "the rack shows its lanes");
        let list_top = r.app.arrange.layout.track_list[1];
        r.app.arrange.vscroll = head.header[3] - list_top + 4.0;
        r.frames(3);
        let head = r.row(rack).clone();
        assert!(head.header[3] < list_top && head.header[1] + head.stack_height > list_top + 10.0, "header out of sight, lanes in sight: {head:?}");
        assert_bracket(&r, rack, 0, m2, "rack scrolled above the list");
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

#[test]
fn nested_bars_run_beside_open_lanes_and_never_cover_a_lane_header() {
    for zoom in crate::layout_gate::SCALES {
        let (mut r, outer, inner, d, e) = nested3(zoom);
        take_lanes(&mut r, e);
        for t in [e, d, inner] {
            r.app.toggle_automation(t);
        }
        r.frames(3);
        assert_eq!(r.row(e).depth, 3);
        assert!(!r.app.finish.layout.takes.is_empty(), "E shows its take lanes");
        assert!(r.row(e).stack_height > r.row(e).height + 40.0, "E shows take and automation lanes");
        assert!(r.row(inner).stack_height > r.row(inner).height && r.row(d).stack_height > r.row(d).height, "the groups show their lanes");
        assert_bracket(&r, outer, 0, e, "outer group, lanes open");
        assert_bracket(&r, inner, 1, e, "inner group, lanes open");
        assert_bracket(&r, d, 2, e, "third level, lanes open");
        let lanes: Vec<[f32; 4]> = r.app.auto.layout.lanes.iter().map(|l| l.header).collect();
        assert!(lanes.len() >= 3, "lane headers: {lanes:?}");
        for h in lanes {
            assert_lane_clear(&r, h, &[outer, inner, d], "automation lane");
        }
        let labels: Vec<[f32; 4]> = r.app.finish.layout.takes.iter().map(|t| t.label).collect();
        for l in labels {
            assert_lane_clear(&r, l, &[outer, inner, d], "take lane label");
        }
    }
}

#[test]
fn the_drop_feedback_of_a_header_drag_is_whole_over_group_bars() {
    for zoom in crate::layout_gate::SCALES {
        // Into an expanded top-level rack, and the gap after its last member.
        let (mut r, g, _, _) = rack(zoom);
        let (from, to) = (r.name_at(r.id("Z")), r.name_at(g));
        r.hold_drag(from, to);
        assert_drop_feedback_whole(&r, "into the rack");
        let (mut r, _, m1, _) = rack(zoom);
        let z = r.row(r.id("Z")).header;
        let (from, to) = (r.name_at(m1), pos2(z[0] + 60.0, z[1] + 3.0));
        r.hold_drag(from, to);
        assert_drop_feedback_whole(&r, "the gap after the rack");
        // Into a nested group, and the gap after the nested group's last member.
        let (mut r, _, inner, _) = nested(zoom);
        let (from, to) = (r.name_at(r.id("Z")), r.name_at(inner));
        r.hold_drag(from, to);
        assert_drop_feedback_whole(&r, "into the nested group");
        let (mut r, _, _, _) = nested(zoom);
        let z = r.row(r.id("Z")).header;
        let (from, to) = (r.name_at(r.id("A")), pos2(z[0] + 60.0, z[1] + 3.0));
        r.hold_drag(from, to);
        assert_drop_feedback_whole(&r, "the gap after the nested group");
    }
}

#[test]
fn every_lane_header_looks_the_same_and_shows_its_readout_at_the_narrowest_header() {
    let rect = |r: [f32; 4]| Rect::from_min_max(pos2(r[0], r[1]), pos2(r[2], r[3]));
    for zoom in crate::layout_gate::SCALES {
        let (mut r, outer, inner, d, e) = nested3(zoom);
        r.app.ui.header_width = 236.0;
        for t in [outer, inner, d, e] {
            r.app.toggle_automation(t);
            r.app.add_lane(t, "volume");
        }
        r.frames(3);
        assert_eq!(r.app.arrange.layout.track_list[2] - r.app.arrange.layout.track_list[0], 236.0, "the narrowest header");
        let shapes = flat(&r.shapes);
        for (depth, t) in [outer, inner, d, e].into_iter().enumerate() {
            let lanes: Vec<_> = r.app.auto.layout.lanes.iter().filter(|l| l.track == t.0).cloned().collect();
            assert_eq!(lanes.len(), 2, "depth {depth}: two lanes");
            // The same parts at the same places relative to their header, on every lane (#516).
            let rel = |x: [f32; 4], h: [f32; 4]| [x[0] - h[0], x[1] - h[1], x[2] - h[2], x[3] - h[1]];
            for lane in &lanes {
                let (h, h0) = (lane.header, lanes[0].header);
                assert_eq!(rel(lane.close, h), rel(lanes[0].close, h0), "{zoom}x depth {depth}: x");
                assert_eq!(rel(lane.add, h), rel(lanes[0].add, h0), "{zoom}x depth {depth}: +");
                assert_eq!(rel(lane.picker, h), rel(lanes[0].picker, h0), "{zoom}x depth {depth}: the picker");
                assert!(rect(lane.readout_rect).is_positive(), "{zoom}x depth {depth}: the readout shows ({})", lane.readout);
                // No mode word on any lane header.
                for (clip, s) in &shapes {
                    if let Shape::Text(text) = s {
                        let painted = s.visual_bounding_rect().intersect(*clip);
                        if painted.is_positive() && painted.intersects(rect(h)) {
                            let word = text.galley.text();
                            assert!(!["Off", "Read", "Touch", "Latch", "Write"].contains(&word), "{zoom}x depth {depth}: {word} on a lane header");
                        }
                    }
                }
            }
        }
    }
}
