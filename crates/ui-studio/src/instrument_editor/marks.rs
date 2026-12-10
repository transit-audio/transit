//! Marks an instrument editor draws on and between its controls (#778; README: Range map, Knob
//! scale mark, Flow arrow), first drawn for the Modal Voice:
//!
//! - **Range map:** an inset strip (`rangeMap`: 18 high, `surface.inset`, 1 px `line.inset`, the
//!   segment radius) under a control, split into its named ranges, each as wide as its share of the
//!   control's travel, divided by `line.inset` and named in the range map's mono 9 in `text.faint`
//!   (each name clipped to its range); a 2 px `signal` marker at the control's value reaches 3 px
//!   above and below, broken around a name it would cross (`rangeMap.markGap` clear of the name's
//!   glyphs above and below). It carries the control's help entry.
//! - **Knob scale mark:** a 2.5 px `text.faint` tick outside the dial, from radius 45 to 50 of the
//!   knob's 100-unit box, at a value where the parameter changes behavior.
//! - **Flow arrow:** the routing arrow (`ink.arrow`, 1.5, 24 by 12) between two display wells, for
//!   "this drives that".

use crate::theme::TOKENS;
use crate::tokens::{knob as geo, radius, range_map as rm};
use crate::widgets::r4;
use egui::{Align2, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

/// A range map as last drawn: the strip, each range's name and rect, the marker's rect and the value
/// (0..1) it marks.
#[derive(Debug, Clone, Default)]
pub struct RangeMapRecord {
    pub strip: [f32; 4],
    pub zones: Vec<(String, [f32; 4])>,
    /// Each range's name as painted: its glyphs' bounds, in the zones' order.
    pub names: Vec<[f32; 4]>,
    /// The marker's whole extent, from above the strip to below it.
    pub mark: [f32; 4],
    /// The marker as painted: one piece, or two when it breaks around a name.
    pub mark_pieces: Vec<[f32; 4]>,
    pub value: f32,
}

/// The ranges' rects across `strip`: each `(name, share)` as wide as its share of the shares' sum.
pub fn zone_rects(strip: Rect, zones: &[(&str, f32)]) -> Vec<Rect> {
    let total: f32 = zones.iter().map(|z| z.1).sum::<f32>().max(f32::EPSILON);
    let mut x = strip.min.x;
    zones
        .iter()
        .map(|(_, share)| {
            let w = strip.width() * share / total;
            let r = Rect::from_min_max(pos2(x, strip.min.y), pos2(x + w, strip.max.y));
            x += w;
            r
        })
        .collect()
}

/// Draws a range map `rect.width()` wide at `rect.min` (its height is the token's) with the
/// marker at `value` (0..1 of the strip).
pub fn range_map(ui: &Ui, rect: Rect, zones: &[(&str, f32)], value: f32, help: crate::help::Id, id: egui::Id) -> RangeMapRecord {
    let t = &TOKENS;
    let strip = Rect::from_min_size(rect.min, vec2(rect.width(), rm::HEIGHT));
    let p = ui.painter();
    p.rect(strip, radius::SEGMENT, t.surface_inset, Stroke::new(1.0, t.line_inset), StrokeKind::Inside);
    let mut out = RangeMapRecord { strip: r4(strip), value, ..Default::default() };
    for (i, ((name, _), r)) in zones.iter().zip(zone_rects(strip, zones)).enumerate() {
        if i > 0 {
            p.line_segment([pos2(r.min.x, strip.min.y + 1.0), pos2(r.min.x, strip.max.y - 1.0)], Stroke::new(1.0, t.line_inset));
        }
        let clip = p.with_clip_rect(r.shrink2(vec2(1.0, 0.0)).intersect(p.clip_rect()));
        let galley = clip.layout_job(rm::FONT.job(clip.ctx(), name, rm::FONT.color()));
        let at = Align2::CENTER_CENTER.anchor_size(r.center(), galley.size()).min;
        let glyphs = galley.mesh_bounds.translate(at.to_vec2()).intersect(clip.clip_rect());
        clip.galley(at, galley, rm::FONT.color());
        out.zones.push((name.to_string(), r4(r)));
        out.names.push(r4(glyphs));
    }
    let x = strip.min.x + strip.width() * value.clamp(0.0, 1.0);
    let mark = Rect::from_center_size(pos2(x, strip.center().y), vec2(rm::MARK_WIDTH, rm::HEIGHT + 2.0 * rm::MARK_OVERHANG));
    out.mark = r4(mark);
    out.mark_pieces = mark_pieces(mark, &out.names);
    for m in &out.mark_pieces {
        p.rect_filled(Rect::from_min_max(pos2(m[0], m[1]), pos2(m[2], m[3])), rm::MARK_WIDTH / 2.0, t.signal);
    }
    let resp = ui.interact(strip, id, Sense::hover());
    crate::help::hover(ui, &resp, help);
    out
}

/// The marker `mark` as painted: whole, or broken around the first name (glyph bounds) it would
/// meet, [`rm::MARK_GAP`] clear of the glyphs above and below.
pub fn mark_pieces(mark: Rect, names: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let gap = rm::MARK_GAP;
    let crossed = names.iter().find(|n| n[2] > n[0] && mark.max.x + gap > n[0] && mark.min.x - gap < n[2]);
    match crossed {
        None => vec![r4(mark)],
        Some(n) => [[mark.min.x, mark.min.y, mark.max.x, n[1] - gap], [mark.min.x, n[3] + gap, mark.max.x, mark.max.y]]
            .into_iter()
            .filter(|m| m[3] > m[1])
            .collect(),
    }
}

/// The point at `radius` (in the knob's 100-unit box, scaled to the dial) at the knob position
/// `norm` (0..1) around the dial's center.
pub fn dial_point(dial: Rect, radius: f32, norm: f32) -> Pos2 {
    let s = dial.width() / geo::BOX;
    let a = crate::widgets::knob::angle(norm).to_radians();
    dial.center() + vec2(a.sin(), -a.cos()) * radius * s
}

/// Draws a knob scale mark outside `dial` at `norm`; returns its two ends' bounds.
pub fn knob_mark(p: &egui::Painter, dial: Rect, norm: f32) -> [f32; 4] {
    let s = dial.width() / geo::BOX;
    let (a, b) = (dial_point(dial, geo::MARK_FROM, norm), dial_point(dial, geo::MARK_TO, norm));
    p.line_segment([a, b], Stroke::new(geo::MARK_STROKE * s, TOKENS.text_faint));
    r4(Rect::from_two_pos(a, b))
}

/// The flow arrow's size.
pub const FLOW_ARROW: [f32; 2] = [24.0, 12.0];

/// Draws the flow arrow centered on `c`, pointing right; returns its rect.
pub fn flow_arrow(p: &egui::Painter, c: Pos2) -> [f32; 4] {
    let r = Rect::from_center_size(c, vec2(FLOW_ARROW[0], FLOW_ARROW[1]));
    let at = |x: f32, y: f32| pos2(r.min.x + x, r.min.y + y);
    let stroke = Stroke::new(1.5, TOKENS.ink_arrow);
    p.line_segment([at(2.0, 6.0), at(20.0, 6.0)], stroke);
    p.line_segment([at(16.0, 2.0), at(20.0, 6.0)], stroke);
    p.line_segment([at(20.0, 6.0), at(16.0, 10.0)], stroke);
    r4(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_take_their_share_of_the_strip_in_order() {
        let strip = Rect::from_min_size(pos2(10.0, 0.0), vec2(200.0, 18.0));
        let r = zone_rects(strip, &[("A", 40.0), ("B", 20.0), ("C", 20.0), ("D", 20.0)]);
        let xs: Vec<[f32; 2]> = r.iter().map(|z| [z.min.x, z.max.x]).collect();
        assert_eq!(xs, [[10.0, 90.0], [90.0, 130.0], [130.0, 170.0], [170.0, 210.0]]);
        // Negative control: equal shares split evenly.
        assert_eq!(zone_rects(strip, &[("A", 1.0), ("B", 1.0)])[0].max.x, 110.0);
    }

    #[test]
    fn the_marker_breaks_around_a_name_it_would_cross_and_stays_whole_elsewhere() {
        let name = [100.0, 6.0, 130.0, 12.0];
        let at = |x: f32| Rect::from_center_size(pos2(x, 9.0), vec2(rm::MARK_WIDTH, rm::HEIGHT + 2.0 * rm::MARK_OVERHANG));
        // On the name: a piece above and below, MARK_GAP clear of its glyphs.
        assert_eq!(mark_pieces(at(115.0), &[name]), [[114.0, -3.0, 116.0, 4.0], [114.0, 14.0, 116.0, 21.0]]);
        // Within MARK_GAP of its side it breaks too; past that it is whole.
        assert_eq!(mark_pieces(at(102.0 - 1.0 - 1.9), &[name]).len(), 2);
        assert_eq!(mark_pieces(at(96.0), &[name]), [r4(at(96.0))]);
        assert_eq!(mark_pieces(at(140.0), &[name]), [r4(at(140.0))]);
        // A name clipped away entirely (empty bounds) breaks nothing.
        assert_eq!(mark_pieces(at(115.0), &[[120.0, 6.0, 120.0, 12.0]]).len(), 1);
    }

    #[test]
    fn a_scale_mark_sits_outside_the_dial_at_its_value() {
        let dial = Rect::from_center_size(pos2(50.0, 50.0), vec2(100.0, 100.0));
        // At the travel's start (7 o'clock, -135 degrees) and its end (5 o'clock).
        let a = dial_point(dial, geo::MARK_TO, 0.0);
        assert!((a.x - (50.0 - 50.0 * 0.5f32.sqrt())).abs() < 1e-3 && (a.y - (50.0 + 50.0 * 0.5f32.sqrt())).abs() < 1e-3, "{a:?}");
        let b = dial_point(dial, geo::MARK_FROM, 0.5);
        assert!((b.x - 50.0).abs() < 1e-3 && (b.y - 5.0).abs() < 1e-3, "12 o'clock at the middle: {b:?}");
        // The mark is outside the value arc's radius.
        const { assert!(geo::MARK_FROM > geo::TRACK_RADIUS + geo::TRACK_STROKE / 2.0) };
    }
}
