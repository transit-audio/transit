//! The Cloud panel's three displays (README, Display well; #778), each drawn from the parameters
//! through the synth's own rules (`transit_dsp::plugins::texture_synth::view`), never from the
//! played notes:
//!
//! - **Wave well:** one cycle of the wave the grains read at Time (`signal`, 2 px, over the
//!   `alpha.curveFill` fill to the midline), the waves at the two ends of the grains' random range
//!   as `ink.ghost` traces, plus or minus full scale at the plot's edges. Under it the wave strip:
//!   the bank's 16 waves in a row, Time's place as a `signal` line, the grains' range as a `mod`
//!   band at `alpha.modBand` (the random spread band), a route to Time as a dashed `mod` trail.
//!   Readouts: `WAVE · BANK 3 · 7.0 / 16` and `grains read waves 5.2–9.7`. On the line between two
//!   banks it draws the lower one (what a fresh instance plays) and names both.
//! - **Grain lane:** the grains a held key starts over two seconds (a regular stream exactly; a
//!   random one as one draw of the synth's own trigger generator), each grain its rendered
//!   envelope at the equal-power height of the grains already sounding (1 / √(n + 1)), the first
//!   in `signal` with its fill, the rest in `ink.ghost`; seconds under it in `readout.axis`. With
//!   Latch on the axis counts notes: a tick per note and a bar on each note that starts a grain.
//!   With Freeze on, a dashed `signal` line (at one second in the free stream, halfway across the
//!   note axis with Latch on): after it no grain starts. In the free stream the grains sounding at
//!   the line hold their level (dashed); with Latch on only the line and the bars before it are
//!   drawn, because note spacing is unknown.
//! - **Envelope well:** one grain's envelope over its whole length, as the synth renders it;
//!   readouts `GRAIN · 949 ms` and Shape's share.
//!
//! The envelope, the lane's onsets and its heights are computed when Size, Shape, Density or Latch
//! change and kept per editor ([`cloud`]).

use super::text;
use crate::theme::TOKENS;
use crate::tokens::{self, alpha, radius};
use crate::widgets::{self, display_well, r4};
use egui::{Align2, Color32, Mesh, Pos2, Rect, Shape, Stroke, StrokeKind, pos2};
use std::sync::Arc;
use transit_dsp::plugins::texture_synth::view::{self, Stream};

/// The wave well's height, its strip's height and the gap above the strip.
pub const WAVE_H: f32 = 216.0;
pub const STRIP_H: f32 = 34.0;
const GAP: f32 = 6.0;
/// The grain lane's height and its axis row.
pub const LANE_H: f32 = 196.0;
const AXIS_H: f32 = 12.0;
/// The lane's span, seconds, and where Freeze is drawn.
pub const LANE_SECONDS: f32 = 2.0;
const FREEZE_AT: f32 = 1.0;
/// The notes a latched lane shows and their spacing for the trigger generator (frames).
pub const LANE_NOTES: usize = 16;
const NOTE_SPACING: usize = 4800;
/// Columns of the kept envelope, and points per grain in the lane.
pub const ENV_COLS: usize = 512;
const LANE_POINTS: usize = 64;
/// The random spread band's dashed edge: `mod` at this share (README, Random spread band).
pub const RANDOM_EDGE: f32 = 0.55;
/// Points of the main cycle and of each wave in the strip.
pub const CYCLE_POINTS: usize = 256;
const STRIP_POINTS: usize = 48;

/// The wave well as last drawn.
#[derive(Debug, Clone, Default)]
pub struct WaveRecord {
    pub well: [f32; 4],
    pub plot: [f32; 4],
    pub strip: [f32; 4],
    pub readout: String,
    pub right: String,
    /// The bank drawn (0-based).
    pub bank: usize,
    /// The main cycle's points and its highest and lowest screen y.
    pub points: usize,
    pub trace_y: [f32; 2],
    /// The ghost traces drawn (0, or 2 for a random range).
    pub ghosts: usize,
    /// The strip's wave cells.
    pub cells: Vec<[f32; 4]>,
    /// Time's line, the random band and the route trail in the strip (screen x).
    pub time_x: f32,
    pub band: Option<[f32; 2]>,
    pub trail: Option<[f32; 2]>,
}

/// The grain lane as last drawn.
#[derive(Debug, Clone, Default)]
pub struct LaneRecord {
    pub well: [f32; 4],
    pub plot: [f32; 4],
    pub readout: String,
    pub right: String,
    /// The latched lane's axis line (empty for a stream).
    pub axis: String,
    /// Each grain or note bar drawn: its left and right x, its top y and its height share.
    pub grains: Vec<[f32; 4]>,
    /// The freeze line's x (`None` unless Freeze is on), and the held levels drawn after it.
    pub freeze_x: Option<f32>,
    pub held: usize,
    /// The labels under the plot and where they sit.
    pub ticks: Vec<(String, [f32; 4])>,
}

/// The envelope well as last drawn.
#[derive(Debug, Clone, Default)]
pub struct EnvelopeRecord {
    pub well: [f32; 4],
    pub plot: [f32; 4],
    pub readout: String,
    pub right: String,
    /// The curve's points and its highest screen y.
    pub points: usize,
    pub top_y: f32,
}

/// What the displays compute from Size, Shape, Density and Latch.
#[derive(Debug, Clone, PartialEq)]
pub struct Cloud {
    key: [u32; 4],
    /// How long a grain sounds, seconds.
    pub seconds: f32,
    /// One grain's envelope in [`ENV_COLS`] columns.
    pub envelope: Vec<f32>,
    /// A free stream: each grain's start (seconds) and height share; latched: each note (0-based)
    /// that starts a grain, height 1.
    pub grains: Vec<(f32, f32)>,
}

/// The equal-power height of each grain: 1 / √(n + 1) for the n earlier grains still sounding at
/// its start (at most the synth's 32 minus one).
pub fn heights(starts: &[f32], seconds: f32) -> Vec<f32> {
    starts
        .iter()
        .enumerate()
        .map(|(k, s)| {
            let n = starts[..k].iter().filter(|e| *e + seconds > *s).count().min(view::GRAINS - 1);
            1.0 / ((n + 1) as f32).sqrt()
        })
        .collect()
}

/// Computes the displays' data.
pub fn compute(size: f32, shape: f32, density: f32, latched: bool) -> Cloud {
    let mut envelope = vec![0.0; ENV_COLS];
    let seconds = view::envelope(size / 100.0, shape / 100.0, &mut envelope);
    let mut frames = Vec::new();
    let grains = if latched {
        view::latched_notes(density / 100.0, LANE_NOTES, NOTE_SPACING, &mut frames);
        frames.iter().map(|n| (*n as f32, 1.0)).collect()
    } else {
        view::held_onsets(density / 100.0, (LANE_SECONDS * view::RATE) as usize, &mut frames);
        let starts: Vec<f32> = frames.iter().map(|f| *f as f32 / view::RATE).collect();
        let h = heights(&starts, seconds);
        starts.into_iter().zip(h).collect()
    };
    Cloud { key: key(size, shape, density, latched), seconds, envelope, grains }
}

fn key(size: f32, shape: f32, density: f32, latched: bool) -> [u32; 4] {
    [size.to_bits(), shape.to_bits(), density.to_bits(), u32::from(latched)]
}

/// Where editor `uid`'s displays' data is kept.
fn cloud_id(uid: u64) -> egui::Id {
    egui::Id::new(("texture_synth_cloud", uid))
}

/// Drops editor `uid`'s kept data (its window closed).
pub(crate) fn forget(ctx: &egui::Context, uid: u64) {
    ctx.data_mut(|d| d.remove::<Arc<Cloud>>(cloud_id(uid)));
}

/// Whether editor `uid` has kept data.
#[cfg(test)]
pub(crate) fn kept(ctx: &egui::Context, uid: u64) -> bool {
    ctx.data(|d| d.get_temp::<Arc<Cloud>>(cloud_id(uid))).is_some()
}

/// The displays' data for editor `uid` at these values: kept from the last frame while they do not
/// change.
pub(crate) fn cloud(ctx: &egui::Context, uid: u64, size: f32, shape: f32, density: f32, latched: bool) -> Arc<Cloud> {
    let id = cloud_id(uid);
    let k = key(size, shape, density, latched);
    if let Some(c) = ctx.data(|d| d.get_temp::<Arc<Cloud>>(id)).filter(|c| c.key == k) {
        return c;
    }
    let c = Arc::new(compute(size, shape, density, latched));
    ctx.data_mut(|d| d.insert_temp(id, c.clone()));
    c
}

/// A well's frame and readouts; returns the area inside its padding under the readout row.
fn frame(p: &egui::Painter, rect: Rect, left: &str, right: &str) -> Rect {
    let t = &TOKENS;
    p.rect(rect, radius::DISPLAY, t.surface_inset, Stroke::new(1.0, t.line_inset), StrokeKind::Inside);
    let inner = rect.shrink(display_well::PADDING);
    let y = inner.min.y + display_well::READOUT_H / 2.0;
    // The readouts clip at the well's edge (a right-aligned glyph may reach a fraction past its box).
    let clip = p.with_clip_rect(rect.shrink(1.0).intersect(p.clip_rect()));
    widgets::role_text(&clip, &tokens::READOUT_DISPLAY, left, t.text_faint, Align2::LEFT_CENTER, pos2(inner.min.x, y));
    widgets::role_text(&clip, &tokens::READOUT_DISPLAY, right, t.text_faint, Align2::RIGHT_CENTER, pos2(inner.max.x, y));
    Rect::from_min_max(pos2(inner.min.x, inner.min.y + display_well::READOUT_H + GAP), inner.max)
}

/// A filled curve: the area between `points` and the baseline `base` in `fill`.
fn fill_to(p: &egui::Painter, points: &[Pos2], base: f32, fill: Color32) {
    let mut mesh = Mesh::default();
    for w in points.windows(2) {
        let b = mesh.vertices.len() as u32;
        for v in [w[0], w[1], pos2(w[1].x, base), pos2(w[0].x, base)] {
            mesh.colored_vertex(v, fill);
        }
        mesh.add_triangle(b, b + 1, b + 2);
        mesh.add_triangle(b, b + 2, b + 3);
    }
    p.add(Shape::mesh(mesh));
}

/// What the wave well draws.
pub(crate) struct Wave {
    /// Bank (percent) and the bank drawn (0-based).
    pub bank: f32,
    pub drawn: usize,
    /// Time and its Random (percent), and the route reach on Time (normalized), if any.
    pub time: f32,
    pub random: f32,
    pub route: Option<f32>,
}

/// Draws the wave well into `rect`.
pub(crate) fn wave(p: &egui::Painter, rect: Rect, w: &Wave) -> WaveRecord {
    let t = &TOKENS;
    let readout = text::wave_left(w.bank, w.time);
    let right = text::wave_right(w.time, w.random);
    let area = frame(p, rect, &readout, &right);
    let strip = Rect::from_min_max(pos2(area.min.x, area.max.y - STRIP_H), area.max);
    let plot = Rect::from_min_max(area.min, pos2(area.max.x, strip.min.y - GAP));
    let clip = p.with_clip_rect(plot.intersect(p.clip_rect()));
    let mid = plot.center().y;
    clip.line_segment([pos2(plot.min.x, mid), pos2(plot.max.x, mid)], Stroke::new(1.0, t.line_inset));
    let trace = |position: f32| -> Vec<Pos2> {
        let mut v = [0.0f32; CYCLE_POINTS];
        view::cycle(w.drawn, position, &mut v);
        let dx = plot.width() / (CYCLE_POINTS - 1) as f32;
        v.iter().enumerate().map(|(i, s)| pos2(plot.min.x + i as f32 * dx, mid - s.clamp(-1.0, 1.0) * plot.height() / 2.0)).collect()
    };
    let (lo, hi) = view::spread(w.time / 100.0, w.random / 100.0);
    let base = w.time / 100.0;
    let mut ghosts = 0;
    for end in [lo, hi] {
        if (end - base).abs() > 1e-3 {
            clip.add(Shape::line(trace(end), Stroke::new(1.0, t.ink_ghost)));
            ghosts += 1;
        }
    }
    let main = trace(base);
    fill_to(&clip, &main, mid, t.signal.gamma_multiply(alpha::CURVE_FILL));
    let trace_y = [main.iter().map(|q| q.y).fold(f32::MAX, f32::min), main.iter().map(|q| q.y).fold(f32::MIN, f32::max)];
    let points = main.len();
    clip.add(Shape::line(main, Stroke::new(display_well::CURVE_STROKE, t.signal)));
    // The strip: the bank's waves, Time's place, the grains' range and a route's reach.
    let n = view::WAVES_PER_BANK;
    let cw = strip.width() / n as f32;
    let sclip = p.with_clip_rect(strip.intersect(p.clip_rect()));
    let x_of = |pos: f32| strip.min.x + (pos.clamp(0.0, 1.0) * (n - 1) as f32 + 0.5) * cw;
    let band = (hi - lo > 1e-3).then(|| [x_of(lo), x_of(hi)]);
    if let Some([a, b]) = band {
        let r = Rect::from_min_max(pos2(a, strip.min.y), pos2(b, strip.max.y));
        sclip.rect_filled(r, 0.0, t.modulation.gamma_multiply(alpha::MOD_BAND));
        for x in [a, b] {
            sclip.extend(Shape::dashed_line(
                &[pos2(x, strip.min.y), pos2(x, strip.max.y)],
                Stroke::new(1.0, t.modulation.gamma_multiply(RANDOM_EDGE)),
                2.0,
                2.0,
            ));
        }
    }
    let mut cells = Vec::with_capacity(n);
    for k in 0..n {
        let cell = Rect::from_min_max(pos2(strip.min.x + k as f32 * cw, strip.min.y), pos2(strip.min.x + (k + 1) as f32 * cw, strip.max.y))
            .shrink2(egui::vec2(2.0, 3.0));
        let mut v = [0.0f32; STRIP_POINTS];
        view::cycle(w.drawn, k as f32 / (n - 1) as f32, &mut v);
        let dx = cell.width() / (STRIP_POINTS - 1) as f32;
        let pts: Vec<Pos2> =
            v.iter().enumerate().map(|(i, s)| pos2(cell.min.x + i as f32 * dx, cell.center().y - s.clamp(-1.0, 1.0) * cell.height() / 2.0)).collect();
        sclip.add(Shape::line(pts, Stroke::new(1.0, t.text_faint)));
        cells.push(r4(cell));
    }
    let time_x = x_of(base);
    let trail = w.route.map(|d| {
        let e = x_of(base + d);
        let y = strip.max.y - 2.0;
        sclip.extend(Shape::dashed_line(&[pos2(time_x, y), pos2(e, y)], Stroke::new(2.0, t.modulation), 1.0, 4.0));
        [time_x, e]
    });
    sclip.line_segment([pos2(time_x, strip.min.y), pos2(time_x, strip.max.y)], Stroke::new(2.0, t.signal));
    WaveRecord {
        well: r4(rect),
        plot: r4(plot),
        strip: r4(strip),
        readout,
        right,
        bank: w.drawn,
        points,
        trace_y,
        ghosts,
        cells,
        time_x,
        band,
        trail,
    }
}

/// The envelope's value at `share` (0..1) of the grain's length.
fn env_at(envelope: &[f32], share: f32) -> f32 {
    let i = ((share.clamp(0.0, 1.0) * envelope.len() as f32) as usize).min(envelope.len().saturating_sub(1));
    envelope.get(i).copied().unwrap_or(0.0)
}

/// The envelope in `n` points (each the highest of its columns).
pub fn env_points(envelope: &[f32], n: usize) -> Vec<f32> {
    let len = envelope.len();
    (0..n)
        .map(|i| {
            let (a, b) = (i * len / n, ((i + 1) * len / n).max(i * len / n + 1).min(len));
            envelope.get(a.min(len.saturating_sub(1))..b).map_or(0.0, |s| s.iter().copied().fold(0.0, f32::max))
        })
        .collect()
}

/// Draws the grain lane into `rect`.
pub(crate) fn lane(p: &egui::Painter, rect: Rect, cloud: &Cloud, stream: Stream, latched: bool, frozen: bool) -> LaneRecord {
    let t = &TOKENS;
    let readout = text::lane_left(stream);
    let right = text::lane_right(stream, cloud.seconds, frozen);
    let area = frame(p, rect, &readout, &right);
    let plot = Rect::from_min_max(area.min, pos2(area.max.x, area.max.y - AXIS_H - 4.0));
    let clip = p.with_clip_rect(plot.intersect(p.clip_rect()));
    let base = plot.max.y;
    let h = plot.height();
    let mut grains = Vec::new();
    let mut ticks = Vec::new();
    let freeze_x = frozen.then(|| plot.min.x + plot.width() * FREEZE_AT / LANE_SECONDS);
    let mut held = 0;
    let axis = if latched { text::lane_axis(stream).unwrap_or_default() } else { String::new() };
    if latched {
        let cw = plot.width() / LANE_NOTES as f32;
        let x_of = |k: f32| plot.min.x + (k + 0.5) * cw;
        for k in 0..LANE_NOTES {
            let x = x_of(k as f32);
            clip.line_segment([pos2(x, base - 4.0), pos2(x, base)], Stroke::new(1.0, t.line_strong));
        }
        let freeze_note = frozen.then_some(LANE_NOTES as f32 / 2.0);
        for (i, (note, share)) in cloud.grains.iter().enumerate() {
            if freeze_note.is_some_and(|f| *note >= f) {
                continue;
            }
            let x = x_of(*note);
            let top = base - share * h;
            clip.line_segment([pos2(x, base), pos2(x, top)], Stroke::new(2.0, if i == 0 { t.signal } else { t.ink_ghost }));
            grains.push([x - 1.0, x + 1.0, top, *share]);
        }
        // Frozen: the Freeze marker and the stopped future bars only; the note spacing is not known,
        // so no sounding grain's level is drawn held.
        let ay = plot.max.y + 4.0;
        let l = widgets::role_text(p, &tokens::READOUT_AXIS, "notes →", t.text_faint, Align2::LEFT_TOP, pos2(plot.min.x, ay));
        ticks.push(("notes →".to_string(), r4(l)));
        let r = widgets::role_text(p, &tokens::READOUT_AXIS, &axis, t.text_faint, Align2::RIGHT_TOP, pos2(plot.max.x, ay));
        ticks.push((axis.clone(), r4(r)));
    } else {
        for q in 1..4 {
            let x = plot.min.x + plot.width() * q as f32 / 4.0;
            clip.line_segment([pos2(x, plot.min.y), pos2(x, plot.max.y)], Stroke::new(1.0, t.grid));
        }
        let x_of = |s: f32| plot.min.x + plot.width() * s / LANE_SECONDS;
        let pts = env_points(&cloud.envelope, LANE_POINTS);
        let mut first: Option<Vec<Pos2>> = None;
        for (i, (start, share)) in cloud.grains.iter().enumerate() {
            if frozen && *start >= FREEZE_AT {
                continue;
            }
            let x0 = x_of(*start);
            let x1 = x_of(start + cloud.seconds);
            let mut line: Vec<Pos2> =
                pts.iter().enumerate().map(|(k, v)| pos2(x0 + (x1 - x0) * k as f32 / (LANE_POINTS - 1) as f32, base - v * share * h)).collect();
            if let Some(fx) = freeze_x.filter(|fx| *fx < x1) {
                // Frozen: the grain holds its level from the freeze line on.
                let level = env_at(&cloud.envelope, (FREEZE_AT - start) / cloud.seconds.max(1e-6)) * share;
                line.retain(|q| q.x <= fx);
                line.push(pos2(fx, base - level * h));
                clip.extend(Shape::dashed_line(
                    &[pos2(fx, base - level * h), pos2(plot.max.x, base - level * h)],
                    Stroke::new(1.0, t.signal),
                    4.0,
                    3.0,
                ));
                held += 1;
            }
            let top = line.iter().map(|q| q.y).fold(base, f32::min);
            grains.push([x0, x1, top, *share]);
            if i == 0 {
                first = Some(line);
            } else {
                clip.add(Shape::line(line, Stroke::new(1.0, t.ink_ghost)));
            }
        }
        if let Some(line) = first {
            fill_to(&clip, &line, base, t.signal.gamma_multiply(alpha::CURVE_FILL));
            clip.add(Shape::line(line, Stroke::new(display_well::CURVE_STROKE, t.signal)));
        }
        for q in 0..=4 {
            let s = LANE_SECONDS * q as f32 / 4.0;
            let label = if q == 0 { "0".to_string() } else { format!("{s:.2} s") };
            let anchor = match q {
                0 => Align2::LEFT_TOP,
                4 => Align2::RIGHT_TOP,
                _ => Align2::CENTER_TOP,
            };
            let r = widgets::role_text(p, &tokens::READOUT_AXIS, &label, t.text_faint, anchor, pos2(x_of(s), plot.max.y + 4.0));
            ticks.push((label, r4(r)));
        }
    }
    if let Some(fx) = freeze_x {
        clip.extend(Shape::dashed_line(&[pos2(fx, plot.min.y), pos2(fx, plot.max.y)], Stroke::new(1.0, t.signal), 3.0, 3.0));
    }
    LaneRecord { well: r4(rect), plot: r4(plot), readout, right, axis, grains, freeze_x, held, ticks }
}

/// Draws the envelope well into `rect`.
pub(crate) fn envelope(p: &egui::Painter, rect: Rect, cloud: &Cloud, shape: f32) -> EnvelopeRecord {
    let t = &TOKENS;
    let readout = format!("GRAIN · {}", text::seconds_text(cloud.seconds));
    let right = text::envelope_right(shape);
    let area = frame(p, rect, &readout, &right);
    let plot = area;
    let clip = p.with_clip_rect(plot.intersect(p.clip_rect()));
    for f in [1.0 / 3.0, 2.0 / 3.0] {
        let y = plot.max.y - plot.height() * f;
        clip.line_segment([pos2(plot.min.x, y), pos2(plot.max.x, y)], Stroke::new(1.0, t.grid));
    }
    let n = (plot.width().floor() as usize).clamp(2, ENV_COLS);
    let pts = env_points(&cloud.envelope, n);
    let dx = plot.width() / (n - 1) as f32;
    let line: Vec<Pos2> = pts.iter().enumerate().map(|(i, v)| pos2(plot.min.x + i as f32 * dx, plot.max.y - v * plot.height())).collect();
    fill_to(&clip, &line, plot.max.y, t.signal.gamma_multiply(alpha::CURVE_FILL));
    let top_y = line.iter().map(|q| q.y).fold(plot.max.y, f32::min);
    let points = line.len();
    clip.add(Shape::line(line, Stroke::new(display_well::CURVE_STROKE, t.signal)));
    EnvelopeRecord { well: r4(rect), plot: r4(plot), readout, right, points, top_y }
}
