//! The waveform well (`docs/design/language`, Components > Waveform well; ADR 0056 decision 16.1):
//! the one waveform drawing the Sampler's views share, and the audio clip editor will. A display
//! well (`surface.inset`, a 1 px `line.inset` edge, the display radius) with the source drawn from
//! its existing peaks, one column per physical pixel, every channel overlaid (never summed), a
//! sample value of 1 reaching the body's edge.
//!
//! The well draws; each use chooses its values: the frames shown, how the column count rounds,
//! how a column is marked, and the ink of each column (the Slices bench's selected slice, the zone
//! waveform's region and the `ink.ghost` outside it). The per-use values are listed in the design
//! language.
//!
//! Nothing is decoded here: a source whose audio or peaks are not there yet draws nothing (the
//! caller shows `Analyzing…`), and the next frame after they arrive draws them (the pyramid built
//! when the audio was admitted, or a disk-backed source's peaks once its reader has built them,
//! ADR 0035).

use crate::theme::TOKENS;
use crate::tokens::{chrome, radius};
use egui::{Color32, Painter, Rect, Stroke, StrokeKind, pos2};
use transit_model::SourceAudio;

/// One column's (min, max) over every channel (overlaid, never summed), `None` outside the data.
pub type Span = Option<(f32, f32)>;

/// How a use rounds the well's width in physical pixels to its column count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Count {
    /// Up: the last column may run past the body's right edge (the clip rect cuts it).
    Ceil,
    /// Down: no column runs past the body.
    Floor,
}

/// How a column is marked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// A filled rect across the column's pixel, at least one pixel tall.
    Bar,
    /// A one-pixel stroke through the column's center, at least one pixel long.
    Stroke,
}

/// The well's inside: `well` less its edge.
pub fn inside(well: Rect) -> Rect {
    well.shrink(chrome::FIELD_EDGE_WIDTH)
}

/// Paints the well's ground and edge into `well`.
pub fn frame(p: &Painter, well: Rect) {
    let t = &TOKENS;
    p.rect(well, radius::DISPLAY, t.surface_inset, Stroke::new(chrome::FIELD_EDGE_WIDTH, t.line_inset), StrokeKind::Inside);
}

/// The column count for a body `width` points wide at `ppp` physical pixels a point (at least 1).
pub fn column_count(width: f32, ppp: f32, count: Count) -> usize {
    match count {
        Count::Ceil => (width * ppp).ceil().max(1.0) as usize,
        Count::Floor => (width * ppp).floor().max(1.0) as usize,
    }
}

/// The x of column `c`'s center from a body whose left edge is at `left`.
pub fn column_center(left: f32, c: usize, ppp: f32) -> f32 {
    left + (c as f32 + 0.5) / ppp
}

/// `cols` columns over the frames `from..to` of `audio`, or `None` while its peaks are not there.
pub fn columns(audio: Option<&SourceAudio>, from: f64, to: f64, cols: usize) -> Option<Vec<Span>> {
    let audio = audio?;
    let step = (to - from) / cols.max(1) as f64;
    let merge = |acc: &mut Vec<Span>, spans: Vec<Span>| {
        for (a, s) in acc.iter_mut().zip(spans) {
            *a = match (*a, s) {
                (Some((lo, hi)), Some((l, h))) => Some((lo.min(l), hi.max(h))),
                (x, None) => x,
                (None, y) => y,
            };
        }
    };
    let mut out: Vec<Span> = vec![None; cols];
    if let Some(disk) = &audio.disk {
        let peaks = disk.peaks()?;
        for ch in 0..peaks.channels.len() {
            let spans = (0..cols).map(|c| peaks.minmax(ch, from + step * c as f64, from + step * (c + 1) as f64)).collect();
            merge(&mut out, spans);
        }
        return Some(out);
    }
    if audio.peaks.is_empty() {
        return None;
    }
    for (ch, peaks) in audio.peaks.iter().enumerate() {
        let Some(samples) = audio.channel(ch) else { continue };
        merge(&mut out, peaks.spans(samples, from, step, 0.0, cols));
    }
    Some(out)
}

/// Paints `spans` across `body`, column `c` on the `c`-th physical pixel from its left edge, about
/// its vertical center, each value clamped to ±1. `ink` gives each drawn column's color (it is
/// called once per column that has data, in order, so a use can count what it drew).
pub fn paint(p: &Painter, body: Rect, ppp: f32, spans: &[Span], mark: Mark, mut ink: impl FnMut(usize) -> Color32) {
    let (px, half, mid) = (1.0 / ppp, body.height() / 2.0, body.center().y);
    for (c, span) in spans.iter().enumerate() {
        let Some((lo, hi)) = *span else { continue };
        let color = ink(c);
        let (top, bot) = (mid - hi.clamp(-1.0, 1.0) * half, mid - lo.clamp(-1.0, 1.0) * half);
        match mark {
            Mark::Bar => {
                let x0 = body.min.x + c as f32 * px;
                let r = Rect::from_min_max(pos2(x0, top.min(bot - px)), pos2(x0 + px, bot.max(top + px)));
                p.rect_filled(r, 0.0, color);
            }
            Mark::Stroke => {
                let x = column_center(body.min.x, c, ppp);
                p.line_segment([pos2(x, top), pos2(x, bot.max(top + 1.0 / ppp))], Stroke::new(1.0 / ppp, color));
            }
        }
    }
}
