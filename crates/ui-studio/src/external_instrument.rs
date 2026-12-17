//! The External Instrument in the device chain (ADR 0020): picked from the instrument menu, it is
//! the instrument card of a track that plays a hardware synth. The card chooses the return input
//! path, its gain and the latency set by hand, measures the latency (slice 2,
//! [`crate::external_measure`]), and its bottom line says what the device is doing and where its
//! latency comes from (decisions 4 and 7). The MIDI port and channel stay on the mixer strip's Out
//! button (#61). Every change is one `instrument.external` command, one undo step.

use crate::StudioApp;
use serde_json::{Value, json};
use transit_mix::{ExternalReport, ExternalState};
#[cfg(test)]
use transit_model::ExternalInstrument;
use transit_model::{IoDirection, MAX_EXTERNAL_LATENCY_MS, TrackId};

/// What the instrument menu's entry reads.
pub const MENU_LABEL: &str = "External Instrument";

/// What the device card's state line says for `report` (the plan's view of the device),
/// `live` (an audio device is open), and `port` (`None`: a port is chosen and present; else its
/// label when missing, or an empty string when none is chosen), and whether it is a warning (a
/// measurement of another rate or buffer in use). `rate` converts frames to ms and `buffer` is
/// the open device's, against which a measurement is "measure again"; `timing` the rate the device
/// runs at and the input's alignment, against which a measurement is "measure again at this rate"
/// or "timing changed" (#709). While the term is in force the line shows the term figure.
#[must_use]
pub fn state_line(
    report: Option<&ExternalReport>,
    live: bool,
    port: Option<&str>,
    rate: u32,
    buffer: Option<u32>,
    timing: crate::hardware_ui::Timing,
) -> (String, bool) {
    if !live {
        return ("No audio device".into(), false);
    }
    if let Some(r) = report
        && r.state == ExternalState::Ready
        && port.is_none()
        && let (Some(frames), Some(source)) = (r.latency, r.source.as_ref())
    {
        let frames = if timing.alignment == transit_model::Alignment::Valid { r.aligned_latency.unwrap_or(frames) } else { frames };
        return crate::external_measure::latency_text(frames, source, rate, buffer, timing);
    }
    (plain_state(report, port, rate), false)
}

/// The card's state when the chain was measured only through another input than the one open
/// (or one whose identity is not established): the figure is not used.
pub const MEASURE_AGAIN_INPUT: &str = "Measure again: measured through another input";
/// The same when the figure was stored before inputs were recorded (its input is unknown).
pub const MEASURE_AGAIN_UNKNOWN: &str = "Measure again: measured through an unknown input";
/// The same, measured through this JACK virtual input over other ports than it has now.
pub const MEASURE_AGAIN_PORTS: &str = "Measure again: measured through other ports of this input";

fn plain_state(report: Option<&ExternalReport>, port: Option<&str>, rate: u32) -> String {
    match port {
        Some("") => return "No MIDI port: choose one on the Out button".into(),
        Some(name) => return format!("{name} missing: notes are not sent"),
        None => {}
    }
    let Some(r) = report else { return String::new() };
    match r.state {
        ExternalState::NoReturn => "Choose the return input".into(),
        ExternalState::MissingReturn => format!("Return {} is not on this interface", r.ret),
        // The input opens whenever a return path is set, so this is a device with no input, a failed open or one still in flight.
        ExternalState::NoInput => "No audio input open: needs a duplex device".into(),
        ExternalState::Unmeasured => "Not measured: notes sound late by the round trip".into(),
        // The port state comes from the output thread, not the plan.
        ExternalState::NoPort => "No MIDI port: choose one on the Out button".into(),
        ExternalState::Ready => r.latency.map_or_else(String::new, |f| format!("Manual: {:.1} ms", crate::hardware_ui::ms(f, rate))),
    }
}

/// The text of the manual latency for `e`: the value in ms, written exactly (`12.34`, where one
/// decimal would read `12.3`), empty when unset (#778). The card's field shows it while a manual
/// value is set ([`crate::external_card_model::figure`] writes it the same way).
#[cfg(test)]
#[must_use]
pub fn manual_text(e: &ExternalInstrument) -> String {
    e.manual_ms().map_or_else(String::new, crate::fine::exact_text)
}

/// The text of the Gain field for a gain of `db` (the drag value's own `f64`, which holds the
/// stored `f32`): written exactly (`-12.34`, where the field's one decimal would read `-12.3` and
/// write that back when the field was left without typing) (#778).
#[must_use]
pub fn gain_text(db: f64) -> String {
    crate::fine::exact_text(db as f32)
}

/// The `manual_ms` a typed field means: empty clears it, a number in range sets it; `None` for text
/// that is neither (nothing is sent).
#[must_use]
pub fn parse_manual(text: &str) -> Option<Value> {
    let t = text.trim().trim_end_matches("ms").trim();
    if t.is_empty() {
        return Some(Value::Null);
    }
    t.parse::<f32>().ok().filter(|ms| ms.is_finite() && (0.0..=MAX_EXTERNAL_LATENCY_MS).contains(ms)).map(|ms| json!(ms))
}

impl StudioApp {
    /// Every External Instrument of the session as this machine and device see it, with the ports
    /// the MIDI output thread reports missing.
    pub fn external_reports(&self) -> Vec<ExternalReport> {
        // The table as the plan reads it: with the buffer the open device runs, which picks the
        // measurement of this key (ADR 0020 decision 5).
        let mut io = self.engine.io_map().clone();
        io.buffer = self.device_buffer();
        // And the rate the device runs at: a figure with term provenance gets its running term.
        io.device_rate = self.device_rate();
        #[cfg(test)]
        let duplex = self.external_measure.fake.is_some() || self.player.as_ref().is_some_and(|p| p.duplex());
        #[cfg(not(test))]
        let duplex = self.player.as_ref().is_some_and(|p| p.duplex());
        let view = crate::midi_output::OutputView::read(self.player.as_ref());
        let s = self.engine.session();
        let missing: Vec<TrackId> = s.tracks.iter().filter(|t| view.missing(t.id, &t.midi_output)).map(|t| t.id).collect();
        transit_mix::external_report(s, &io, io.inputs, duplex, s.sample_rate.hz(), &missing)
    }

    /// Put an External Instrument in `t`'s instrument slot, returning on the machine's first input
    /// path. The port and channel the track already sends to stay.
    pub fn set_external_instrument(&mut self, t: TrackId) -> Result<Value, String> {
        if self.engine.session().track(t).is_some_and(|tr| tr.external_instrument().is_some()) {
            return Ok(json!({"unchanged": true}));
        }
        let key = (t, transit_mix::INSTRUMENT_SLOT);
        if let Some(p) = &self.player {
            self.player_requests.result(&mut self.status, p.close_editor(key.0, key.1)).ok_or_else(|| self.status.last_text())?;
        }
        self.ui.plugin_windows.retain(|k| *k != key);
        self.editors.retain(|e| e.key != key);
        let ret = self.engine.io_map().paths_of(IoDirection::Input).next().map(|p| p.name.clone()).unwrap_or_default();
        let r = self.run("instrument.external", json!({"track": t.0, "return": ret}));
        if r.is_ok() {
            self.reveal_device(t, crate::devices_row::Reveal::Instrument);
        }
        r
    }

    /// Change one or more of the device's fields (`return`, `gain_db`, `manual_ms`).
    pub fn edit_external_instrument(&mut self, t: TrackId, mut change: Value) -> Result<Value, String> {
        change["track"] = json!(t.0);
        self.run("instrument.external", change)
    }
}

impl StudioApp {
    /// An audio device is open (a test's fake Measure counts as one).
    pub(crate) fn external_live(&self) -> bool {
        #[cfg(test)]
        if self.external_measure.fake.is_some() {
            return true;
        }
        self.player.as_ref().is_some_and(|p| !p.silent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_text(report: Option<&ExternalReport>, live: bool, port: Option<&str>, rate: u32, buffer: Option<u32>) -> String {
        state_line(report, live, port, rate, buffer, crate::hardware_ui::Timing::default()).0
    }

    fn report(state: ExternalState, latency: Option<u32>) -> ExternalReport {
        let source = latency.map(|_| transit_model::ExternalSource::Manual);
        ExternalReport { track: TrackId(1), ret: "In 1".into(), state, latency, aligned_latency: latency, source }
    }

    #[test]
    fn the_state_line_names_each_missing_part_first_the_device_then_the_port_then_the_return() {
        let ready = report(ExternalState::Ready, Some(936));
        assert_eq!(state_text(Some(&ready), true, None, 48_000, Some(64)), "Manual: 19.5 ms");
        assert_eq!(state_text(Some(&ready), false, None, 48_000, Some(64)), "No audio device");
        assert_eq!(state_text(Some(&ready), true, Some("MODEL D"), 48_000, Some(64)), "MODEL D missing: notes are not sent");
        assert_eq!(state_text(Some(&ready), true, Some(""), 48_000, Some(64)), "No MIDI port: choose one on the Out button");
        assert_eq!(
            state_text(Some(&report(ExternalState::MissingReturn, None)), true, None, 48_000, Some(64)),
            "Return In 1 is not on this interface"
        );
        assert_eq!(
            state_text(Some(&report(ExternalState::NoInput, None)), true, None, 48_000, Some(64)),
            "No audio input open: needs a duplex device"
        );
        assert_eq!(
            state_text(Some(&report(ExternalState::Unmeasured, None)), true, None, 48_000, Some(64)),
            "Not measured: notes sound late by the round trip"
        );
    }

    #[test]
    fn the_latency_field_clears_on_empty_and_refuses_what_is_not_a_latency() {
        assert_eq!(parse_manual(""), Some(Value::Null));
        assert_eq!(parse_manual(" 19.5 ms"), Some(json!(19.5)));
        assert_eq!(parse_manual("20"), Some(json!(20.0)));
        assert_eq!(parse_manual("600"), None);
        assert_eq!(parse_manual("-1"), None);
        assert_eq!(parse_manual("abc"), None);
        let e = ExternalInstrument { ret: "In 1".into(), gain_db: 0.0, manual_ms: Some(19.5) };
        assert_eq!(manual_text(&e), "19.5");
        assert_eq!(manual_text(&ExternalInstrument::default()), "");
    }
}
