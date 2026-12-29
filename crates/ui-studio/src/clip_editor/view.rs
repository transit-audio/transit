//! The audio editor's zoom and scroll (ADR 0056 decision 2.3, ADR 0067 decisions 7.1, 7.3 and 9):
//! view state, never saved and never undone. Positions are session samples; the view is samples
//! per point and the position at the stack's left edge.

/// The margin each side when the view fits the clip: 10 percent of its length.
pub const MARGIN: f64 = 0.10;
/// The finest zoom: 8 physical pixels a sample.
pub const PIXELS_PER_SAMPLE: f64 = 8.0;
/// A disk-backed source's peaks: one bucket per this many frames (ADR 0035); the minimum cut stops
/// the zoom there (ADR 0056 decision 14).
pub const DISK_PEAK_FRAMES: f64 = 1024.0;

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct View {
    /// Session samples per point.
    pub spp: f64,
    /// The session position at the stack's left edge.
    pub scroll: f64,
}

impl Default for View {
    fn default() -> Self {
        View { spp: 400.0, scroll: 0.0 }
    }
}

impl View {
    /// The view that shows `start..start + length` with [`MARGIN`] each side across `width` points.
    pub fn fit(start: i64, length: i64, width: f32) -> View {
        let span = length.max(1) as f64;
        View { spp: span * (1.0 + 2.0 * MARGIN) / f64::from(width.max(1.0)), scroll: start as f64 - span * MARGIN }
    }

    /// The x of session position `pos` from a left edge at `x0`.
    pub fn x(&self, x0: f32, pos: f64) -> f32 {
        x0 + ((pos - self.scroll) / self.spp) as f32
    }

    /// The session position under `x`.
    pub fn pos(&self, x0: f32, x: f32) -> f64 {
        self.scroll + f64::from(x - x0) * self.spp
    }

    /// The samples `width` points cover.
    pub fn span(&self, width: f32) -> f64 {
        f64::from(width) * self.spp
    }

    pub(crate) fn time(&self) -> crate::follow::TimeView {
        (self.scroll, self.spp)
    }

    /// Zoomed by `factor` (below 1 zooms in) about `anchor`, which stays at `anchor_x` points from
    /// the left edge; `limits` bound the result.
    pub fn zoomed(&self, factor: f64, anchor: f64, anchor_x: f32, limits: (f64, f64)) -> View {
        let spp = (self.spp * factor).clamp(limits.0, limits.1);
        View { spp, scroll: anchor - f64::from(anchor_x) * spp }
    }

    /// Paged by one view width, later for `later`.
    pub fn paged(&self, width: f32, later: bool) -> View {
        let by = self.span(width);
        View { spp: self.spp, scroll: if later { self.scroll + by } else { self.scroll - by } }
    }

    /// The view after following the playhead at `pos` (decision 9): while `pos` is inside `span`
    /// (the open clip, its loop repeats included) and off the right 3 percent or before the left
    /// edge, the view pages so the playhead sits 5 percent in; elsewhere it stays. In a clip with
    /// repeats it keeps to `cycle`, the one being edited (#966).
    pub(crate) fn followed(&self, width: f32, pos: f64, span: (f64, f64), cycle: Option<crate::follow::Cycle>) -> View {
        View { spp: self.spp, scroll: crate::follow::paged(self.scroll, self.span(width), pos, span, cycle) }
    }
}

/// The zoom's bounds in samples per point (ADR 0056 decision 2.3): from 8 physical pixels a sample
/// (a disk-backed source stops at its peaks' bucket a column) to the whole source, or the fitted
/// clip when that is wider, in the stack's `width`. `q` is the clip's rate (frames a sample).
pub fn limits(ppp: f32, width: f32, source_span: f64, clip_length: i64, disk: bool, q: f64) -> (f64, f64) {
    let ppp = f64::from(ppp);
    let fine = if disk { DISK_PEAK_FRAMES * ppp / q.max(1e-9) } else { ppp / PIXELS_PER_SAMPLE };
    let wide = source_span.max(clip_length as f64 * (1.0 + 2.0 * MARGIN)) / f64::from(width.max(1.0));
    (fine, wide.max(fine))
}
