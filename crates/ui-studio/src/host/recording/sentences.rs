//! The status line's sentences of a recording pass (moved from `host/recording.rs` for the file-size
//! budget; unchanged).

/// What the pass's report says FIRST of a refused recording start (the placement design's option
/// (b)), in the landed refused-pass shape (the recording-start merge ruling of 2026-12-17, one
/// outcome, one report): that the recording was kept but not placed, in the refusal's own words;
/// with MIDI of the same pass placed, that it is the AUDIO that was not placed; nothing captured,
/// or what could not be kept. Each kept file's path follows once, as its recording notice, and
/// every warning prepared for the pass after that.
pub(crate) fn refused_start_note(u: &transit_playback::record::Unplaced, midi_placed: bool) -> String {
    let mut note = match (u.kept.is_empty(), midi_placed) {
        (false, false) => format!("{}.", transit_engine::takes::pass::refused_note(&u.reason)),
        (false, true) => format!("Audio kept but not placed: {}. The MIDI was placed.", u.reason),
        (true, false) => format!("Recording not placed: {}.", u.reason),
        (true, true) => format!("Audio not placed: {}. The MIDI was placed.", u.reason),
    };
    if u.kept.is_empty() && u.lost.is_empty() {
        note.push_str(" No audio had been captured for the take.");
    }
    note.push_str(&lost_note(u));
    note
}

/// The kept audio that could not be written: " Captured audio could not be kept: why." for each.
pub(crate) fn lost_note(u: &transit_playback::record::Unplaced) -> String {
    u.lost.iter().map(|(_, why)| format!(" Captured audio could not be kept: {why}.")).collect()
}

/// The takes of `u` are not the pass's: others of it are `placed`, and only the disk kept these from
/// being. No start was refused, so none is said to be.
pub(crate) fn beside_placed(u: &transit_playback::record::Unplaced, placed: &[transit_model::ClipId]) -> bool {
    !placed.is_empty() && u.reason == transit_playback::record::start::TAKE_FAILED
}

/// What a notice says of a part of a take that is not in its file, `placed` or not.
pub(crate) fn apart_notice(a: &transit_playback::record::Apart, placed: bool) -> transit_engine::recording_notice::Apart {
    transit_engine::recording_notice::Apart {
        placed,
        beginning: a.part == transit_playback::record::Part::Beginning,
        frames: a.frames,
        rate: a.rate,
        file: a.file.clone(),
        held: a.held,
        known: a.known,
    }
}

/// What the status line says, while recording, of a start that cannot be placed (#846): `why` (a
/// whole sentence), and that the recording goes on. The tracks are named: the MIDI of the same pass
/// or another take may be a different matter. `midi`: the MIDI tracks that record nothing, for a
/// start that failed (nothing times their events without one).
pub(crate) fn still_recording_note(why: &str, tracks: &[String], midi: &[String]) -> String {
    let on = if tracks.is_empty() { String::new() } else { format!(" on {}", tracks.join(", ")) };
    let midi = if midi.is_empty() { String::new() } else { format!(" The MIDI on {} is not being recorded.", midi.join(", ")) };
    format!("{why} The audio{on} is still being recorded: Stop keeps it, not placed.{midi}")
}

/// What a line that says why a recording stopped says of a pass that left nothing.
pub(crate) const NOTHING_RECORDED: &str = "Nothing was recorded.";

/// `report` with `note` after it: its final period dropped and `separator` between them, or the
/// note alone when there is no report yet.
pub(crate) fn append_note(report: &str, separator: &str, note: &str) -> String {
    if report.is_empty() { note.to_string() } else { format!("{}{separator}{note}", report.trim_end_matches('.')) }
}

/// What the status line says when Record is pressed while the transport plays at `speed`, not 1x.
pub(crate) fn record_speed_refusal(speed: f32) -> String {
    let at = if (speed - 0.5).abs() < f32::EPSILON { "half speed".to_string() } else { format!("{speed}x speed") };
    format!("Cannot record at {at}: recording runs at normal speed only. Press Stop, then Record.")
}

/// `n` of `noun`, singular for one: "1 note", "2 notes".
pub(crate) fn counted(n: usize, noun: &str) -> String {
    transit_model::counted(n, noun)
}

/// What the status line says about `n` MIDI events lost to a full capture queue: the whole sentence
/// start (`leading`, "3 MIDI events were lost") or the tail after a recording summary ("3 events lost").
pub(crate) fn events_lost(n: u64, leading: bool) -> String {
    match (leading, n == 1) {
        (true, true) => "1 MIDI event was lost".into(),
        (true, false) => format!("{n} MIDI events were lost"),
        (false, true) => "1 event lost".into(),
        (false, false) => format!("{n} events lost"),
    }
}

/// What the status line adds when `n` notes were played before the count-in started (before the
/// latch without a count-in): they are not in the take.
/// The report of a refused pass (R2: a refusal adds to the report and never replaces it): the
/// refusal, then every warning already prepared for the pass, in order.
pub(super) fn refused_report(why: &str, warnings: &[String]) -> String {
    let mut report = format!("{}.", transit_engine::takes::pass::refused_note(why));
    for warning in warnings {
        report = format!("{report} {warning}");
    }
    report
}

pub(crate) fn before_count_in_note(n: usize) -> String {
    if n == 1 {
        "1 note played before recording began was not recorded".into()
    } else {
        format!("{n} notes played before recording began were not recorded")
    }
}

/// What the status line says when Half-Speed Playback is asked for while a recording is pending
/// or under way.
/// The status line while a started audio take's placement waits for the input's timing (design
/// "record start observed placement" v2, the message texts: plain, no glyph).
pub(crate) const PLACEMENT_PENDING: &str = "Recording: waiting for the audio input's timing to place the audio take.";
/// How long a placement is pending before [`PLACEMENT_PENDING`] is said (host time; to be
/// qualified with the design's constants).
pub(crate) const PLACEMENT_PENDING_AFTER: std::time::Duration = std::time::Duration::from_millis(300);
pub(crate) const HALF_SPEED_WHILE_RECORDING: &str = "Half-Speed Playback is not available while recording: recording runs at normal speed only.";

#[cfg(test)]
mod plural_tests {
    use super::*;

    #[test]
    fn counts_in_the_status_line_are_singular_for_one() {
        assert_eq!(counted(0, "note"), "0 notes");
        assert_eq!(counted(1, "note"), "1 note");
        assert_eq!(counted(2, "note"), "2 notes");
        assert_eq!(counted(1, "take"), "1 take");
    }

    #[test]
    fn a_start_that_cannot_be_placed_names_the_tracks_still_recording() {
        assert_eq!(
            still_recording_note("Recording start not placed: why.", &["Vox".into(), "Bass".into()], &[]),
            "Recording start not placed: why. The audio on Vox, Bass is still being recorded: Stop keeps it, not placed."
        );
    }

    #[test]
    fn a_failed_start_says_that_the_midi_is_not_recorded_only_when_it_is_not() {
        let audio = ["Vox".to_string()];
        assert_eq!(
            still_recording_note("Recording could not start: why.", &audio, &["Keys".into()]),
            "Recording could not start: why. The audio on Vox is still being recorded: Stop keeps it, not placed. The MIDI on Keys is not being recorded."
        );
        assert!(!still_recording_note("why.", &audio, &[]).contains("MIDI"));
    }

    #[test]
    fn lost_events_read_right_for_one_and_many() {
        assert_eq!(events_lost(1, true), "1 MIDI event was lost");
        assert_eq!(events_lost(3, true), "3 MIDI events were lost");
        assert_eq!(events_lost(1, false), "1 event lost");
        assert_eq!(events_lost(3, false), "3 events lost");
    }
}
