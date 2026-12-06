//! The strike well (#778, a display well variant; README, Display well): one note rendered from
//! the parameters (not one cycle),
//! drawn over the preview window, which may end before the strike stops ringing.
//! The Resonator's hero is the first to use it.
//!
//! - **Outline:** the render's minimum and maximum per pixel column (from the render's own spans)
//!   as two 1.5 px `signal` lines over an `alpha.scopeFill` fill between them, around the
//!   `line.inset` midline, scaled so the peak reaches the plot's edge (silence is the midline).
//! - **Time:** a `grid` line at each whole second inside the window, and the seconds under the plot
//!   in `readout.axis` (`0`, `1 s`, ...), the first left-aligned, the last right-aligned.
//! - **Partials:** under a `grid` separator, a readout row naming the strip's ranges, then one
//!   3 px bar per partial (radius 1.5, `signal` at `alpha.partialBar`) at its frequency on a log
//!   axis from 50 Hz to 12 kHz, its height its level from 0 dB (full) to −54 dB (the floor).
//! - **Readouts** across the top in `readout.display`: what is drawn on the left, the note and the
//!   window on the right.

use super::{InstrumentLayout, StrikeLayout, WellRecord, child};
use crate::theme::TOKENS;
use crate::tokens::{self, alpha};
use crate::widgets::{self, display_well, r4};
use egui::{Align2, Mesh, Pos2, Rect, Shape, Stroke, Ui, pos2};

/// The outline's plot height, the tick row under it and the partials strip.
pub const PLOT_H: f32 = 150.0;
const TICK_GAP: f32 = 4.0;
const TICKS_H: f32 = 12.0;
const GAP: f32 = 6.0;
pub const STRIP_H: f32 = 48.0;
/// A partial's bar: its width and corner, and its shortest height.
pub const BAR_W: f32 = 3.0;
const BAR_MIN_H: f32 = 1.5;
/// The partials' axis: Hz at the left and right edges, and the floor in dB.
pub const LOW_HZ: f32 = 50.0;
pub const HIGH_HZ: f32 = 12_000.0;
pub const FLOOR_DB: f32 = -54.0;
/// The partials strip's readouts.
pub const PARTIALS: &str = "PARTIALS";
pub const PARTIALS_RANGE: &str = "50 Hz … 12 kHz · 0 … −54 dB";

/// What a strike well draws.
pub(crate) struct StrikeWell<'a> {
    /// The readouts: what is drawn (left), the note and the window (right).
    pub readout: &'a str,
    pub right: &'a str,
    /// The window in whole seconds (the time axis), the render's spans across it and its peak.
    pub window_s: usize,
    pub columns: &'a [[f32; 2]],
    pub peak: f32,
    /// The partials: frequency (Hz) and level (dB under the strongest).
    pub partials: &'a [[f32; 2]],
    pub help: crate::help::Id,
}

/// The well's height.
pub fn height() -> f32 {
    let p = display_well::PADDING;
    p + display_well::READOUT_H + GAP + PLOT_H + TICK_GAP + TICKS_H + GAP + 1.0 + GAP + display_well::READOUT_H + GAP + STRIP_H + p
}

/// x of `hz` on the partials' axis (0..1, clamped).
pub fn partial_x(hz: f32) -> f32 {
    ((hz.max(LOW_HZ) / LOW_HZ).ln() / (HIGH_HZ / LOW_HZ).ln()).clamp(0.0, 1.0)
}

/// A partial's bar height in a strip `h` tall: its level's share of the range down to the floor.
pub fn bar_height(db: f32, h: f32) -> f32 {
    (h * (1.0 + db.clamp(FLOOR_DB, 0.0) / -FLOOR_DB)).max(BAR_MIN_H)
}

/// The outline at `n` pixel columns from the render's spans: each pixel's minimum and maximum over
/// the spans that fall in it.
/// Downsampling assigns each span to one column. When there are more columns than spans, columns repeat spans.
pub fn pixel_columns(spans: &[[f32; 2]], n: usize) -> Vec<[f32; 2]> {
    if spans.is_empty() || n == 0 {
        return Vec::new();
    }
    (0..n)
        .map(|i| {
            let (a, b) = (i * spans.len() / n, ((i + 1) * spans.len() / n).max(i * spans.len() / n + 1).min(spans.len()));
            spans[a.min(spans.len() - 1)..b].iter().fold([f32::MAX, f32::MIN], |[lo, hi], s| [lo.min(s[0]), hi.max(s[1])])
        })
        .collect()
}

/// The seconds under the plot: `0`, `1 s`, ... up to the window.
pub fn tick_labels(window_s: usize) -> Vec<String> {
    (0..=window_s).map(|s| if s == 0 { "0".to_string() } else { format!("{s} s") }).collect()
}

/// Draws the well into `rect` and records it.
pub(crate) fn show(ui: &mut Ui, id: egui::Id, rect: Rect, s: &StrikeWell, out: &mut InstrumentLayout) {
    let t = &TOKENS;
    let mut c = child(ui, rect);
    let well = display_well::show(&mut c, id, rect.size(), &display_well::Well::default());
    crate::help::hover(ui, &well.response, s.help);
    out.wells.push(WellRecord { name: "strike".into(), well: well.layout });
    let p = ui.painter().clone();
    let inner = rect.shrink(display_well::PADDING);
    let ro_y = inner.min.y + display_well::READOUT_H / 2.0;
    widgets::role_text(&p, &tokens::READOUT_DISPLAY, s.readout, t.text_faint, Align2::LEFT_CENTER, pos2(inner.min.x, ro_y));
    widgets::role_text(&p, &tokens::READOUT_DISPLAY, s.right, t.text_faint, Align2::RIGHT_CENTER, pos2(inner.max.x, ro_y));
    let plot = Rect::from_min_max(
        pos2(inner.min.x, inner.min.y + display_well::READOUT_H + GAP),
        pos2(inner.max.x, inner.min.y + display_well::READOUT_H + GAP + PLOT_H),
    );
    // The midline and a line at each whole second inside the window.
    let mid = plot.center().y;
    p.line_segment([pos2(plot.min.x, mid), pos2(plot.max.x, mid)], Stroke::new(1.0, t.line_inset));
    let window = s.window_s.max(1);
    for sec in 1..window {
        let x = plot.min.x + plot.width() * sec as f32 / window as f32;
        p.line_segment([pos2(x, plot.min.y), pos2(x, plot.max.y)], Stroke::new(1.0, t.grid));
    }
    // The outline.
    let cols = pixel_columns(s.columns, plot.width().floor().max(1.0) as usize);
    let scale = if s.peak > 0.0 { plot.height() / 2.0 / s.peak } else { 0.0 };
    let y = |v: f32| if v.is_finite() { (mid - v * scale).clamp(plot.min.y, plot.max.y) } else { mid };
    let dx = plot.width() / cols.len().max(1) as f32;
    let upper: Vec<Pos2> = cols.iter().enumerate().map(|(i, c)| pos2(plot.min.x + (i as f32 + 0.5) * dx, y(c[1]))).collect();
    let lower: Vec<Pos2> = cols.iter().enumerate().map(|(i, c)| pos2(plot.min.x + (i as f32 + 0.5) * dx, y(c[0]))).collect();
    let fill = t.signal.gamma_multiply(alpha::SCOPE_FILL);
    let mut mesh = Mesh::default();
    for i in 1..upper.len() {
        let base = mesh.vertices.len() as u32;
        for v in [upper[i - 1], upper[i], lower[i], lower[i - 1]] {
            mesh.colored_vertex(v, fill);
        }
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    p.add(Shape::mesh(mesh));
    let (top, bottom) = (upper.iter().map(|q| q.y).fold(mid, f32::min), lower.iter().map(|q| q.y).fold(mid, f32::max));
    let drawn = upper.len();
    p.add(Shape::line(upper, Stroke::new(1.5, t.signal)));
    p.add(Shape::line(lower, Stroke::new(1.5, t.signal)));
    // The seconds.
    let mut ticks = Vec::new();
    for (sec, label) in tick_labels(window).into_iter().enumerate() {
        let x = plot.min.x + plot.width() * sec as f32 / window as f32;
        let anchor = if sec == 0 {
            Align2::LEFT_TOP
        } else if sec == window {
            Align2::RIGHT_TOP
        } else {
            Align2::CENTER_TOP
        };
        let r = widgets::role_text(&p, &tokens::READOUT_AXIS, &label, t.text_faint, anchor, pos2(x, plot.max.y + TICK_GAP));
        ticks.push((label, r4(r)));
    }
    // The partials strip.
    let sep = plot.max.y + TICK_GAP + TICKS_H + GAP;
    p.line_segment([pos2(inner.min.x, sep), pos2(inner.max.x, sep)], Stroke::new(1.0, t.grid));
    let pro = sep + 1.0 + GAP + display_well::READOUT_H / 2.0;
    widgets::role_text(&p, &tokens::READOUT_DISPLAY, PARTIALS, t.text_faint, Align2::LEFT_CENTER, pos2(inner.min.x, pro));
    widgets::role_text(&p, &tokens::READOUT_DISPLAY, PARTIALS_RANGE, t.text_faint, Align2::RIGHT_CENTER, pos2(inner.max.x, pro));
    let strip = Rect::from_min_max(pos2(inner.min.x, sep + 1.0 + GAP + display_well::READOUT_H + GAP), pos2(inner.max.x, inner.max.y));
    let ink = t.signal.gamma_multiply(alpha::PARTIAL_BAR);
    let mut bars = Vec::new();
    for [hz, db] in s.partials {
        let x = strip.min.x + BAR_W / 2.0 + (strip.width() - BAR_W) * partial_x(*hz);
        let h = bar_height(*db, strip.height());
        let r = Rect::from_min_max(pos2(x - BAR_W / 2.0, strip.max.y - h), pos2(x + BAR_W / 2.0, strip.max.y));
        p.rect_filled(r, BAR_W / 2.0, ink);
        bars.push(r4(r));
    }
    out.strike = Some(StrikeLayout {
        well: r4(rect),
        plot: r4(plot),
        strip: r4(strip),
        readout: s.readout.to_string(),
        right: s.right.to_string(),
        columns: drawn,
        outline: [top, bottom],
        ticks,
        bars,
    });
}
