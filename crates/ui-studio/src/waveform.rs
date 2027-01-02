// Copied from crates/ui-egui/src/waveform.rs at transit 2af868e (file last changed 7f9b629). Restyle later (plan section 3).
//! Clip waveforms, drawn per physical pixel, or as a line through the samples at the sample level.

use crate::arrange::Map;
use egui::{Color32, Mesh, Painter, Rect, Shape, Stroke, pos2, vec2};
use transit_model::{Clip, ClipGain, Session, SourceAudio};
use transit_time::Samples;

/// Draw a clip's audio across `body`, one band per channel, `channels` of them at most, through
/// `map`: the view the clip itself is drawn in, its scroll floored at the session start (#793).
pub(crate) fn draw(painter: &Painter, s: &Session, map: Map, clip: &Clip, audio: &SourceAudio, channels: usize, body: Rect, wave: Color32) {
    // A disk-backed source draws from its peaks once they are built (ADR 0035); nothing before.
    if let Some(disk) = &audio.disk {
        if let Some(peaks) = disk.peaks() {
            for (ch, band) in bands(body, channels.min(peaks.channels.len()).max(1)).enumerate() {
                disk_channel(painter, s, map, clip, peaks, ch, band, wave);
            }
        }
        return;
    }
    for (ch, band) in bands(body, channels.min(audio.peaks.len()).max(1)).enumerate() {
        channel(painter, s, map, clip, audio, ch, band, wave);
    }
}

/// One channel of a disk-backed source, from its bucketed peaks (min and max per column).
#[allow(clippy::too_many_arguments)]
fn disk_channel(painter: &Painter, s: &Session, map: Map, clip: &Clip, peaks: &transit_model::disk::DiskPeaks, ch: usize, band: Rect, wave: Color32) {
    let Some(g) = Grid::new(painter, map, band) else { return };
    let (rectified, outlines) = (s.edit.flag("waveform.rectified"), s.edit.flag("waveform.outlines"));
    let axis = SourceAxis::of(clip);
    let eval = clip.gain_eval();
    let gain = |pos: f64| drawn_gain(&eval, clip.start, pos) * s.edit.zoom.waveform_zoom;
    let (start, overlap) = (axis.frame_at(g.start()), axis.frames(g.overlap()));
    let step = axis.frames(g.step.max(1.0));
    let base = g.cy + g.half;
    let ys: Vec<Option<(f32, f32)>> = (0..g.cols)
        .map(|c| {
            let a = start + step * c as f64;
            let (lo, hi) = peaks.minmax(ch, a, a + step + overlap)?;
            let k = gain((g.k0 + c as f64 + 0.5) * g.step);
            Some(if rectified {
                (base - level(lo.abs().max(hi.abs()) * k) * g.half * 2.0, base)
            } else {
                (g.cy - level(hi * k) * g.half, g.cy - level(lo * k) * g.half)
            })
        })
        .collect();
    g.paint(painter, &ys, wave, outlines, rectified);
}

/// The clip gain the waveform is scaled by at timeline position `pos`, for a clip starting at `start`:
/// the render's own clip gain function ([`ClipGain`], ADR 0058 decision 13) at the clip sample under
/// `pos` (moved into the clip at its ends), so what is drawn is what sounds.
pub(crate) fn drawn_gain(eval: &ClipGain<'_>, start: Samples, pos: f64) -> f32 {
    eval.at((pos.floor() as Samples).saturating_sub(start))
}

/// Where a clip's source frames sit on the timeline, through the clip's mapping (ADR 0056 decisions
/// 5.3 and 5.6): frame `i` at timeline position `origin + i / q`, and position `p` at frame
/// `(p − origin)·q`, with `origin` the position where frame 0 would play. At rate 1 the origin is the
/// integer `start + anchor − offset` and both directions are the plain difference they always were.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SourceAxis {
    origin: f64,
    q: f64,
}

impl SourceAxis {
    pub(crate) fn of(clip: &Clip) -> SourceAxis {
        let q = clip.rate();
        let at = clip.start.saturating_add(clip.anchor());
        let origin = if q == 1.0 { at.saturating_sub(clip.source_offset()) as f64 } else { at as f64 - clip.source_offset() as f64 / q };
        SourceAxis { origin, q }
    }

    /// The source frame under timeline position `pos`.
    pub(crate) fn frame_at(self, pos: f64) -> f64 {
        (pos - self.origin) * self.q
    }

    /// The timeline position of source frame `frame`.
    pub(crate) fn pos_of(self, frame: f64) -> f64 {
        self.origin + frame / self.q
    }

    /// Source frames in `n` timeline samples.
    pub(crate) fn frames(self, n: f64) -> f64 {
        n * self.q
    }
}

fn bands(body: Rect, n: usize) -> impl Iterator<Item = Rect> {
    let h = body.height() / n as f32;
    (0..n).map(move |k| Rect::from_min_size(pos2(body.min.x, body.min.y + h * k as f32), vec2(body.width(), h)))
}

fn channel(painter: &Painter, s: &Session, map: Map, clip: &Clip, audio: &SourceAudio, ch: usize, band: Rect, wave: Color32) {
    let (Some(samples), Some(peaks)) = (audio.channel(ch), audio.peaks.get(ch)) else { return };
    let Some(g) = Grid::new(painter, map, band) else { return };
    let (rectified, power, outlines) = (s.edit.flag("waveform.rectified"), s.edit.flag("waveform.power"), s.edit.flag("waveform.outlines"));
    let axis = SourceAxis::of(clip);
    let eval = clip.gain_eval();
    let gain = |pos: f64| drawn_gain(&eval, clip.start, pos) * s.edit.zoom.waveform_zoom;
    let step = axis.frames(g.step);
    if step <= 1.0 {
        let first = axis.frame_at(g.pos_at(g.vis.min.x)).floor().max(0.0) as usize;
        let last = axis.frame_at(g.pos_at(g.vis.max.x)).ceil() as usize;
        let from = first.saturating_sub(1);
        let points = samples.get(from..samples.len().min(last.saturating_add(2))).unwrap_or_default().iter().zip(from..).map(|(&v, i)| {
            let pos = axis.pos_of(i as f64);
            pos2(g.x_at(pos), g.cy - level(v * gain(pos)) * g.half)
        });
        painter.add(Shape::line(points.collect(), Stroke::new(g.weight, wave)));
        return;
    }
    let (start, overlap) = (axis.frame_at(g.start()), axis.frames(g.overlap()));
    let spans = if power {
        peaks.rms_spans(samples, start, step, overlap, g.cols).into_iter().map(|r| r.map(|r| (-r, r))).collect()
    } else {
        peaks.spans(samples, start, step, overlap, g.cols)
    };
    let base = g.cy + g.half;
    let ys: Vec<Option<(f32, f32)>> = spans
        .into_iter()
        .enumerate()
        .map(|(c, span)| {
            let (lo, hi) = span?;
            let k = gain((g.k0 + c as f64 + 0.5) * g.step);
            Some(if rectified {
                (base - level(lo.abs().max(hi.abs()) * k) * g.half * 2.0, base)
            } else {
                (g.cy - level(hi * k) * g.half, g.cy - level(lo * k) * g.half)
            })
        })
        .collect();
    g.paint(painter, &ys, wave, outlines, rectified);
}

/// Draw a take while it records across `body`, one band per channel: `blocks` holds each channel's
/// (min, max) per block of input frames, the blocks `block_len` timeline samples long from
/// timeline position `origin`, through `map` as [`draw`].
pub(crate) fn draw_live(
    painter: &Painter,
    s: &Session,
    map: Map,
    origin: f64,
    block_len: f64,
    blocks: &[Vec<(f32, f32)>],
    body: Rect,
    wave: Color32,
) {
    let zoom = s.edit.zoom.waveform_zoom;
    for (blocks, band) in blocks.iter().zip(bands(body, blocks.len())) {
        let Some(g) = Grid::new(painter, map, band) else { continue };
        let ys: Vec<Option<(f32, f32)>> = (0..g.cols)
            .map(|c| {
                let a = g.start() + c as f64 * g.step - origin;
                let (i, j) = ((a / block_len).floor().max(0.0) as usize, ((a + g.step + g.overlap()) / block_len).ceil().max(0.0) as usize);
                let (lo, hi) =
                    blocks.get(i..j.min(blocks.len()))?.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), b| (lo.min(b.0), hi.max(b.1)));
                (lo <= hi).then(|| (g.cy - level(hi * zoom) * g.half, g.cy - level(lo * zoom) * g.half))
            })
            .collect();
        g.paint(painter, &ys, wave, false, false);
    }
}

fn level(v: f32) -> f32 {
    if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }
}

/// One column per physical pixel across the visible part of a channel's band, each summing up a
/// one-point window of timeline samples anchored to absolute positions, so scrolling doesn't
/// change what a column shows.
struct Grid {
    vis: Rect,
    tl_x: f32,
    scroll: f64,
    /// Timeline samples per point, and per column.
    spp: f64,
    step: f64,
    px: f32,
    /// A one-point line, in whole physical pixels.
    weight: f32,
    cy: f32,
    half: f32,
    /// The first column's physical pixel and absolute window index, and the column count.
    p0: f32,
    k0: f64,
    cols: usize,
}

impl Grid {
    /// The grid of `band` in the view `map`. The map's scroll, never the stored one: the stored
    /// scroll may lie before the session start (a pre-count zone that has gone), and the clip's
    /// rectangle is placed with the floored one (ADR 0052 decision 7, #793).
    fn new(painter: &Painter, map: Map, band: Rect) -> Option<Grid> {
        let vis = painter.clip_rect().intersect(band);
        if !vis.is_positive() {
            return None;
        }
        let ppp = painter.pixels_per_point();
        let px = 1.0 / ppp;
        let weight = ppp.round().max(1.0) * px;
        let spp = map.spp.max(0.01);
        let step = spp * f64::from(px);
        let scroll = map.scroll as f64;
        let p0 = (vis.min.x * ppp).floor();
        let k0 = ((scroll + f64::from((p0 + 0.5) * px - map.x0) * spp) / step).floor();
        let cy = ((band.center().y - weight * 0.5) * ppp).round() * px + weight * 0.5;
        let cols = ((vis.max.x * ppp).ceil() - p0).max(0.0) as usize;
        Some(Grid { vis, tl_x: map.x0, scroll, spp, step, px, weight, cy, half: band.height() * 0.46, p0, k0, cols })
    }

    fn pos_at(&self, x: f32) -> f64 {
        self.scroll + f64::from(x - self.tl_x) * self.spp
    }

    fn x_at(&self, pos: f64) -> f32 {
        self.tl_x + ((pos - self.scroll) / self.spp) as f32
    }

    /// How far each column's window reaches into its neighbours': a column is `step` apart but sums
    /// up a whole point.
    fn overlap(&self) -> f64 {
        (self.spp - self.step).max(0.0)
    }

    /// The timeline position where the first column's window starts.
    fn start(&self) -> f64 {
        self.k0 * self.step - self.overlap() * 0.5
    }

    /// Fill the columns' (top, bottom) spans; with `outlines`, edge them in `wave` around a lighter
    /// fill, along the top only when `rectified`.
    fn paint(&self, painter: &Painter, ys: &[Option<(f32, f32)>], wave: Color32, outlines: bool, rectified: bool) {
        let mut mesh = Mesh::default();
        self.strip(&mut mesh, ys, if outlines { wave.gamma_multiply(0.55) } else { wave });
        let edges: &[fn((f32, f32)) -> f32] = match (outlines, rectified) {
            (false, _) => &[],
            (true, true) => &[|y| y.0],
            (true, false) => &[|y| y.0, |y| y.1],
        };
        for edge in edges {
            let line: Vec<Option<(f32, f32)>> = ys
                .iter()
                .enumerate()
                .map(|(c, y)| {
                    let y = edge((*y)?);
                    let near = |i: Option<usize>| i.and_then(|i| ys.get(i).copied().flatten()).map_or(y, |n| (edge(n) + y) * 0.5);
                    let (a, b) = (near(c.checked_sub(1)), near(Some(c + 1)));
                    Some((y.min(a).min(b) - self.weight * 0.5, y.max(a).max(b) + self.weight * 0.5))
                })
                .collect();
            self.strip(&mut mesh, &line, wave);
        }
        painter.add(Shape::mesh(mesh));
    }

    /// Fill each column's (top, bottom) span, at least `weight` tall, joined to its neighbours in
    /// one triangle strip and anti-aliased at both ends. Runs of equal spans share vertices.
    fn strip(&self, mesh: &mut Mesh, spans: &[Option<(f32, f32)>], color: Color32) {
        let half = self.px * 0.5;
        let thick = |(top, bot): (f32, f32)| {
            if bot - top < self.weight { ((top + bot - self.weight) * 0.5, (top + bot + self.weight) * 0.5) } else { (top, bot) }
        };
        let push = |mesh: &mut Mesh, prev: &mut Option<u32>, x: f32, (top, bot): (f32, f32)| {
            let i = mesh.vertices.len() as u32;
            mesh.colored_vertex(pos2(x, top - half), Color32::TRANSPARENT);
            mesh.colored_vertex(pos2(x, top + half), color);
            mesh.colored_vertex(pos2(x, bot - half), color);
            mesh.colored_vertex(pos2(x, bot + half), Color32::TRANSPARENT);
            if let Some(j) = *prev {
                for k in 0..3 {
                    mesh.add_triangle(j + k, j + k + 1, i + k);
                    mesh.add_triangle(j + k + 1, i + k + 1, i + k);
                }
            }
            *prev = Some(i);
        };
        let at = |c: Option<usize>| c.and_then(|c| spans.get(c).copied().flatten()).map(thick);
        let mut prev = None;
        for c in 0..spans.len() {
            let Some(span) = at(Some(c)) else {
                prev = None;
                continue;
            };
            let x = (self.p0 + c as f32 + 0.5) * self.px;
            let (before, after) = (at(c.checked_sub(1)), at(Some(c + 1)));
            if before.is_none() {
                push(mesh, &mut prev, x - half, span);
            }
            if before != Some(span) || after != Some(span) {
                push(mesh, &mut prev, x, span);
            }
            if after.is_none() {
                push(mesh, &mut prev, x + half, span);
            }
        }
    }
}

#[cfg(test)]
#[path = "waveform_origin_tests.rs"]
mod origin_tests;

#[cfg(test)]
mod tests {
    use super::SourceAxis;
    use transit_model::{Clip, ClipId, SourceId};

    /// `the_waveform_draws_the_mapped_source` (ADR 0056 slice 1): the arrangement draws each source
    /// frame where the clip's mapping plays it, at rate 1 and at stretch 0.5, 2, 1.3 and 0.77, and a
    /// piece of a split draws its frames exactly where the whole clip drew them. Negative control: the
    /// base's origin `start − offset` draws a stretched clip at rate 1.
    #[test]
    fn the_waveform_draws_the_mapped_source() {
        for stretch in [1.0, 0.5, 2.0, 1.3, 0.77] {
            let mut whole = Clip::audio(ClipId(1), "w", SourceId(1), 100, 1_000, 700);
            whole.stretch = stretch;
            let axis = SourceAxis::of(&whole);
            for c in [0, 1, 99, 250, 699] {
                let pos = (1_000 + c) as f64;
                assert!((axis.frame_at(pos) - whole.source_pos(c)).abs() < 1e-9, "stretch {stretch}, clip time {c}");
                assert!((axis.pos_of(whole.source_pos(c)) - pos).abs() < 1e-9, "stretch {stretch}, clip time {c}");
            }
            assert_eq!(axis.frames(10.0), 10.0 / stretch);
            let mut right = whole.clone();
            right.trim_start_to(1_250);
            assert_eq!(SourceAxis::of(&right), axis, "stretch {stretch}: the piece draws where the whole clip drew");
        }
        let plain = Clip::audio(ClipId(1), "w", SourceId(1), 100, 1_000, 700);
        assert_eq!(SourceAxis::of(&plain).frame_at(1_000.0).to_bits(), 100f64.to_bits(), "rate 1 is the plain difference");
    }
}
