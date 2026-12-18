//! The Audio Devices Output latency line (ADR 0072 section 5.1): read-only, in the Calibration
//! line's dim text, saying how far the playhead follows what Main plays and where each figure
//! comes from. No form says measured, and "verified" appears only in "not verified".

use crate::StudioApp;
use crate::host::heard::Latency;
use transit_playback::OutputProvenance;

/// The line for the open output, `None` without one (no Player, the silent clock, no record yet).
pub(crate) fn text(app: &StudioApp) -> Option<String> {
    let p = app.player.as_ref().filter(|p| !p.silent)?;
    let latency = app.heard.latency?;
    let s = app.engine.session();
    Some(line(&latency, p.calibration.is_some(), s.edit.delay_compensation, s.sample_rate.as_f64()))
}

/// The line for the newest heard record's figures: `calibrated` when a loop calibration is stored
/// for the open streams, `compensation_on` the session's delay compensation switch, `rate` the
/// session's sample rate (the compensation is in session samples).
pub(crate) fn line(l: &Latency, calibrated: bool, compensation_on: bool, rate: f64) -> String {
    let ms = |samples: u64| samples as f64 * 1000.0 / rate.max(1.0);
    let pdc = ms(l.compensation);
    let device = l.output_delay_ns.map(|ns| ns as f64 / 1_000_000.0);
    let mut text = match (l.provenance, device) {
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
    if !compensation_on {
        text.push_str(" (delay compensation off: tracks with latent plug-ins sound later than the playhead)");
    } else if l.approximate {
        text.push_str(" (estimating: audio timing not settled)");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn latency(provenance: OutputProvenance, approximate: bool) -> Latency {
        // 5.3 ms of output delay; 7.1 ms of compensation at 48 kHz is 340.8 samples: 341 gives 7.1.
        Latency { provenance, output_delay_ns: Some(5_300_000), compensation: 341, approximate }
    }

    /// Each form of section 5.1, with a calibration stored, approximate, and with delay compensation
    /// off; no form contains "measured", and "verified" occurs only in "not verified". Base: no
    /// line. Negative control: the approximate suffix pushed only when `!approximate` (inverted),
    /// and the "(estimating" assertion fails.
    #[test]
    fn output_latency_line_states_its_source() {
        let rate = 48_000.0;
        let reported = line(&latency(OutputProvenance::ReportedByDriver, false), false, true, rate);
        assert_eq!(
            reported,
            "Output latency 12.4 ms: 5.3 ms as reported by the driver (not verified) plus 7.1 ms plug-in delay compensation. \
             The playhead follows what Main plays by these figures."
        );
        let buffer = line(&latency(OutputProvenance::BufferOnly, false), false, true, rate);
        assert!(
            buffer.starts_with("Output latency at least 12.4 ms: this audio system reports its buffer but not the device's own latency"),
            "{buffer}"
        );
        let none = line(&latency(OutputProvenance::NotReported, false), false, true, rate);
        assert!(none.starts_with("Output latency 7.1 ms plug-in delay compensation; this audio system does not report its output latency"), "{none}");
        let calibrated = line(&latency(OutputProvenance::ReportedByDriver, false), true, true, rate);
        assert!(calibrated.ends_with("Measure times the round trip; it does not separate output from input and is not used here."), "{calibrated}");
        let estimating = line(&latency(OutputProvenance::ReportedByDriver, true), false, true, rate);
        assert!(estimating.ends_with("(estimating: audio timing not settled)"), "{estimating}");
        let off = line(&latency(OutputProvenance::ReportedByDriver, true), false, false, rate);
        assert!(off.ends_with("(delay compensation off: tracks with latent plug-ins sound later than the playhead)"), "{off}");
        assert!(!off.contains("estimating"), "compensation off says that instead of estimating");
        let no_stamp = line(&Latency { output_delay_ns: None, ..latency(OutputProvenance::ReportedByDriver, true) }, false, true, rate);
        for text in [&reported, &buffer, &none, &calibrated, &estimating, &off, &no_stamp] {
            let lower = text.to_lowercase();
            assert!(!lower.contains("measured"), "{text}");
            assert_eq!(lower.matches("verified").count(), lower.matches("not verified").count(), "{text}");
            assert!(text.starts_with("Output latency"), "{text}");
        }
        assert!(!exact_zero(&none) && !exact_zero(&reported), "the figures are the record's, not zero");
    }

    fn exact_zero(text: &str) -> bool {
        text.starts_with("Output latency 0.0 ms")
    }
}
