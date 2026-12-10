//! The Voice panel's two display wells (#778, README: Display well), drawn from the parameters
//! through the voice's own formulas (`transit_dsp::plugins::modal_voice::display`), never from a
//! playing voice: the key is always C3 with the matrix's sources at rest.
//!
//! - **Exciter well** (`EXCITE`, the FM Pair's `ENVELOPE`): the gate envelope for one note held
//!   for two seconds, over a four-second window (the key down at a quarter second; dashed `grid`
//!   lines and `key ↓`/`key ↑` under the plot). The curve is the envelope's own value per
//!   control block, the highest in each pixel column, from 0 to 1, in `signal` over the curve fill;
//!   it is drawn in `ink.ghost` without a fill while neither the bow nor the blow sounds (the
//!   envelope then moves nothing). The strike is a 3 px `signal` bar at the key down as tall as
//!   Strike's level, with a dot on top. The readouts: the contour and the hold on top, the strike,
//!   bow and blow levels below (the FM Pair: what its envelope opens).
//! - **Modes well** (`MODES`, `PARTIALS`, `STRINGS`): frequency ratios to the key on a log axis
//!   (1× to 64×; Chord Strings from 0.5×, its octave string) with a `grid` line and a label at
//!   each octave. Modal: one 2 px `signal` bar per sounding mode, its height the mode's weight at
//!   the pickup (Position's comb) times how long it rings relative to the first mode, under a dashed
//!   `ink.ghost` line of that relative ring time (Brightness and Geometry); a route to Brightness
//!   adds a `mod` band between that line now and at the route's reach. The heights are drawn
//!   quantities, not a measured spectral amplitude or a band-pass's peak gain. String: a bar per
//!   partial where the string's loop places it (`display::string_partials`: a stiff string's
//!   partials stretched off the whole harmonics), with idealized pickup-comb weights at that place;
//!   these are not measured partial levels (the readout names the string's dispersion). Chord
//!   Strings: each of the five strings' partials where its loop places them (its curved bridge
//!   lifting the lowest a little), with idealized pickup-comb weights; these are not measured
//!   partial levels (each string at its place in the chord, the readout naming it).
//! - **Filter well** (the FM Pair): its first filter's response at the knobs from 20 Hz to the
//!   voice's 16 kHz Nyquist, -48 to +12 dB with the 0 dB line dashed, the cutoff as a hollow point
//!   on the curve, and the envelope's sweep (from closed to its peak) as a `mod` band between the
//!   two responses.

use crate::theme::TOKENS;
use crate::tokens::{self, alpha, radius};
use crate::widgets::{self, display_well, r4};
use egui::{Align2, Mesh, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use transit_dsp::plugins::modal_voice::display;

/// The top readout row, the axis row under the plot, the readout row under that, and the gaps.
const TOP_H: f32 = display_well::READOUT_H;
const AXIS_H: f32 = 12.0;
const BOTTOM_H: f32 = 12.0;
const GAP: f32 = 4.0;
/// The exciter well's width.
pub const EXCITE_W: f32 = 236.0;
/// The exciter well's time axis: the window, the key down and up, seconds.
pub const WINDOW_S: f32 = 4.0;
pub const KEY_DOWN_S: f32 = 0.25;
pub const HELD_S: f32 = 2.0;
/// The modes well's axis: the highest ratio, and the lowest (Chord Strings' octave string below).
pub const RATIO_HIGH: f32 = 64.0;
/// The filter well's range: Hz at the edges, dB at the bottom and top.
pub const FILTER_HZ: [f32; 2] = [20.0, 16_000.0];
pub const FILTER_DB: [f32; 2] = [-48.0, 12.0];
/// The partial bars' stroke and shortest height.
const BAR_W: f32 = 2.0;
const BAR_MIN_H: f32 = 1.5;
/// The strike bar's stroke and its dot.
const STRIKE_W: f32 = 3.0;
const STRIKE_DOT: f32 = 3.5;

/// The exciter well as last drawn.
#[derive(Debug, Clone, Default)]
pub struct ExciteRecord {
    pub well: [f32; 4],
    pub plot: [f32; 4],
    /// The readouts (top left, top right, bottom left, bottom right) and their rects.
    pub readouts: Vec<(String, [f32; 4])>,
    /// The axis labels under the plot.
    pub axis: Vec<(String, [f32; 4])>,
    /// The curve's columns (the envelope's value 0..1 per pixel column) and whether it is drawn in
    /// `signal` (the envelope moves something) or `ink.ghost`.
    pub curve: Vec<f32>,
    pub live: bool,
    /// The strike bar from the baseline to its top (`None` on the FM Pair).
    pub strike: Option<[f32; 4]>,
}

/// The modes or filter well as last drawn.
#[derive(Debug, Clone, Default)]
pub struct SpectrumRecord {
    pub well: [f32; 4],
    pub plot: [f32; 4],
    pub readouts: Vec<(String, [f32; 4])>,
    pub axis: Vec<(String, [f32; 4])>,
    /// The bars: each one's x (0..1 of the plot) and height (0..1).
    pub bars: Vec<[f32; 2]>,
    /// The ghost line's points (normalized; the Modal model's relative ring times).
    pub ghost: Vec<[f32; 2]>,
    /// The filter's response (normalized points; the FM Pair).
    pub curve: Vec<[f32; 2]>,
    /// The cutoff point (normalized; the FM Pair).
    pub point: Option<[f32; 2]>,
    /// The modulation band's bounds when drawn.
    pub band: Option<[f32; 4]>,
}

/// The well's frame and its inner rect (inside the padding).
fn frame(ui: &Ui, rect: Rect) -> Rect {
    let t = &TOKENS;
    ui.painter().rect(rect, radius::DISPLAY, t.surface_inset, Stroke::new(1.0, t.line_inset), StrokeKind::Inside);
    rect.shrink(display_well::PADDING)
}

/// A readout row: `left` and `right` in `role` across `row` (inside the padding), clipped to the
/// well inside its border.
fn readouts(ui: &Ui, inner: Rect, row: Rect, role: &tokens::TypeRole, left: &str, right: &str, out: &mut Vec<(String, [f32; 4])>) {
    let well = inner.expand(display_well::PADDING - 1.0);
    let clip = ui.painter().with_clip_rect(well.intersect(ui.painter().clip_rect()));
    for (text, anchor, at) in [(left, Align2::LEFT_CENTER, row.left_center()), (right, Align2::RIGHT_CENTER, row.right_center())] {
        if text.is_empty() {
            continue;
        }
        let r = widgets::role_text(&clip, role, text, role.color(), anchor, at);
        out.push((text.to_string(), r4(r)));
    }
}

/// An axis label centered at `x` under the plot (the first left-aligned, the last right-aligned
/// when they would leave the plot).
fn axis_label(ui: &Ui, inner: Rect, row: Rect, text: &str, x: f32, out: &mut Vec<(String, [f32; 4])>) {
    let p = ui.painter().with_clip_rect(inner.expand(display_well::PADDING - 1.0).intersect(ui.painter().clip_rect()));
    let w = widgets::role_size(&p, &tokens::READOUT_AXIS, text).x;
    let left = (x - w / 2.0).clamp(row.min.x, row.max.x - w);
    let r = widgets::role_text(&p, &tokens::READOUT_AXIS, text, tokens::READOUT_AXIS.color(), Align2::LEFT_CENTER, pos2(left, row.center().y));
    out.push((text.to_string(), r4(r)));
}

/// What the exciter well draws.
pub struct Excite<'a> {
    pub top: [&'a str; 2],
    pub bottom: [&'a str; 2],
    /// The envelope's value per control block from the window's start (the key down at
    /// [`KEY_DOWN_S`]).
    pub blocks: &'a [f32],
    pub live: bool,
    /// The strike's level (0..1; `None` on the FM Pair).
    pub strike: Option<f32>,
}

/// The exciter well's plot inside its inner rect.
pub fn excite_plot(inner: Rect) -> Rect {
    Rect::from_min_max(pos2(inner.min.x, inner.min.y + TOP_H + GAP), pos2(inner.max.x, inner.max.y - BOTTOM_H - GAP - AXIS_H))
}

/// The highest value of `blocks` in each of `columns` equal spans (each block in one span).
pub fn column_peaks(blocks: &[f32], columns: usize) -> Vec<f32> {
    let n = blocks.len();
    (0..columns)
        .map(|c| {
            let a = c * n / columns.max(1);
            let b = ((c + 1) * n / columns.max(1)).max(a + 1).min(n);
            if a >= n { 0.0 } else { blocks[a..b].iter().copied().fold(0.0, f32::max) }
        })
        .collect()
}

/// Draws the exciter well in `rect`.
pub fn excite(ui: &mut Ui, rect: Rect, w: &Excite, help: crate::help::Id, id: egui::Id) -> ExciteRecord {
    let t = &TOKENS;
    let inner = frame(ui, rect);
    let plot = excite_plot(inner);
    let mut rec = ExciteRecord { well: r4(rect), plot: r4(plot), live: w.live, ..Default::default() };
    readouts(ui, inner, Rect::from_min_size(inner.min, vec2(inner.width(), TOP_H)), &tokens::READOUT_DISPLAY, w.top[0], w.top[1], &mut rec.readouts);
    let bottom = Rect::from_min_max(pos2(inner.min.x, inner.max.y - BOTTOM_H), inner.max);
    readouts(ui, inner, bottom, &tokens::READOUT_AXIS, w.bottom[0], w.bottom[1], &mut rec.readouts);
    let p = ui.painter().with_clip_rect(rect.intersect(ui.painter().clip_rect()));
    p.line_segment([plot.left_bottom(), plot.right_bottom()], Stroke::new(1.0, t.line_inset));
    let x_of = |s: f32| plot.min.x + plot.width() * (s / WINDOW_S);
    let axis_row = Rect::from_min_size(pos2(inner.min.x, plot.max.y), vec2(inner.width(), AXIS_H));
    for (s, label) in [(KEY_DOWN_S, "key ↓"), (KEY_DOWN_S + HELD_S, "key ↑")] {
        let x = x_of(s);
        p.extend(Shape::dashed_line(&[pos2(x, plot.min.y), pos2(x, plot.max.y)], Stroke::new(1.0, t.grid), 3.0, 3.0));
        let r = widgets::role_text(
            &p,
            &tokens::READOUT_AXIS,
            label,
            tokens::READOUT_AXIS.color(),
            Align2::LEFT_CENTER,
            pos2(x + 3.0, axis_row.center().y),
        );
        rec.axis.push((label.to_string(), r4(r)));
    }
    // The curve: the envelope from the key down, zero before it.
    let columns = plot.width().max(2.0) as usize;
    let lead = (KEY_DOWN_S / WINDOW_S * columns as f32).round() as usize;
    let mut curve = vec![0.0; lead.min(columns)];
    curve.extend(column_peaks(w.blocks, columns - curve.len()));
    let pts: Vec<Pos2> =
        curve.iter().enumerate().map(|(i, v)| pos2(plot.min.x + i as f32 + 0.5, plot.max.y - v.clamp(0.0, 1.0) * plot.height())).collect();
    let ink = if w.live { t.signal } else { t.ink_ghost };
    if w.live {
        let fill = t.signal.gamma_multiply(alpha::CURVE_FILL);
        let mut mesh = Mesh::default();
        for pair in pts.windows(2) {
            let base = mesh.vertices.len() as u32;
            for v in [pair[0], pair[1], pos2(pair[1].x, plot.max.y), pos2(pair[0].x, plot.max.y)] {
                mesh.colored_vertex(v, fill);
            }
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base, base + 2, base + 3);
        }
        p.add(Shape::mesh(mesh));
    }
    p.add(Shape::line(pts, Stroke::new(display_well::CURVE_STROKE, ink)));
    rec.curve = curve;
    if let Some(level) = w.strike {
        let x = x_of(KEY_DOWN_S);
        let top = plot.max.y - level.clamp(0.0, 1.0) * plot.height();
        p.line_segment([pos2(x, plot.max.y), pos2(x, top)], Stroke::new(STRIKE_W, t.signal));
        p.circle_filled(pos2(x, top), STRIKE_DOT, t.signal);
        rec.strike = Some([x - STRIKE_W / 2.0, top, x + STRIKE_W / 2.0, plot.max.y]);
    }
    let resp = ui.interact(rect, id, egui::Sense::hover());
    crate::help::hover(ui, &resp, help);
    rec
}

/// What the modes well draws.
pub struct Spectrum<'a> {
    pub top: [&'a str; 2],
    /// The lowest ratio on the axis (1, or 0.5 for Chord Strings).
    pub low: f32,
    /// Each bar: its ratio and height (0..1).
    pub bars: &'a [[f32; 2]],
    /// The ghost line (ratio, 0..1), and the band's other edge at the same ratios.
    pub ghost: &'a [[f32; 2]],
    pub reach: Option<&'a [[f32; 2]]>,
}

/// The modes or filter well's plot inside its inner rect.
pub fn spectrum_plot(inner: Rect) -> Rect {
    Rect::from_min_max(pos2(inner.min.x, inner.min.y + TOP_H + GAP), pos2(inner.max.x, inner.max.y - AXIS_H))
}

/// The x (0..1) of `ratio` on the modes axis from `low` to [`RATIO_HIGH`].
pub fn ratio_x(ratio: f32, low: f32) -> f32 {
    ((ratio.max(1e-6).log2() - low.log2()) / (RATIO_HIGH.log2() - low.log2())).clamp(0.0, 1.0)
}

/// Fills between two polylines (normalized, the same x positions) in the modulation band's ink.
fn band(p: &egui::Painter, plot: Rect, a: &[[f32; 2]], b: &[[f32; 2]]) -> Option<[f32; 4]> {
    if a.len() < 2 || a.len() != b.len() {
        return None;
    }
    let ink = TOKENS.modulation.gamma_multiply(alpha::MOD_BAND);
    let (a, b): (Vec<Pos2>, Vec<Pos2>) =
        (a.iter().map(|n| display_well::to_screen(plot, *n)).collect(), b.iter().map(|n| display_well::to_screen(plot, *n)).collect());
    let mut mesh = Mesh::default();
    for i in 0..a.len() - 1 {
        let base = mesh.vertices.len() as u32;
        for v in [a[i], a[i + 1], b[i + 1], b[i]] {
            mesh.colored_vertex(v, ink);
        }
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    let bounds = mesh.calc_bounds();
    p.add(Shape::mesh(mesh));
    Some(r4(bounds))
}

/// Draws the modes well in `rect`.
pub fn spectrum(ui: &mut Ui, rect: Rect, w: &Spectrum, help: crate::help::Id, id: egui::Id) -> SpectrumRecord {
    let t = &TOKENS;
    let inner = frame(ui, rect);
    let plot = spectrum_plot(inner);
    let mut rec = SpectrumRecord { well: r4(rect), plot: r4(plot), ..Default::default() };
    readouts(ui, inner, Rect::from_min_size(inner.min, vec2(inner.width(), TOP_H)), &tokens::READOUT_DISPLAY, w.top[0], w.top[1], &mut rec.readouts);
    let p = ui.painter().with_clip_rect(rect.intersect(ui.painter().clip_rect()));
    let axis_row = Rect::from_min_size(pos2(inner.min.x, plot.max.y), vec2(inner.width(), AXIS_H));
    let mut ratio = w.low;
    while ratio <= RATIO_HIGH + 0.01 {
        let x = plot.min.x + plot.width() * ratio_x(ratio, w.low);
        p.line_segment([pos2(x, plot.min.y), pos2(x, plot.max.y)], Stroke::new(1.0, t.grid));
        let label = if ratio < 1.0 { format!("{ratio}×") } else { format!("{}×", ratio as u32) };
        axis_label(ui, inner, axis_row, &label, x, &mut rec.axis);
        ratio *= 2.0;
    }
    p.line_segment([plot.left_bottom(), plot.right_bottom()], Stroke::new(1.0, t.line_inset));
    let norm = |pts: &[[f32; 2]]| pts.iter().map(|[r, h]| [ratio_x(*r, w.low), h.clamp(0.0, 1.0)]).collect::<Vec<_>>();
    rec.ghost = norm(w.ghost);
    if let Some(reach) = w.reach {
        rec.band = band(&p, plot, &rec.ghost, &norm(reach));
    }
    if rec.ghost.len() >= 2 {
        let pts: Vec<Pos2> = rec.ghost.iter().map(|n| display_well::to_screen(plot, *n)).collect();
        p.extend(Shape::dashed_line(&pts, Stroke::new(1.5, t.ink_ghost), 3.0, 3.0));
    }
    for [r, h] in w.bars {
        let x = plot.min.x + plot.width() * ratio_x(*r, w.low);
        let top = plot.max.y - (h.clamp(0.0, 1.0) * plot.height()).max(BAR_MIN_H);
        p.line_segment([pos2(x, plot.max.y), pos2(x, top)], Stroke::new(BAR_W, t.signal));
        rec.bars.push([ratio_x(*r, w.low), h.clamp(0.0, 1.0)]);
    }
    let resp = ui.interact(rect, id, egui::Sense::hover());
    crate::help::hover(ui, &resp, help);
    rec
}

/// The x (0..1) of `hz` on the filter well's log axis.
pub fn hz_x(hz: f32) -> f32 {
    ((hz.max(1.0).log10() - FILTER_HZ[0].log10()) / (FILTER_HZ[1].log10() - FILTER_HZ[0].log10())).clamp(0.0, 1.0)
}

/// The y (0..1) of `db` on the filter well.
pub fn db_y(db: f32) -> f32 {
    ((db - FILTER_DB[0]) / (FILTER_DB[1] - FILTER_DB[0])).clamp(0.0, 1.0)
}

/// The response's points across the filter well's axis (normalized).
pub fn response_points(f: &display::FmFilter, n: usize) -> Vec<[f32; 2]> {
    (0..n)
        .map(|i| {
            let x = i as f32 / (n - 1) as f32;
            let hz = FILTER_HZ[0] * (FILTER_HZ[1] / FILTER_HZ[0]).powf(x);
            let fnorm = (hz / voice_rate()).min(0.4999);
            [x, db_y(f.response_db(fnorm))]
        })
        .collect()
}

/// The voice's rate (32 kHz).
fn voice_rate() -> f32 {
    transit_dsp::plugins::modal_voice::ENGINE_RATE as f32
}

/// Draws the FM Pair's filter well in `rect`: the response at the knobs (`filter`), the envelope's
/// peak (`open`) as the band's other edge.
pub fn filter(
    ui: &mut Ui,
    rect: Rect,
    top: [&str; 2],
    filter: &display::FmFilter,
    open: &display::FmFilter,
    help: crate::help::Id,
    id: egui::Id,
) -> SpectrumRecord {
    let t = &TOKENS;
    let inner = frame(ui, rect);
    let plot = spectrum_plot(inner);
    let mut rec = SpectrumRecord { well: r4(rect), plot: r4(plot), ..Default::default() };
    readouts(ui, inner, Rect::from_min_size(inner.min, vec2(inner.width(), TOP_H)), &tokens::READOUT_DISPLAY, top[0], top[1], &mut rec.readouts);
    let p = ui.painter().with_clip_rect(rect.intersect(ui.painter().clip_rect()));
    let axis_row = Rect::from_min_size(pos2(inner.min.x, plot.max.y), vec2(inner.width(), AXIS_H));
    // The right edge is the voice's 16 kHz: too close to 10k for a label of its own.
    for (hz, label) in [(20.0, "20"), (100.0, "100"), (1000.0, "1k"), (10_000.0, "10k")] {
        let x = plot.min.x + plot.width() * hz_x(hz);
        p.line_segment([pos2(x, plot.min.y), pos2(x, plot.max.y)], Stroke::new(1.0, t.grid));
        axis_label(ui, inner, axis_row, label, x, &mut rec.axis);
    }
    let zero = plot.max.y - db_y(0.0) * plot.height();
    p.extend(Shape::dashed_line(&[pos2(plot.min.x, zero), pos2(plot.max.x, zero)], Stroke::new(1.0, t.line), 3.0, 3.0));
    let n = (plot.width() as usize).clamp(32, 400);
    rec.curve = response_points(filter, n);
    rec.band = band(&p, plot, &rec.curve, &response_points(open, n));
    let pts: Vec<Pos2> = rec.curve.iter().map(|n| display_well::to_screen(plot, *n)).collect();
    p.add(Shape::line(pts, Stroke::new(display_well::CURVE_STROKE, t.signal)));
    let fc = (filter.cutoff * voice_rate()).min(FILTER_HZ[1]);
    let point = [hz_x(fc), db_y(filter.response_db((fc / voice_rate()).min(0.4999)))];
    p.circle(display_well::to_screen(plot, point), display_well::POINT_R, t.surface_inset, Stroke::new(display_well::POINT_STROKE, t.text));
    rec.point = Some(point);
    let resp = ui.interact(rect, id, egui::Sense::hover());
    crate::help::hover(ui, &resp, help);
    rec
}
