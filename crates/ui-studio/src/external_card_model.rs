//! The External Instrument card without a window (ADR 0020; design language: Device chain ›
//! Settings rows in a card, Card status row, Figure in force): where each control sits on the
//! 304 by 200 card, and what its status row and its device line say in each state, the short form
//! on the card and the whole sentence on hover. Pure functions, so every state and every geometry
//! is tested without drawing.

use crate::chrome::Severity;
use egui::{Rect, pos2};
use transit_model::{ExternalLatency, LatencyHint};

/// The card's width and height (the chain's one card height, `deviceChain.cardHeight`).
pub(crate) const CARD_W: f32 = 304.0;
pub(crate) const CARD_H: f32 = 200.0;
/// The body's padding under the header (`deviceChain.bodyPadding`: 6 top, 10 at the sides).
const PAD_TOP: f32 = 6.0;
const PAD_SIDE: f32 = 10.0;
/// The label column and the gap before the control column.
pub(crate) const LABEL_W: f32 = 52.0;
const GAP: f32 = 8.0;
/// The rows' pitch (`deviceChain.rowPitch`) and a control's height.
pub(crate) const PITCH: f32 = 28.0;
pub(crate) const CONTROL_H: f32 = 22.0;
/// The value fields (Latency and Gain: room for `500.00 ms` and `−60.0 dB`) and Measure (its
/// widest label, "Measure again", at Sans 500 12 and 12 a side).
pub(crate) const FIELD_W: f32 = 104.0;
pub(crate) const MEASURE_W: f32 = 112.0;

/// Where each part of the card sits: six rows (MIDI Out, Return, Latency with Measure, the status
/// row, Gain, the device line), each a label (or a status glyph) in the label column and its
/// control on the control column.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rows {
    pub out_label: Rect,
    pub out: Rect,
    pub ret_label: Rect,
    pub ret: Rect,
    pub latency_label: Rect,
    pub latency: Rect,
    pub measure: Rect,
    pub status_glyph: Rect,
    pub status: Rect,
    pub gain_label: Rect,
    pub gain: Rect,
    pub line_glyph: Rect,
    pub line: Rect,
}

impl Rows {
    /// The rows of the card `r`, whose header ends at `top`.
    pub(crate) fn of(r: Rect, top: f32) -> Self {
        let x0 = r.min.x + PAD_SIDE;
        let xl = x0 + LABEL_W;
        let xc = xl + GAP;
        let x1 = r.max.x - PAD_SIDE;
        let band = |k: u8, a: f32, b: f32| {
            let y = top + PAD_TOP + f32::from(k) * PITCH;
            Rect::from_min_max(pos2(a, y), pos2(b, y + CONTROL_H))
        };
        Self {
            out_label: band(0, x0, xl),
            out: band(0, xc, x1),
            ret_label: band(1, x0, xl),
            ret: band(1, xc, x1),
            latency_label: band(2, x0, xl),
            latency: band(2, xc, xc + FIELD_W),
            measure: band(2, x1 - MEASURE_W, x1),
            status_glyph: band(3, x0, xl),
            status: band(3, xc, x1),
            gain_label: band(4, x0, xl),
            gain: band(4, xc, xc + FIELD_W),
            line_glyph: band(5, x0, xl),
            line: band(5, xc, x1),
        }
    }

    #[cfg(test)]
    pub(crate) fn all(&self) -> [Rect; 13] {
        [
            self.out_label,
            self.out,
            self.ret_label,
            self.ret,
            self.latency_label,
            self.latency,
            self.measure,
            self.status_glyph,
            self.status,
            self.gain_label,
            self.gain,
            self.line_glyph,
            self.line,
        ]
    }
}

/// The one action a status row or the device line may hold at its right end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    /// Store a measurement whose spread is high.
    Keep,
    /// Clear the manual latency and use the measured figure, `ms` as the row prints it.
    Use { ms: String },
    /// Unmute an input the feedback detector muted, by its port's name.
    Reenable { port: String },
    /// Clear a past attempt's outcome from the row (Card status row: an attempt's outcome and its
    /// dismiss): the Remove glyph in a 22 square, no data changes.
    Dismiss,
}

impl Action {
    /// What the action's face reads.
    pub(crate) fn label(&self) -> String {
        match self {
            Action::Keep => "Keep".into(),
            Action::Use { ms } => format!("Use {ms} ms"),
            Action::Reenable { .. } => "Re-enable".into(),
            Action::Dismiss => "Dismiss".into(),
        }
    }

    /// Its hover.
    pub(crate) fn hover(&self) -> String {
        match self {
            Action::Keep => "Store this measurement although its spread is high".into(),
            Action::Use { ms } => format!("Clear the manual latency and use the measured {ms} ms"),
            Action::Reenable { port } => format!("Unmute {port}'s input; the feedback detector keeps watching it"),
            Action::Dismiss => "Dismiss this message (it is about the last Measure only)".into(),
        }
    }
}

/// One line of the card (the status row or the device line): its short form, its whole sentence
/// (the hover, and the status bar when it appears), its severity (`None`: neutral) and its action.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    pub short: String,
    pub hover: String,
    pub severity: Option<Severity>,
    pub action: Option<Action>,
}

impl Line {
    fn neutral(short: impl Into<String>, hover: impl Into<String>) -> Self {
        Line { short: short.into(), hover: hover.into(), severity: None, action: None }
    }

    fn warning(short: impl Into<String>, hover: impl Into<String>) -> Self {
        Line { severity: Some(Severity::Warning), ..Line::neutral(short, hover) }
    }

    fn error(short: impl Into<String>, hover: impl Into<String>) -> Self {
        Line { severity: Some(Severity::Error), ..Line::neutral(short, hover) }
    }

    fn with(self, action: Action) -> Self {
        Line { action: Some(action), ..self }
    }
}

/// Where the latency in use comes from, for a device that plays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Origin<'a> {
    /// Set by hand, `frames` at the session rate; `kept` the measured figure behind it (its frames
    /// at the session rate and the measurement), if one is stored for this chain.
    Manual { frames: u32, kept: Option<(u32, &'a ExternalLatency)>, timing_changed: bool },
    /// The measurement of this chain at this rate and buffer, `frames` at the session rate, with
    /// its hint (#709).
    Measured { frames: u32, m: &'a ExternalLatency, hint: Option<LatencyHint> },
    /// The newest measurement of the chain, made at another rate or buffer (used, rescaled).
    Stale { m: &'a ExternalLatency },
}

/// What the status row reports. More than one may hold; the row shows the one of highest rank
/// ([`pick`]).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Status<'a> {
    NoDevice,
    NoPortChosen,
    PortMissing(&'a str),
    NoReturn,
    ReturnMissing(&'a str),
    NoDuplex,
    /// The open input is not monitored, so the return on it is silent: the reason.
    NotMonitored(&'a str),
    /// A Measure runs: the note it is on and the notes in all.
    Measuring {
        note: u32,
        of: u32,
    },
    /// The last Measure's outcome, until the musician acts (a new Measure, Keep, Dismiss, a typed
    /// latency, another MIDI Out or Return, a change of the device's buffer, rate or timing): its
    /// short form and whole text, whether it failed (an error) or waits for Keep (a warning), or
    /// neither (cancelled).
    Outcome {
        short: &'a str,
        text: &'a str,
        error: bool,
        keep: bool,
    },
    /// A figure stored only through another input (or an unknown one, or other ports): its words.
    Elsewhere(&'static str),
    Unmeasured,
    /// The device plays with this latency at session `rate` and device `buffer`.
    Playing {
        origin: Origin<'a>,
        rate: u32,
        buffer: Option<u32>,
    },
}

/// "48 kHz", "44.1 kHz".
fn khz(rate: u32) -> String {
    crate::external_measure::rate_text(rate)
}

/// "48", "44.1": the rate without its unit.
fn khz_number(rate: u32) -> String {
    khz(rate).trim_end_matches(" kHz").to_string()
}

fn ms(frames: u32, rate: u32) -> f64 {
    f64::from(frames) * 1000.0 / f64::from(rate.max(1))
}

/// The first part of the timing hint's hover; the next step follows it.
const TIMING_WHY: &str =
    "The transport ran at another speed since it last stopped at 1x, so the input's timing is not the one the latency was measured with.";

/// The consequence of a stale figure, after what changed.
fn stale_hover(m: &ExternalLatency, rate: u32, buffer: Option<u32>) -> String {
    let now = buffer.map_or_else(|| khz(rate), |b| format!("{} / {b}", khz(rate)));
    let was = format!("Measured at {} / {}, now {now}.", khz(m.rate), m.buffer);
    let land = "against the mix, and recordings and prints of it land off by the same amount until you measure again.";
    if m.rate == rate {
        format!("{was} The {} figure is still used, so the synth can sound a few ms early or late {land}", m.buffer)
    } else {
        format!("{was} The figure is rescaled to the new rate, so the synth can sound slightly early or late {land}")
    }
}

/// The status row for `s` (the wording table of the accepted design).
#[must_use]
pub(crate) fn status(s: &Status<'_>) -> Line {
    match s {
        Status::NoDevice => Line::neutral("No audio device", "No audio device is open: the synth's return is silent."),
        Status::NoPortChosen => Line::neutral("Not playing: no MIDI port", "No MIDI port: choose one in MIDI Out."),
        Status::PortMissing(port) => Line::error(
            format!("{port} missing: notes are not sent"),
            format!("{port} missing: notes are not sent (it comes back when the port returns)."),
        ),
        Status::NoReturn => Line::neutral("Silent: no return input", "Choose the return input"),
        Status::ReturnMissing(ret) => {
            let text = format!("Return {ret} is not on this interface");
            Line::error(text.clone(), text)
        }
        Status::NoDuplex => Line::error("No audio input: needs a duplex device", "No audio input open: needs a duplex device"),
        Status::NotMonitored(why) => Line::error("Silent: the input is not monitored", *why),
        Status::Measuring { note, of } => Line::neutral(
            format!("Measuring\u{2026} {note} / {of}"),
            format!("Playing note {note} of {of} on the synth; the bar is the return's level. Cancel releases the note and stores nothing."),
        ),
        Status::Outcome { short, text, error, keep } => {
            if *keep {
                Line::warning(*short, format!("{text} Keep stores it anyway; Measure again tries again.")).with(Action::Keep)
            } else if *error {
                Line::error(*short, *text).with(Action::Dismiss)
            } else {
                Line::neutral(*short, *text).with(Action::Dismiss)
            }
        }
        Status::Elsewhere(words) => {
            Line::warning(*words, "That figure is not used here, so the synth sounds late by its round trip. Measure again through this input.")
        }
        Status::Unmeasured => Line::warning(
            "Not measured: the synth sounds late",
            "Not measured: notes sound late against the mix by the synth's round trip, and recordings and prints of it land late by the same amount. Measure, or type the latency in ms.",
        ),
        Status::Playing { origin, rate, buffer } => playing(origin, *rate, *buffer),
    }
}

/// The status row's precedence, highest first (rank 0):
/// 1. Measuring.
/// 2. No audio device.
/// 3. The MIDI port: none chosen, or missing.
/// 4. The return: none chosen, missing, no duplex input, or an input that is not monitored.
/// 5. A warning about the present state of the figure: stale (buffer, rate or both), the device
///    rate changed, the timing changed.
/// 6. The last Measure's outcome (failed, cancelled, or waiting for Keep).
/// 7. The standing state: Not measured, measured elsewhere, Manual, Measured.
///
/// A past attempt's outcome never hides a warning about the present (5 above 6); it does explain
/// why the standing state is still what it is (6 above 7: "Not measured" after a failed Measure
/// shows the failure).
#[must_use]
pub(crate) fn rank(s: &Status<'_>) -> u8 {
    match s {
        Status::Measuring { .. } => 0,
        Status::NoDevice => 1,
        Status::NoPortChosen | Status::PortMissing(_) => 2,
        Status::NoReturn | Status::ReturnMissing(_) | Status::NoDuplex | Status::NotMonitored(_) => 3,
        Status::Playing { .. } if status(s).severity.is_some() => 4,
        Status::Outcome { .. } => 5,
        Status::Playing { .. } | Status::Elsewhere(_) | Status::Unmeasured => 6,
    }
}

/// The status the row shows of those that hold: the highest [`rank`], the first of equals.
#[must_use]
pub(crate) fn pick<'a>(holding: impl IntoIterator<Item = Status<'a>>) -> Option<Status<'a>> {
    holding.into_iter().enumerate().min_by_key(|(i, s)| (rank(s), *i)).map(|(_, s)| s)
}

fn playing(origin: &Origin<'_>, rate: u32, buffer: Option<u32>) -> Line {
    match origin {
        Origin::Manual { frames, kept, timing_changed } => {
            let use_kept = kept.map(|(f, _)| Action::Use { ms: format!("{:.1}", ms(f, rate)) });
            let line = if *timing_changed {
                Line::warning("Timing changed: stop at 1x", format!("{TIMING_WHY} Stop at 1x, then check the manual latency."))
            } else {
                let behind = kept.map_or_else(String::new, |(f, m)| {
                    format!(
                        " The measured {:.1} ms ({}, {} / {}) is kept but not used.",
                        ms(f, rate),
                        crate::external_measure::date_text(m.measured_at),
                        khz(m.rate),
                        m.buffer
                    )
                });
                Line::neutral(format!("Manual \u{b7} {frames} samples"), format!("Set by hand.{behind}"))
            };
            match use_kept {
                Some(a) => line.with(a),
                None => line,
            }
        }
        Origin::Measured { frames, m, hint } => match hint {
            Some(LatencyHint::MeasureAgain) => {
                Line::warning("Device rate changed: measure again", "Measured with the audio device at another rate. Measure again at this rate.")
            }
            Some(LatencyHint::TimingChanged) => Line::warning("Timing changed: stop at 1x", format!("{TIMING_WHY} Stop at 1x, then measure again.")),
            None => Line::neutral(
                format!("Measured \u{b7} {frames} samples \u{b7} {} / {}", khz(m.rate), m.buffer),
                format!(
                    "Measured {:.1} ms ({frames} samples) on {} at {} / {}, spread {:.1} ms, {} of {} notes. transit delays the rest of the mix by this much so the synth lands in time.",
                    ms(*frames, rate),
                    crate::external_measure::date_text(m.measured_at),
                    khz(m.rate),
                    m.buffer,
                    ms(m.spread_frames, m.rate),
                    m.notes,
                    transit_playback::external_probe::NOTES
                ),
            ),
        },
        Origin::Stale { m } => {
            let rate_changed = m.rate != rate;
            let buffer_changed = buffer.is_some_and(|b| b != m.buffer);
            let short = match (rate_changed, buffer_changed) {
                (true, true) => "Rate and buffer changed since measuring".to_string(),
                (true, false) => format!("Rate now {}, measured at {}", khz(rate), khz_number(m.rate)),
                (false, _) => match buffer {
                    Some(b) => format!("Buffer now {b}, measured at {}", m.buffer),
                    None => format!("Measured at buffer {}: measure again", m.buffer),
                },
            };
            Line::warning(short, stale_hover(m, rate, buffer))
        }
    }
}

/// The device line: the feedback detector's muted input (a warning with Re-enable) before the echo
/// held back from the input's own device (neutral); `None` when neither applies.
#[must_use]
pub(crate) fn device_line(muted: Option<&str>, echo_off: Option<&str>) -> Option<Line> {
    if let Some(port) = muted {
        return Some(
            Line::warning(
                format!("{port} input muted: MIDI loop"),
                format!("{port} muted: feedback storm detected (recording from it stops too). Re-enable unmutes it; the detector keeps watching."),
            )
            .with(Action::Reenable { port: port.to_string() }),
        );
    }
    echo_off.map(|port| {
        Line::neutral(
            format!("Echo off: {port} is also this track's input"),
            format!(
                "Notes you play on {port} are recorded but not sent back to it: a synth that already plays its own keys would sound them twice, or loop. Allow echo in the MIDI Out menu."
            ),
        )
    })
}

/// The short form of a failed Measure, for the status row (its whole text is the hover).
#[must_use]
pub(crate) fn error_short(e: &transit_playback::external_probe::MeasureError, ret: &str) -> String {
    use transit_playback::external_probe::MeasureError;
    match e {
        MeasureError::NoSound { .. } => format!("No sound came back on {ret}"),
        MeasureError::NotQuiet { .. } => "The return was not quiet first".into(),
        MeasureError::Clipped { .. } => "The return clipped".into(),
        MeasureError::DeviceLost => "The audio device went away".into(),
        MeasureError::InputAlignmentChanged { .. } => "Input alignment changed: measure again".into(),
    }
}

/// What the Latency field shows: the figure in use (the manual value written exactly, else the
/// figure in ms to a tenth, else `0.0`), and whether it is in force (`text`) or not (`text.faint`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Figure {
    pub text: String,
    pub in_force: bool,
}

/// The Latency field for a manual value `manual` (ms), else the looked-up `frames` at `rate`;
/// `in_force` when the device plays with it now.
#[must_use]
pub(crate) fn figure(manual: Option<f32>, frames: Option<u32>, rate: u32, in_force: bool) -> Figure {
    let text = match (manual, frames) {
        (Some(v), _) => crate::fine::exact_text(v),
        (None, Some(f)) => format!("{:.1}", ms(f, rate)),
        (None, None) => "0.0".into(),
    };
    Figure { text, in_force: in_force && (manual.is_some() || frames.is_some()) }
}

/// What the Measure button reads: Cancel while it runs, Measure again once a figure or an outcome
/// exists for this chain, else Measure. Its width is fixed at the widest ([`MEASURE_W`]).
#[must_use]
pub(crate) fn measure_label(running: bool, figure_or_outcome: bool) -> &'static str {
    if running {
        "Cancel"
    } else if figure_or_outcome {
        "Measure again"
    } else {
        "Measure"
    }
}

/// The hover of Measure and Measure again when it can run.
pub(crate) const MEASURE_TIP: &str = "Plays 9 notes on the synth (a warm-up and 8 timed notes, note 60, velocity 100) and times their sound on the return: about 13 s. You will hear them. The transport stays stopped while it runs.";
/// The hover of MIDI Out, Return and Latency while a Measure runs.
pub(crate) const CANCEL_FIRST: &str = "Cancel the measurement to change this";
/// The hover of Latency.
pub(crate) const LATENCY_TIP: &str = "The synth's latency: from a note leaving transit to its sound arriving on the return. transit delays the rest of the mix to match; notes are not sent early. Type ms to set it by hand; leave it empty to use the measured figure.";
/// The placeholders of the dropdowns when nothing is chosen.
pub(crate) const CHOOSE_PORT: &str = "Choose a MIDI port";
pub(crate) const CHOOSE_RETURN: &str = "Choose the return input";

#[cfg(test)]
#[path = "external_card_model_tests.rs"]
mod tests;
