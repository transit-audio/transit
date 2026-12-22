//! What the recording placement rigs on the scripted native ASIO driver share (#878): the input
//! clock worker kept up with the rig, and a recording start the product refused said as such.
//!
//! **The worker keeps up.** Each input callback hands the device clock worker one observation
//! through a lane of [`transit_playback::device_clock::OBSERVATIONS`] (128); the worker drains it
//! on its own 5 ms cadence. The rig pumps blocks far faster than real time (on a Windows
//! development machine, a test of two hardware return passes, about 1,000 blocks or 5.3 s of
//! audio, finished in 0.58 s), so a worker scheduled late on a loaded machine could find the lane
//! full: the observations of the blocks pumped meanwhile are dropped, the input history holds a hole
//! there, and a start latched in it (this rig's stamps carry no host time, so only the duplex
//! ordinal can place it) is refused. The rig therefore stops after every [`LANE_SLACK`] input
//! blocks until the worker has taken every block pumped so far: at most that many observations
//! are ever waiting, fewer than the lane holds, so none is dropped whatever the scheduling.
//!
//! **A refused start is said.** A start the product refused (or any pass it kept but did not
//! place) ends the pass with its take kept unplaced; a test reading a shift or a clip would then
//! fail on a missing value that names nothing. [`assert_starts_placed`] fails instead, naming what
//! the product said. It reads the engine's messages and the status line's last text, and finds in
//! them, anywhere in the text, each sentence the product has a builder for and says of a pass not
//! placed (every form of the refused-start note, and the kept-but-not-placed note the engine and
//! the autosave report use), taking the reason that follows. Failing those (a status line
//! overwritten since, with no engine message), it names the kept-unplaced recording notices, which
//! give the kept file, not the reason. A refused start that kept no file and whose report is no
//! longer on the status line is not seen.
//!
//! Two engine warnings about ONE take left out of a pass, for a reason of its own and not its
//! start's, have no builder and are not matched: a take whose track was deleted or is frozen
//! ("Take kept at ... but not placed: ...") and one too long to hold in memory ("The take ... was
//! not placed: ..."). No rig here deletes or freezes the recording track, or records for hours.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

#[path = "clock_lane_overflow_tests.rs"]
mod clock_lane_overflow_tests;

/// Input blocks the rig pumps between two waits for the clock worker: well under the lane's 128.
pub(super) const LANE_SLACK: u64 = 32;

/// After the rig pumped its `pumped`-th input block (every one with an invalid stamp, so each is
/// counted by the input clock's fitter as invalid when the worker takes it): every
/// [`LANE_SLACK`] blocks, waits until the worker has taken all `pumped`. A dropped observation
/// ends the wait and fails, naming the drop; either failure points at the rig's line.
#[track_caller]
pub(super) fn keep_up_with_the_input_clock(t: &mut T, pumped: u64) {
    if !pumped.is_multiple_of(LANE_SLACK) {
        return;
    }
    let recorder = &mut t.app.recorder;
    let mut dropped = 0;
    transit_rt::testing::stall::until("the input clock worker took every input block pumped", || {
        let Some(report) = recorder.as_mut().and_then(transit_playback::record::Recorder::clock_report) else { return false };
        dropped = report.publication.dropped;
        dropped > 0 || report.fitting.invalid >= pumped
    });
    assert_eq!(dropped, 0, "the input clock worker's lane dropped observations by block {pumped}: the rig outran it");
}

/// The openings of every sentence the product builds for a pass not placed, each ending where
/// the reason begins: built by the product's own builders around a marker reason.
fn not_placed_leads() -> Vec<String> {
    const MARK: &str = "<the reason>";
    let unplaced = |kept: bool| transit_playback::record::Unplaced {
        reason: MARK.to_string(),
        kept: if kept { vec![(transit_model::TrackId(0), std::path::PathBuf::from("kept"))] } else { Vec::new() },
        ..transit_playback::record::Unplaced::default()
    };
    let mut notes: Vec<String> = [(true, false), (true, true), (false, false), (false, true)]
        .into_iter()
        .map(|(kept, midi)| crate::host::refused_start_note(&unplaced(kept), midi))
        .collect();
    notes.push(transit_engine::takes::pass::refused_note(MARK));
    let mut leads: Vec<String> = Vec::new();
    for note in &notes {
        let lead = note.split(MARK).next().unwrap_or(note).to_string();
        if !lead.is_empty() && !leads.contains(&lead) {
            leads.push(lead);
        }
    }
    leads
}

/// Every pass the product kept but did not place, each with its reason as the product says it
/// (see the module docs for where it looks and what it cannot see).
pub(super) fn starts_not_placed(t: &T) -> Vec<String> {
    let leads = not_placed_leads();
    let status = t.app.status.last_text();
    let mut out: Vec<String> = Vec::new();
    for text in t.app.engine.messages_since(0).iter().map(String::as_str).chain(std::iter::once(status.as_str())) {
        for lead in &leads {
            for (at, _) in text.match_indices(lead.as_str()) {
                let rest = &text[at + lead.len()..];
                let why = rest.split(". ").next().unwrap_or(rest).trim_end_matches('.').to_string();
                if !out.contains(&why) {
                    out.push(why);
                }
            }
        }
    }
    if out.is_empty() {
        let unplaced = transit_engine::recording_notice::UNPLACED.id;
        out.extend(t.app.engine.notices().events().filter(|e| e.class.id == unplaced).map(|e| e.reason.clone()));
    }
    out
}

/// What [`assert_starts_placed`] fails `tag` with: None when every pass was placed.
pub(super) fn start_not_placed_failure(t: &T, tag: &str) -> Option<String> {
    let refused = starts_not_placed(t);
    (!refused.is_empty()).then(|| format!("{tag}: the recording start was not placed, its take kept unplaced: {}", refused.join("; ")))
}

/// Fails `tag` with the product's reason when a pass was kept but not placed (a refused start),
/// before any test reads a shift or a clip the pass never placed.
#[track_caller]
pub(super) fn assert_starts_placed(t: &T, tag: &str) {
    if let Some(failure) = start_not_placed_failure(t, tag) {
        panic!("{failure}");
    }
}
