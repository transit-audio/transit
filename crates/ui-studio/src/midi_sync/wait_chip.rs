//! The sync waiting chip in the transport bar (ADR 0043; #733): shown only while at least one sync
//! output waits to start, so a musician who pressed Play from the middle of a bar sees why the
//! device is still stopped while transit plays.
//!
//! - **When:** an output that is served with Transport on and whose caption is the bar-line wait
//!   (Pattern mode, Song Position on locate off) or the sixteenth wait (Song mode). Outputs in
//!   the guard or preparing, faulted, without timing, outside the Song Position range, suspended,
//!   disconnected or Clock-only are not waiting for this chip: their own captions stay on their
//!   rows. Never while a real-time render runs. It goes when the Start is sent, on Stop, on a
//!   fault and when Transport is switched off.
//! - **Text:** `SYNC · bar N` while an output waits for a bar line (N is the bar the device starts
//!   on, named by the session's tempo map as the transport's bar readout names it; with several
//!   such outputs, the earliest); `SYNC · waiting` while only a sixteenth is awaited, or when no
//!   bar is known. The word EXT is never used: it is transit following an external clock.
//! - **Look:** a neutral chip (`surface.raised`, 1 px `line.strong`, `text`, the transport
//!   toggles' type at the bar's 28 px button height, radius 4), steady (the transport has no
//!   shared pulse helper; the Play button's pulse is its own).
//! - **Place:** at the right edge of the bar, immediately left of the MIDI activity indicator, so
//!   it appears and goes without moving any other control (the bar's left side is laid out
//!   without it). EXT sits after the meter field on the left side, so EXT is always left of this
//!   chip when both show.
//! - **Hover:** one line per waiting output, in the Audio Devices rows' order.

use super::*;
use crate::theme::TOKENS;
use egui::{Align2, Sense, Stroke, StrokeKind, Ui, vec2};

/// The chip's text while no bar is known (or only a sixteenth is awaited).
pub(crate) const TEXT_WAITING: &str = "SYNC · waiting";
/// The padding each side.
const PADDING: f32 = 12.0;

/// The chip's text with a known bar.
pub(crate) fn text_bar(bar: i64) -> String {
    format!("SYNC · bar {bar}")
}

/// What one output waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wait {
    /// The next bar line, with its bar number when the status names it.
    Bar(Option<i64>),
    /// The next sixteenth.
    Sixteenth,
}

/// The waiting outputs, in the output rows' order: display name and wait.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Waiting {
    pub outputs: Vec<(String, Wait)>,
}

impl Waiting {
    /// The chip's text: the bar form when any output waits for a bar line and a bar is known.
    pub(crate) fn text(&self) -> String {
        let bar = self.outputs.iter().filter_map(|(_, w)| if let Wait::Bar(Some(n)) = w { Some(*n) } else { None }).min();
        bar.map_or_else(|| TEXT_WAITING.to_owned(), text_bar)
    }

    /// The hover text: one line per waiting output.
    pub(crate) fn lines(&self) -> Vec<String> {
        self.outputs
            .iter()
            .map(|(name, wait)| match wait {
                Wait::Bar(Some(n)) => format!("{name}: waiting for the next bar line (bar {n}). It starts on step 1 there."),
                Wait::Bar(None) => format!("{name}: waiting for the next bar line. It starts on step 1 there."),
                Wait::Sixteenth => format!("{name}: waiting for the next sixteenth to start."),
            })
            .collect()
    }
}

/// What the chip drew (for the layout report and the tests).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WaitDrawn {
    pub rect: egui::Rect,
    pub text: String,
    pub hover: String,
    pub fill: egui::Color32,
    pub border: egui::Color32,
    pub ink: egui::Color32,
}

impl StudioApp {
    /// The bar the transport's readout names for session position `at`.
    fn bar_at(&self, at: transit_time::Samples) -> i64 {
        let s = self.engine.session();
        s.tempo.bar_beat_at(at, s.sample_rate).bar
    }

    /// The outputs waiting to start, from the sync derivation (never during a render).
    pub(crate) fn sync_waiting(&self, view: &SyncView) -> Waiting {
        if view.rendering {
            return Waiting::default();
        }
        let outputs = view
            .outputs
            .iter()
            .filter(|o| o.served && o.effective.transport)
            .filter_map(|o| {
                let wait = match o.caption {
                    Some(Caption::Text(t)) if t == CAPTION_BAR => Wait::Bar(o.bar_target.map(|at| self.bar_at(at))),
                    Some(Caption::Text(t)) if t == CAPTION_SIXTEENTH => Wait::Sixteenth,
                    _ => return None,
                };
                Some((o.display.clone(), wait))
            })
            .collect();
        Waiting { outputs }
    }
}

/// The chip, or nothing while no output waits. Call it in the bar's right-to-left layout after the
/// MIDI indicator.
pub(crate) fn chip(app: &mut StudioApp, ui: &mut Ui) {
    app.arrange.layout.transport.remove("sync_wait");
    app.midi_sync.wait_drawn = None;
    let world = app.sync_world();
    let view = app.sync_view(&world);
    let waiting = app.sync_waiting(&view);
    if waiting.outputs.is_empty() {
        return;
    }
    let text = waiting.text();
    let font = &crate::tokens::toggle::FONT;
    let size = vec2((2.0 * PADDING + crate::widgets::role_size(ui.painter(), font, &text).x).ceil(), crate::transport::BUTTON_SIZE.y);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let t = &TOKENS;
    let (fill, border, ink) = (t.surface_raised, t.line_strong, t.text);
    let p = ui.painter();
    p.rect_filled(rect, crate::tokens::toggle::RADIUS, fill);
    p.rect_stroke(rect, crate::tokens::toggle::RADIUS, Stroke::new(1.0, border), StrokeKind::Inside);
    crate::widgets::role_text(p, font, &text, ink, Align2::CENTER_CENTER, rect.center());
    let hover = waiting.lines().join("\n");
    app.arrange.layout.transport.insert("sync_wait".to_string(), [rect.min.x, rect.min.y, rect.max.x, rect.max.y]);
    response.on_hover_text(hover.clone());
    app.midi_sync.wait_drawn = Some(WaitDrawn { rect, text, hover, fill, border, ink });
}
