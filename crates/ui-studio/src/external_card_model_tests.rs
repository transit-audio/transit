//! The External Instrument card's geometry and words (the accepted design): the rows against the
//! redline, and the status row and device line of every state in the wording table.

use super::*;
use egui::{pos2, vec2};
use transit_playback::external_probe::MeasureError;

fn card() -> Rect {
    Rect::from_min_size(pos2(100.0, 50.0), vec2(CARD_W, CARD_H))
}

fn local(r: Rect) -> [f32; 4] {
    [r.min.x - 100.0, r.min.y - 50.0, r.max.x - 100.0, r.max.y - 50.0]
}

fn record(rate: u32, buffer: u32, frames: u32) -> ExternalLatency {
    ExternalLatency {
        port_id: String::new(),
        port_name: "MODEL D".into(),
        ret: "In 1".into(),
        rate,
        buffer,
        frames,
        spread_frames: 19,
        notes: 8,
        measured_at: 1_797_206_400,
        input_device: String::new(),
        input_ports: Vec::new(),
        device_rate: 0,
        normalized_frames: None,
        unsteady: false,
    }
}

/// The redline (points at 1x, from the card's top-left): rows at y 28, 56, 84, 112, 140, 168, 22
/// high; the label column x 10 to 62, the control column x 70 to 294; the value fields 104 at x 70;
/// Measure 112 at x 182.
#[test]
fn the_rows_follow_the_redline() {
    let rows = Rows::of(card(), card().min.y + 22.0);
    assert_eq!(local(rows.out_label), [10.0, 28.0, 62.0, 50.0]);
    assert_eq!(local(rows.out), [70.0, 28.0, 294.0, 50.0]);
    assert_eq!(local(rows.ret), [70.0, 56.0, 294.0, 78.0]);
    assert_eq!(local(rows.latency), [70.0, 84.0, 174.0, 106.0]);
    assert_eq!(local(rows.measure), [182.0, 84.0, 294.0, 106.0]);
    assert_eq!(local(rows.status_glyph), [10.0, 112.0, 62.0, 134.0]);
    assert_eq!(local(rows.status), [70.0, 112.0, 294.0, 134.0]);
    assert_eq!(local(rows.gain), [70.0, 140.0, 174.0, 162.0]);
    assert_eq!(local(rows.line), [70.0, 168.0, 294.0, 190.0]);
    for (i, a) in rows.all().iter().enumerate() {
        assert!(card().contains_rect(*a), "row part {i} inside the card");
        for b in &rows.all()[i + 1..] {
            assert!(a.intersect(*b).area() <= 0.0 || !a.intersects(*b), "{a:?} and {b:?} overlap");
        }
    }
    // The bottom row ends on the body's 10 of padding.
    assert_eq!(card().max.y - rows.line.max.y, 10.0);
}

#[test]
fn the_device_states_say_what_is_missing() {
    let l = status(&Status::NoDevice);
    assert_eq!((l.short.as_str(), l.severity), ("No audio device", None));
    let l = status(&Status::NoPortChosen);
    assert_eq!((l.short.as_str(), l.hover.as_str(), l.severity), ("Not playing: no MIDI port", "No MIDI port: choose one in MIDI Out.", None));
    let l = status(&Status::PortMissing("MODEL D"));
    assert_eq!((l.short.as_str(), l.severity), ("MODEL D missing: notes are not sent", Some(Severity::Error)));
    assert_eq!(l.hover, "MODEL D missing: notes are not sent (it comes back when the port returns).");
    let l = status(&Status::NoReturn);
    assert_eq!((l.short.as_str(), l.severity), ("Silent: no return input", None));
    let l = status(&Status::ReturnMissing("In 3"));
    assert_eq!((l.short.as_str(), l.severity), ("Return In 3 is not on this interface", Some(Severity::Error)));
    let l = status(&Status::NoDuplex);
    assert_eq!((l.short.as_str(), l.severity), ("No audio input: needs a duplex device", Some(Severity::Error)));
    let l = status(&Status::NotMonitored("Why."));
    assert_eq!((l.short.as_str(), l.hover.as_str(), l.severity), ("Silent: the input is not monitored", "Why.", Some(Severity::Error)));
}

/// Open question 4, answered: "Not measured" is a warning.
#[test]
fn not_measured_is_a_warning_that_names_the_consequence() {
    let l = status(&Status::Unmeasured);
    assert_eq!((l.short.as_str(), l.severity, l.action), ("Not measured: the synth sounds late", Some(Severity::Warning), None));
    assert!(l.hover.contains("recordings and prints of it land late"), "{}", l.hover);
}

#[test]
fn a_current_measurement_reads_in_samples_with_its_rate_and_buffer() {
    let m = record(48_000, 128, 955);
    let l = status(&Status::Playing { origin: Origin::Measured { frames: 955, m: &m, hint: None }, rate: 48_000, buffer: Some(128) });
    assert_eq!((l.short.as_str(), l.severity, l.action), ("Measured \u{b7} 955 samples \u{b7} 48 kHz / 128", None, None));
    assert_eq!(
        l.hover,
        "Measured 19.9 ms (955 samples) on 2026-12-14 at 48 kHz / 128, spread 0.4 ms, 8 of 8 notes. transit delays the rest of the mix by this much so the synth lands in time."
    );
    let l = status(&Status::Playing {
        origin: Origin::Measured { frames: 955, m: &m, hint: Some(LatencyHint::MeasureAgain) },
        rate: 48_000,
        buffer: Some(128),
    });
    assert_eq!((l.short.as_str(), l.severity), ("Device rate changed: measure again", Some(Severity::Warning)));
    let l = status(&Status::Playing {
        origin: Origin::Measured { frames: 955, m: &m, hint: Some(LatencyHint::TimingChanged) },
        rate: 48_000,
        buffer: Some(128),
    });
    assert_eq!((l.short.as_str(), l.severity), ("Timing changed: stop at 1x", Some(Severity::Warning)));
    assert!(l.hover.ends_with("Stop at 1x, then measure again."), "{}", l.hover);
}

/// Task line 1: the stale buffer line is short enough to read whole ("/ 1" was the clipped tail of
/// "/ 128"); the whole sentence is the hover.
#[test]
fn a_stale_measurement_says_what_changed_first() {
    let m = record(48_000, 64, 955);
    let at = |rate, buffer| status(&Status::Playing { origin: Origin::Stale { m: &m }, rate, buffer });
    let l = at(48_000, Some(128));
    assert_eq!((l.short.as_str(), l.severity), ("Buffer now 128, measured at 64", Some(Severity::Warning)));
    assert!(l.hover.starts_with("Measured at 48 kHz / 64, now 48 kHz / 128. The 64 figure is still used"), "{}", l.hover);
    assert_eq!(at(44_100, Some(64)).short, "Rate now 44.1 kHz, measured at 48");
    assert!(at(44_100, Some(64)).hover.contains("rescaled to the new rate"));
    assert_eq!(at(44_100, Some(128)).short, "Rate and buffer changed since measuring");
}

/// Open question 1, answered: a manual value stays in force; a kept measured figure is offered in
/// place as "Use 19.9 ms".
#[test]
fn a_manual_value_offers_the_kept_measured_figure() {
    let m = record(48_000, 128, 955);
    let l = status(&Status::Playing {
        origin: Origin::Manual { frames: 960, kept: Some((955, &m)), timing_changed: false },
        rate: 48_000,
        buffer: Some(128),
    });
    assert_eq!((l.short.as_str(), l.severity), ("Manual \u{b7} 960 samples", None));
    assert_eq!(l.action, Some(Action::Use { ms: "19.9".into() }));
    assert_eq!(l.action.as_ref().unwrap().label(), "Use 19.9 ms");
    assert_eq!(l.action.as_ref().unwrap().hover(), "Clear the manual latency and use the measured 19.9 ms");
    assert_eq!(l.hover, "Set by hand. The measured 19.9 ms (2026-12-14, 48 kHz / 128) is kept but not used.");
    let alone =
        status(&Status::Playing { origin: Origin::Manual { frames: 960, kept: None, timing_changed: false }, rate: 48_000, buffer: Some(128) });
    assert_eq!((alone.short.as_str(), alone.hover.as_str(), alone.action), ("Manual \u{b7} 960 samples", "Set by hand.", None));
    let timing =
        status(&Status::Playing { origin: Origin::Manual { frames: 960, kept: None, timing_changed: true }, rate: 48_000, buffer: Some(128) });
    assert_eq!((timing.short.as_str(), timing.severity), ("Timing changed: stop at 1x", Some(Severity::Warning)));
    assert!(timing.hover.ends_with("then check the manual latency."), "{}", timing.hover);
}

#[test]
fn measuring_and_its_outcomes() {
    let l = status(&Status::Measuring { note: 3, of: 8 });
    assert_eq!((l.short.as_str(), l.severity), ("Measuring\u{2026} 3 / 8", None));
    assert_eq!(l.hover, "Playing note 3 of 8 on the synth; the bar is the return's level. Cancel releases the note and stores nothing.");
    let spread = status(&Status::Outcome { short: "Spread 1.3 ms is high: not stored", text: "22.1 ms.", error: false, keep: true });
    assert_eq!((spread.severity, spread.action), (Some(Severity::Warning), Some(Action::Keep)));
    assert_eq!(spread.hover, "22.1 ms. Keep stores it anyway; Measure again tries again.");
    let failed = status(&Status::Outcome { short: "The return clipped", text: "The return clipped: lower it.", error: true, keep: false });
    assert_eq!(
        (failed.short.as_str(), failed.hover.as_str(), failed.severity),
        ("The return clipped", "The return clipped: lower it.", Some(Severity::Error))
    );
    let cancelled =
        status(&Status::Outcome { short: "Measurement cancelled", text: "Measurement cancelled. Nothing was stored.", error: false, keep: false });
    assert_eq!(cancelled.severity, None);
    assert_eq!(error_short(&MeasureError::NoSound { found: 0, sent: 8 }, "In 1"), "No sound came back on In 1");
    assert_eq!(error_short(&MeasureError::NotQuiet { peak: 0.5 }, "In 1"), "The return was not quiet first");
    assert_eq!(error_short(&MeasureError::DeviceLost, "In 1"), "The audio device went away");
    assert_eq!(error_short(&MeasureError::InputAlignmentChanged { first: 1, last: 2 }, "In 1"), "Input alignment changed: measure again");
}

#[test]
fn a_figure_measured_elsewhere_is_a_warning() {
    let l = status(&Status::Elsewhere("Measured through another input"));
    assert_eq!((l.short.as_str(), l.severity), ("Measured through another input", Some(Severity::Warning)));
    assert!(l.hover.starts_with("That figure is not used here"));
}

#[test]
fn the_device_line_puts_a_muted_input_before_the_echo_note() {
    assert_eq!(device_line(None, None), None);
    let echo = device_line(None, Some("MODEL D")).unwrap();
    assert_eq!((echo.short.as_str(), echo.severity, echo.action), ("Echo off: MODEL D is also this track's input", None, None));
    assert!(echo.hover.ends_with("Allow echo in the MIDI Out menu."));
    let muted = device_line(Some("MODEL D"), Some("MODEL D")).unwrap();
    assert_eq!((muted.short.as_str(), muted.severity), ("MODEL D input muted: MIDI loop", Some(Severity::Warning)));
    assert_eq!(muted.action, Some(Action::Reenable { port: "MODEL D".into() }));
    assert_eq!(muted.action.unwrap().hover(), "Unmute MODEL D's input; the feedback detector keeps watching it");
}

/// The field shows the figure in use, in force or faint (Figure in force).
#[test]
fn the_latency_field_shows_the_figure_in_use() {
    assert_eq!(figure(Some(20.0), Some(960), 48_000, true), Figure { text: "20.0".into(), in_force: true });
    assert_eq!(figure(Some(12.34), None, 48_000, true).text, "12.34");
    assert_eq!(figure(None, Some(955), 48_000, true), Figure { text: "19.9".into(), in_force: true });
    assert_eq!(figure(None, Some(955), 48_000, false), Figure { text: "19.9".into(), in_force: false }, "a stored figure not in force is faint");
    assert_eq!(figure(None, None, 48_000, true), Figure { text: "0.0".into(), in_force: false }, "no figure: a default, faint");
    assert_eq!((measure_label(true, true), measure_label(false, true), measure_label(false, false)), ("Cancel", "Measure again", "Measure"));
}

/// A failed or cancelled outcome offers Dismiss; one waiting for Keep offers Keep only.
#[test]
fn a_past_attempts_outcome_offers_dismiss() {
    let failed = status(&Status::Outcome { short: "The return clipped", text: "The return clipped: lower it.", error: true, keep: false });
    assert_eq!(failed.action, Some(Action::Dismiss));
    assert_eq!(Action::Dismiss.label(), "Dismiss");
    let cancelled = status(&Status::Outcome { short: "Measurement cancelled", text: "Cancelled.", error: false, keep: false });
    assert_eq!(cancelled.action, Some(Action::Dismiss));
    let spread = status(&Status::Outcome { short: "Spread", text: "22.1 ms.", error: false, keep: true });
    assert_eq!(spread.action, Some(Action::Keep));
}

/// The status row's precedence (`rank`'s list), each adjacent pair in both orders: the higher
/// always shows.
#[test]
fn the_status_rows_precedence_holds_for_each_adjacent_pair() {
    let m = record(48_000, 64, 955);
    let stale = Status::Playing { origin: Origin::Stale { m: &m }, rate: 48_000, buffer: Some(128) };
    let rate_hint =
        Status::Playing { origin: Origin::Measured { frames: 955, m: &m, hint: Some(LatencyHint::MeasureAgain) }, rate: 48_000, buffer: Some(64) };
    let timing = Status::Playing { origin: Origin::Manual { frames: 960, kept: None, timing_changed: true }, rate: 48_000, buffer: Some(64) };
    let failed = Status::Outcome { short: "The return clipped", text: "The return clipped.", error: true, keep: false };
    let keep = Status::Outcome { short: "Spread", text: "Spread.", error: false, keep: true };
    let measured = Status::Playing { origin: Origin::Measured { frames: 955, m: &m, hint: None }, rate: 48_000, buffer: Some(64) };
    let manual = Status::Playing { origin: Origin::Manual { frames: 960, kept: None, timing_changed: false }, rate: 48_000, buffer: Some(64) };
    // Each tier, with every member (the tiers of `rank`, highest first).
    let tiers: Vec<Vec<Status<'_>>> = vec![
        vec![Status::Measuring { note: 1, of: 8 }],
        vec![Status::NoDevice],
        vec![Status::NoPortChosen, Status::PortMissing("MODEL D")],
        vec![Status::NoReturn, Status::ReturnMissing("In 9"), Status::NoDuplex, Status::NotMonitored("Why.")],
        vec![stale, rate_hint, timing],
        vec![failed, keep],
        vec![Status::Unmeasured, Status::Elsewhere("Measured through another input"), measured, manual],
    ];
    for (i, pair) in tiers.windows(2).enumerate() {
        for hi in &pair[0] {
            for lo in &pair[1] {
                assert_eq!(pick([hi.clone(), lo.clone()]).as_ref(), Some(hi), "tier {i} over tier {} ({hi:?} over {lo:?})", i + 1);
                assert_eq!(pick([lo.clone(), hi.clone()]).as_ref(), Some(hi), "tier {i} over tier {} in either order", i + 1);
            }
        }
    }
    assert_eq!(pick(Vec::<Status<'_>>::new()), None);
}
