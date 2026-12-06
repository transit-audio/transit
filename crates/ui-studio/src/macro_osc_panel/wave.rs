//! The hero well's picture of the model (#326, job 326-W): one cycle of the current model (a
//! 50 ms burst for the noise and percussion group) rendered from the parameters by
//! `transit_dsp::plugins::macro_osc::preview`, never a live scope of the summed output.
//!
//! - **The request:** the newest voice's published note, Harmonics, Timbre and Morph while a key
//!   holds a voice, else the knobs at note 60 (C3); the model, Decay, color and seed from the
//!   instance ([`request`]).
//! - **The worker:** the family's ([`crate::instrument_editor::preview`]): the panel posts a request
//!   only when it differs from the last one it posted for that instance; the mailbox keeps the
//!   newest request per instance (a newer one replaces the waiting one), the worker renders it,
//!   stores the result and asks for a repaint. The panel does not wait for a render to finish: it
//!   draws the last result available. A closed editor's requests and results go; the thread ends
//!   when no Macro Oscillator editor is open or the app drops the editor state. In unit tests the
//!   render runs inline at the request, so a test reads the result in the same frame.

#[cfg(test)]
pub use crate::instrument_editor::preview::latest;
use crate::instrument_editor::preview::{Render, Worker};
use egui::{Pos2, Rect, pos2};
use transit_dsp::VoiceShape;
use transit_dsp::plugins::macro_osc::preview::{self, INSTANCE_SEED, Kind, Request};

/// The note the well renders at while no key holds a voice: C3 (middle C).
pub const REST_NOTE: f32 = 60.0;

/// A finished render: the request, what it holds, the samples.
pub type Rendered = (Request, Kind, Vec<f32>);

/// The knobs the request reads (0..1) and the model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Knobs {
    pub engine: usize,
    pub harmonics: f32,
    pub timbre: f32,
    pub morph: f32,
    pub decay: f32,
    pub lpg_color: f32,
}

/// The request for the well: the newest voice's note and values while one sounds, else the knobs
/// at [`REST_NOTE`].
#[must_use]
pub fn request(k: Knobs, newest: Option<VoiceShape>) -> Request {
    let (note, harmonics, timbre, morph) = match newest {
        Some(v) => (f32::from(v.note), v.harmonics, v.timbre, v.morph),
        None => (REST_NOTE, k.harmonics, k.timbre, k.morph),
    };
    Request { engine: k.engine, note, harmonics, timbre, morph, decay: k.decay, lpg_color: k.lpg_color, seed: INSTANCE_SEED }
}

/// The trace of `samples` in `plot`: stretched across the full width, centered on the midline,
/// scaled so the peak reaches half the height (a silent render lies on the midline).
#[must_use]
pub fn trace(plot: Rect, samples: &[f32]) -> Vec<Pos2> {
    let peak = samples.iter().filter(|x| x.is_finite()).fold(0.0f32, |m, x| m.max(x.abs()));
    let scale = if peak > 0.0 { plot.height() / 2.0 / peak } else { 0.0 };
    let mid = plot.center().y;
    let last = samples.len().saturating_sub(1).max(1) as f32;
    samples
        .iter()
        .enumerate()
        .map(|(i, x)| {
            let y = if x.is_finite() { (mid - x * scale).clamp(plot.min.y, plot.max.y) } else { mid };
            pos2(plot.min.x + plot.width() * i as f32 / last, y)
        })
        .collect()
}

/// The well's renders: the family's worker ([`crate::instrument_editor::preview`]).
pub type Preview = Worker<Request>;

impl Render for Request {
    type Out = Rendered;
    const THREAD: &'static str = "macro-osc-preview";

    fn render(&self) -> Rendered {
        render(*self)
    }
}

/// Renders one request.
#[must_use]
pub fn render(req: Request) -> Rendered {
    let mut out = Vec::new();
    let kind = preview::render(&req, &mut out);
    (req, kind, out)
}
