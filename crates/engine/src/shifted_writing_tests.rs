use super::*;

const ALL: [ShiftOutlook; 5] =
    [ShiftOutlook::KnownZero, ShiftOutlook::Possible, ShiftOutlook::Latched(0), ShiftOutlook::Latched(2_400), ShiftOutlook::Latched(-1)];

fn take(outlook: ShiftOutlook) -> ShiftedTake {
    ShiftedTake { outlook, press_lead: 0 }
}

/// A take that may be shifted refuses writing on every lane (no Volume, trim or Mute exemption);
/// a known zero shift (or a latched 0) refuses nothing.
#[test]
fn writing_is_refused_exactly_when_the_take_may_be_shifted() {
    let got: Vec<bool> = ALL.iter().map(|o| refuses_writing(take(*o))).collect();
    assert_eq!(got, vec![false, true, false, true, true]);
    // The default, what every take is before activation, refuses nothing.
    assert!(!refuses_writing(ShiftedTake::default()));
}

/// The refusal of a write names the lane and the track, only when refused.
#[test]
fn the_write_refusal_names_the_lane_and_the_track() {
    for lane in ["Volume", "Pan", "Mute", "Trim", "Send 1 Level", "Cutoff"] {
        let shifted = take(ShiftOutlook::Possible);
        assert_eq!(
            writing_refusal(shifted, lane, "Vocals").as_deref(),
            Some(format!("{lane} automation can't be written on Vocals while recording a shifted take. Your recording is still running.").as_str())
        );
        assert_eq!(writing_refusal(take(ShiftOutlook::Latched(0)), lane, "Vocals"), None);
    }
}

/// The capture interval: an active write always conflicts; a write that ended conflicts only
/// inside the press lead before the press, `[press - press_lead, press]` (both edges included); no
/// write never conflicts.
#[test]
fn a_write_conflicts_inside_the_retained_capture_interval_only() {
    let press = 48_000;
    let rows = [
        // (active, last written, press lead, conflicts)
        (true, None, 0, true),
        (true, Some(1_000), 0, true),
        (false, None, 9_600, false),
        (false, Some(47_999), 0, false),
        (false, Some(48_000), 0, true),
        (false, Some(38_400), 9_600, true),
        (false, Some(38_399), 9_600, false),
        (false, Some(30_000), 9_600, false),
        (false, Some(10), 96_000, true),
        (false, Some(47_000), -5, false),
        // Upper edge: a write that ended later in the timeline than the press (written in an
        // earlier lap of a loop, or before a backward locate) is outside the interval.
        (false, Some(48_000), 9_600, true),
        (false, Some(48_001), 9_600, false),
        (false, Some(60_000), 96_000, false),
    ];
    for (active, last, lead, want) in rows {
        assert_eq!(conflicts_with_capture(active, last, press, lead), want, "active {active}, last {last:?}, lead {lead}");
    }
}

/// The notice names the track (or tracks), says what is unavailable and when, that the recording
/// continues, and how to resolve it; no internal term.
#[test]
fn the_notice_says_what_is_unavailable_where_and_how_to_resolve_it() {
    assert_eq!(
        writing_unavailable(&["Vocals".into()]),
        "Automation writing is unavailable on Vocals during latency-compensated recording. The recording continues: write automation on this track after recording stops."
    );
    assert_eq!(
        writing_unavailable(&["Vocals".into(), "Guitar".into()]),
        "Automation writing is unavailable on Vocals and Guitar during latency-compensated recording. The recording continues: write automation on these tracks after recording stops."
    );
    assert!(!writing_unavailable(&["Vocals".into()]).contains("shifted"));
}
