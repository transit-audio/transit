//! The Audio Devices Output latency line (ADR 0072 section 5.1): read-only, in the Calibration
//! line's dim text, saying how far the playhead follows what Main plays and where each figure
//! comes from. No form says measured, and "verified" appears only in "not verified".
//!
//! The line is a sentence (the figures and their source) and, on a row of its own under it, a
//! status that comes and goes. Both rows keep the height of the tallest form they can take, so
//! nothing below them moves when a figure or the status changes (#968).

use crate::StudioApp;
use crate::host::heard::Latency;
use crate::theme::TOKENS;
use egui::{Rect, RichText, Ui};
use transit_playback::OutputProvenance;

/// The status while the heard position is approximate.
pub(crate) const ESTIMATING: &str = "Estimating: audio timing not settled";
/// The status while the session's delay compensation is off, in place of [`ESTIMATING`].
pub(crate) const COMPENSATION_OFF: &str = "Delay compensation off: tracks with latent plug-ins sound later than the playhead";

/// The text size of both rows, the Calibration line's.
const SIZE: f32 = 11.5;

/// The line as shown.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    /// The figures and where they come from.
    pub sentence: String,
    /// What is unusual now; `None` when timing is settled and compensation is on.
    pub status: Option<&'static str>,
    /// The driver's own figure is known (it is unknown until the stream's first valid stamp).
    reported: bool,
    /// The longest sentences these figures can turn into while the same output is open, with that
    /// figure and without it: they set the row's height and line breaks.
    longest: [String; 2],
}

/// How many frames in a row timing must be settled before [`ESTIMATING`] goes.
pub(crate) const SETTLED_FRAMES: u32 = 60;

/// Holds [`ESTIMATING`] on screen. The heard record says anew at every audio callback whether it is
/// approximate, and under overload the answer can change each time, faster than it can be read. The
/// status shows at the first approximate record and goes after [`SETTLED_FRAMES`] settled ones in
/// a row, one read per frame. Only what is drawn is held, never the record.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct EstimatingHold {
    left: u32,
    /// The stream generation of the record last read: another stream's records start anew.
    generation: u64,
    /// The last record was settled.
    settled: bool,
}

impl EstimatingHold {
    /// Whether to show the status this frame, `approximate` being what the newest record says and
    /// `generation` its stream's. Nothing is held over from another stream.
    pub(crate) fn shown(&mut self, generation: u64, approximate: bool) -> bool {
        if generation != self.generation {
            *self = EstimatingHold { generation, ..Default::default() };
        }
        self.settled = !approximate;
        self.left = if approximate { SETTLED_FRAMES } else { self.left.saturating_sub(1) };
        self.left > 0
    }

    /// The window must be drawn again soon: settled frames are being counted, and the status goes
    /// at the end of the count. Not while the record is approximate, which can last (always, with
    /// delay compensation off): the window's idle redraw sees it settle.
    pub(crate) fn wants_frame(self) -> bool {
        self.settled && self.left > 0
    }
}

/// The line for the open output, `None` without one (no Player, the silent clock, no record yet).
/// Once per frame: it counts the frames of [`EstimatingHold`].
pub(crate) fn text(app: &mut StudioApp) -> Option<Line> {
    let calibrated = app.player.as_ref().filter(|p| !p.silent).map(|p| p.calibration.is_some());
    let (Some(calibrated), Some(mut latency)) = (calibrated, app.heard.latency) else {
        app.audio_devices.estimating = EstimatingHold::default();
        return None;
    };
    let generation = app.heard.shown.map_or(0, |h| h.generation);
    latency.approximate = app.audio_devices.estimating.shown(generation, latency.approximate);
    let s = app.engine.session();
    Some(line(&latency, calibrated, s.edit.delay_compensation, s.sample_rate.as_f64()))
}

/// The line for the newest heard record's figures: `calibrated` when a loop calibration is stored
/// for the open streams, `compensation_on` the session's delay compensation switch, `rate` the
/// session's sample rate (the compensation is in session samples).
pub(crate) fn line(l: &Latency, calibrated: bool, compensation_on: bool, rate: f64) -> Line {
    let status = if !compensation_on {
        Some(COMPENSATION_OFF)
    } else if l.approximate {
        Some(ESTIMATING)
    } else {
        None
    };
    let pdc = l.compensation as f64 * 1000.0 / rate.max(1.0);
    let device = l.output_delay_ns.map(|ns| ns as f64 / 1_000_000.0);
    // Four digits before the point in every figure, the total's included (which digits, `show`
    // decides); the driver may not have reported its own yet.
    let longest = [Some(4444.4), None].map(|device| sentence(l.provenance, device, 4444.4, calibrated));
    Line { sentence: sentence(l.provenance, device, pdc, calibrated), status, reported: device.is_some(), longest }
}

/// The figures (milliseconds) and where they come from: `device` the output delay the stamps
/// claim, `pdc` the plug-in delay compensation.
fn sentence(provenance: OutputProvenance, device: Option<f64>, pdc: f64, calibrated: bool) -> String {
    let mut text = match (provenance, device) {
        (OutputProvenance::ReportedByDriver, Some(device)) => format!(
            "Output latency {:.1} ms: {device:.1} ms as reported by the driver (not verified) plus {pdc:.1} ms plug-in delay compensation. \
             The playhead follows what Main plays by these figures.",
            device + pdc
        ),
        // Before the stream's first valid stamp the record is approximate (rule 2.4) and there is
        // no driver figure to name yet.
        (OutputProvenance::ReportedByDriver, None) => {
            format!("Output latency {pdc:.1} ms plug-in delay compensation; the driver has not reported its output latency yet.")
        }
        (OutputProvenance::BufferOnly, device) => format!(
            "Output latency at least {:.1} ms: this audio system reports its buffer but not the device's own latency, \
             so the playhead may run ahead of the sound by that latency.",
            device.unwrap_or(0.0) + pdc
        ),
        (OutputProvenance::NotReported, _) => format!(
            "Output latency {pdc:.1} ms plug-in delay compensation; this audio system does not report its output latency, \
             so the playhead may run ahead of the sound by it."
        ),
    };
    if calibrated {
        text.push_str(" Measure times the round trip; it does not separate output from input and is not used here.");
    }
    text
}

/// Where [`show`] drew the line.
pub(crate) struct Shown {
    pub sentence: Rect,
    /// The status text, when there is one.
    pub status: Option<Rect>,
}

/// Draws the line in the width available: the sentence, then the status row. Each takes the height
/// of its tallest form at this width, the status row also while it is empty.
pub(crate) fn show(ui: &mut Ui, line: &Line) -> Shown {
    // Digits can differ in width: the longest forms are measured in the widest.
    let font = egui::FontId::proportional(SIZE);
    let width = |c: char| ui.fonts_mut(|f| f.glyph_width(&font, c));
    let widest = ('0'..='9').max_by(|a, b| width(*a).total_cmp(&width(*b))).unwrap_or('0');
    let longest = line.longest.each_ref().map(|form| form.replace(|c: char| c.is_ascii_digit(), &widest.to_string()));
    let sentence = row(ui, &line.sentence, usize::from(!line.reported), &longest.each_ref().map(String::as_str));
    let status = row(ui, line.status.unwrap_or_default(), usize::from(line.status == Some(COMPENSATION_OFF)), &[ESTIMATING, COMPENSATION_OFF]);
    Shown { sentence, status: line.status.map(|_| status) }
}

/// One row of dim text, as tall as the tallest of `forms`. The text breaks where `forms[like]`,
/// its longest form, breaks, so a figure that changes width never moves a word to another line.
fn row(ui: &mut Ui, text: &str, like: usize, forms: &[&str]) -> Rect {
    let width = ui.available_width();
    let rich = |text: &str| RichText::new(text).color(TOKENS.text_dim).size(SIZE);
    let size = |text: &str| {
        let galley = egui::WidgetText::from(rich(text)).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body);
        galley.size()
    };
    let room = forms.iter().map(|form| size(&broken_like(form, form, |line| size(line).x <= width))).fold(egui::Vec2::ZERO, egui::Vec2::max);
    let text = broken_like(text, forms[like], |line| size(line).x <= width);
    let (cell, _) = ui.allocate_exact_size(room, egui::Sense::hover());
    // A child of its own, so a text shorter than the row does not pull the next row up.
    ui.new_child(egui::UiBuilder::new().max_rect(cell)).add(egui::Label::new(rich(&text)).extend()).rect
}

/// `text` with a line break before each word at which `longest`, the same sentence word for word,
/// needs one to keep every line `fits`.
fn broken_like(text: &str, longest: &str, fits: impl Fn(&str) -> bool) -> String {
    let (mut out, mut line) = (String::new(), String::new());
    for (word, long) in text.split(' ').zip(longest.split(' ')) {
        let next = if line.is_empty() { long.to_owned() } else { format!("{line} {long}") };
        if line.is_empty() || fits(&next) {
            if !line.is_empty() {
                out.push(' ');
            }
            line = next;
        } else {
            out.push('\n');
            line = long.to_owned();
        }
        out.push_str(word);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;
    const PROVENANCES: [OutputProvenance; 3] = [OutputProvenance::ReportedByDriver, OutputProvenance::BufferOnly, OutputProvenance::NotReported];

    fn latency(provenance: OutputProvenance, approximate: bool) -> Latency {
        // 5.3 ms of output delay; 7.1 ms of compensation at 48 kHz is 340.8 samples: 341 gives 7.1.
        Latency { provenance, output_delay_ns: Some(5_300_000), compensation: 341, approximate }
    }

    /// Each form of section 5.1, with a calibration stored, approximate, and with delay compensation
    /// off; no form contains "measured", and "verified" occurs only in "not verified". Base: no
    /// line. Negative control: the estimating status given only when `!approximate` (inverted),
    /// and the status assertions fail.
    #[test]
    fn output_latency_line_states_its_source() {
        let of = |provenance, approximate, calibrated, on| line(&latency(provenance, approximate), calibrated, on, RATE);
        let reported = of(OutputProvenance::ReportedByDriver, false, false, true);
        assert_eq!(
            reported.sentence,
            "Output latency 12.4 ms: 5.3 ms as reported by the driver (not verified) plus 7.1 ms plug-in delay compensation. \
             The playhead follows what Main plays by these figures."
        );
        assert_eq!(reported.status, None);
        let buffer = of(OutputProvenance::BufferOnly, false, false, true);
        assert!(
            buffer.sentence.starts_with("Output latency at least 12.4 ms: this audio system reports its buffer but not the device's own latency"),
            "{buffer:?}"
        );
        let none = of(OutputProvenance::NotReported, false, false, true);
        assert!(
            none.sentence.starts_with("Output latency 7.1 ms plug-in delay compensation; this audio system does not report its output latency"),
            "{none:?}"
        );
        let calibrated = of(OutputProvenance::ReportedByDriver, false, true, true);
        assert!(
            calibrated.sentence.ends_with("Measure times the round trip; it does not separate output from input and is not used here."),
            "{calibrated:?}"
        );
        let estimating = of(OutputProvenance::ReportedByDriver, true, false, true);
        assert_eq!(estimating.status, Some("Estimating: audio timing not settled"));
        let off = of(OutputProvenance::ReportedByDriver, true, false, false);
        assert_eq!(
            off.status,
            Some("Delay compensation off: tracks with latent plug-ins sound later than the playhead"),
            "compensation off says that instead of estimating"
        );
        let no_stamp = line(&Latency { output_delay_ns: None, ..latency(OutputProvenance::ReportedByDriver, true) }, false, true, RATE);
        for l in [&reported, &buffer, &none, &calibrated, &estimating, &off, &no_stamp] {
            let lower = format!("{} {}", l.sentence, l.status.unwrap_or_default()).to_lowercase();
            assert!(!lower.contains("measured"), "{l:?}");
            assert_eq!(lower.matches("verified").count(), lower.matches("not verified").count(), "{l:?}");
            assert!(l.sentence.starts_with("Output latency"), "{l:?}");
        }
        assert!(!exact_zero(&none.sentence) && !exact_zero(&reported.sentence), "the figures are the record's, not zero");
    }

    fn exact_zero(text: &str) -> bool {
        text.starts_with("Output latency 0.0 ms")
    }

    /// The status never reaches the sentence: the same figures read the same whether the position is
    /// approximate and whether compensation is on (#968). Base: the sentence carried both clauses.
    #[test]
    fn the_sentence_is_the_same_whatever_the_status() {
        for provenance in PROVENANCES {
            for calibrated in [false, true] {
                let settled = line(&latency(provenance, false), calibrated, true, RATE);
                for (approximate, on) in [(true, true), (false, false), (true, false)] {
                    let other = line(&latency(provenance, approximate), calibrated, on, RATE);
                    assert_eq!(other.sentence, settled.sentence, "approximate {approximate}, compensation {on}");
                    assert_ne!(other.status, settled.status);
                }
            }
        }
    }

    /// The status shows at once, stays through a flag that flickers, and goes only after
    /// [`SETTLED_FRAMES`] settled frames in a row. Negative control: `approximate` returned as is.
    #[test]
    fn estimating_stays_until_timing_has_been_settled_for_a_run_of_frames() {
        let mut hold = EstimatingHold::default();
        assert!(!hold.shown(1, false), "settled from the start: nothing to hold");
        assert!(hold.shown(1, true), "shown at the first approximate record");
        for frame in 0..600 {
            assert!(hold.shown(1, frame % 7 == 0), "flickering, frame {frame}");
        }
        assert!(hold.shown(1, true));
        for frame in 1..SETTLED_FRAMES {
            assert!(hold.shown(1, false), "settled for {frame} frames");
        }
        assert!(!hold.shown(1, false), "settled for {SETTLED_FRAMES} frames");
        assert!(!hold.shown(1, false));
    }

    /// A new stream starts without the old one's hold. Negative control: the generation ignored.
    #[test]
    fn nothing_is_held_over_from_another_stream() {
        let mut hold = EstimatingHold::default();
        assert!(hold.shown(1, true) && hold.shown(1, false), "held in its own stream");
        assert!(!hold.shown(2, false), "the next stream is settled");
        assert!(hold.shown(2, true) && hold.shown(2, false), "and holds its own");
    }

    /// Frames are asked for only to finish a count: none at rest, none for as long as the record
    /// stays approximate, one after each settled frame until the status goes. Negative control:
    /// asking whenever the status shows.
    #[test]
    fn the_window_is_redrawn_only_while_settled_frames_are_counted() {
        let mut hold = EstimatingHold::default();
        assert!(!hold.wants_frame(), "nothing read yet");
        hold.shown(1, false);
        assert!(!hold.wants_frame(), "settled from the start");
        for frame in 0..600 {
            hold.shown(1, true);
            assert!(!hold.wants_frame(), "approximate, frame {frame}");
        }
        let mut asked = 0;
        while hold.shown(1, false) {
            assert!(hold.wants_frame(), "counting, {asked} asked for");
            asked += 1;
        }
        assert_eq!(asked, SETTLED_FRAMES - 1);
        assert!(!hold.wants_frame(), "the status is gone");
    }

    /// The words stay on their lines when a figure grows, and no line is wider than the room.
    #[test]
    fn a_text_breaks_where_its_longest_form_does() {
        let fits = |line: &str| line.len() <= 12;
        let longest = "at 888.8 ms plus 888.8 ms";
        assert_eq!(broken_like(longest, longest, fits), "at 888.8 ms\nplus 888.8\nms");
        assert_eq!(broken_like("at 1.0 ms plus 2.0 ms", longest, fits), "at 1.0 ms\nplus 2.0\nms");
        assert_eq!(broken_like("", longest, fits), "");
    }

    /// The height the line takes does not depend on its figures, on whether the driver has reported
    /// one, or on the status, at any width the text wraps at (#968), and no text is wider than the
    /// room, up to figures of 9,999.9 ms in all. Negative controls: a row as tall as its own text
    /// only; the longest form with three digits, which lets a line run past the room.
    #[test]
    fn the_height_is_the_same_for_every_figure_and_status() {
        let ctx = egui::Context::default();
        for width in (180..=640).step_by(20) {
            for provenance in PROVENANCES {
                for calibrated in [false, true] {
                    let mut heights = Vec::new();
                    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                        heights.clear();
                        for output_delay_ns in [None, Some(0), Some(2_900_000), Some(12_900_000), Some(488_800_000), Some(4_999_900_000)] {
                            for compensation in [0, 341, 4_800, 23_990, 240_000] {
                                for (approximate, on) in [(false, true), (true, true), (true, false)] {
                                    let l = line(&Latency { provenance, output_delay_ns, compensation, approximate }, calibrated, on, RATE);
                                    let used = ui.vertical(|ui| {
                                        ui.set_max_width(width as f32);
                                        show(ui, &l)
                                    });
                                    let right = used.response.rect.min.x + width as f32;
                                    let texts = [Some(used.inner.sentence), used.inner.status];
                                    let widest = texts.into_iter().flatten().map(|r| r.max.x).fold(0.0, f32::max);
                                    assert!(widest <= right + 0.01, "{l:?} at {width}: ends at {widest}, the room at {right}");
                                    heights.push(used.response.rect.height());
                                }
                            }
                        }
                    });
                    out.textures_delta.clear();
                    assert!(heights[0] > 20.0, "two rows are drawn: {}", heights[0]);
                    assert!(heights.iter().all(|h| (h - heights[0]).abs() < 0.01), "{provenance:?} at {width}: {heights:?}");
                }
            }
        }
    }
}
