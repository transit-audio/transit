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
//! fail on a missing value that names nothing. [`assert_starts_placed`] fails instead with the
//! product's own reason.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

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

/// Every pass the product kept but did not place, each with its reason as the product says it:
/// the refused start's report on the status line ("Recording kept but not placed: <reason>. ..."),
/// a refusal the engine warned of in the same words, and otherwise the kept-unplaced recording
/// notice itself (which names the kept file, not the reason).
pub(super) fn starts_not_placed(t: &T) -> Vec<String> {
    let lead = transit_engine::takes::pass::refused_note("");
    let cause = |m: &str| m.strip_prefix(lead.as_str()).map(|why| why.split(". ").next().unwrap_or(why).trim_end_matches('.').to_string());
    let mut out: Vec<String> = t.app.engine.messages_since(0).iter().filter_map(|m| cause(m)).collect();
    if let Some(why) = cause(&t.app.status.last_text()).filter(|why| !out.contains(why)) {
        out.push(why);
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
