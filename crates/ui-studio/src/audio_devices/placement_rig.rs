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
//! [`hold_the_worker_between_waits`] is the scheduler at its worst, for a test of a rig's own
//! pumps: a worker that runs only while the rig waits for it.
//!
//! **A refused start is said.** A start the product refused (or any pass it kept but did not
//! place) ends the pass with its take kept unplaced; a test reading a shift or a clip would then
//! fail on a missing value that names nothing. [`assert_starts_placed`] fails instead, naming what
//! the product said. It reads the engine's messages and the status line's last text, and finds in
//! them, anywhere in the text, two sentences: the refused-start note (`refused_start_note`, every
//! form) and the refused-pass note (`refused_note`, "Recording kept but not placed: ..."), taking
//! the reason that follows. Only when neither is found (a status line overwritten since, with no
//! engine message) does it name the kept-unplaced recording notices, whose sentence ("A recording
//! could not be placed automatically. Its file was kept at ...") gives the file and no reason. A
//! refused start that kept no file and whose report is no longer the last text is not seen.
//!
//! What the engine says of ONE take is not matched. "Take kept at ... but not placed: ..." (its
//! track deleted or frozen, or its playlist not copyable) is said only within a refused pass,
//! whose refused-pass note comes first, so the pass is still seen, by the pass's reason. "The take
//! ... was not placed: ..." (too long to hold in memory, and not playable from disk) refuses no
//! pass by itself and is not seen; no rig here records for hours.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use std::cell::RefCell;
use std::sync::MutexGuard;
use transit_playback::device_clock::held::WorkerGate;

#[path = "clock_lane_overflow_tests.rs"]
mod clock_lane_overflow_tests;

thread_local! {
    /// The gate of [`hold_the_worker_between_waits`], and its hold while the rig is not waiting.
    static HELD: RefCell<Option<(&'static WorkerGate, Option<MutexGuard<'static, ()>>)>> = const { RefCell::new(None) };
}

/// Until it drops, the clock workers behind a gate run only while this thread's rig waits for
/// them ([`keep_up_with_the_input_clock`], [`wait_for_a_thread`]).
pub(super) struct HeldBetweenWaits(());

/// Holds the clock workers that pass `gate` (installed before the rig opened its devices) from
/// now on, except while this thread's rig waits for them: the scheduling in which a rig that
/// pumps more input blocks than the lane holds between two of its waits always loses
/// observations, with no sleep and no load. The gate is leaked (one small allocation), so that
/// the hold can outlive this call.
pub(super) fn hold_the_worker_between_waits(gate: &WorkerGate) -> HeldBetweenWaits {
    let gate: &'static WorkerGate = Box::leak(Box::new(gate.clone()));
    HELD.with(|held| *held.borrow_mut() = Some((gate, Some(gate.hold()))));
    HeldBetweenWaits(())
}

impl Drop for HeldBetweenWaits {
    fn drop(&mut self) {
        HELD.with(|held| *held.borrow_mut() = None);
    }
}

/// A wait of the rig for a thread: workers held between waits run until it drops.
struct Waiting(());

impl Waiting {
    fn begin() -> Self {
        HELD.with(|held| {
            if let Some((_, hold)) = held.borrow_mut().as_mut() {
                *hold = None;
            }
        });
        Self(())
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        HELD.with(|held| {
            if let Some((gate, hold)) = held.borrow_mut().as_mut() {
                *hold = Some(gate.hold());
            }
        });
    }
}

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
    let _waiting = Waiting::begin();
    transit_rt::testing::stall::until("the input clock worker took every input block pumped", || {
        let Some(report) = recorder.as_mut().and_then(transit_playback::record::Recorder::clock_report) else { return false };
        dropped = report.publication.dropped;
        dropped > 0 || report.fitting.invalid >= pumped
    });
    assert_eq!(dropped, 0, "the input clock worker's lane dropped observations by block {pumped}: the rig outran it");
}

/// Host frames, no device block, until `done`: a wait for a thread the rig does not step (the take
/// writer, the device clock worker). The stall watchdogs' clock stands meanwhile: the frames
/// deliver no block, and moving it would end the recording after 375 of them, as for a dead device
/// (#954). How long the thread takes then decides only when the wait ends, never what it finds.
#[track_caller]
pub(super) fn wait_for_a_thread(t: &mut T, what: &str, mut done: impl FnMut(&mut T) -> bool) {
    let stand = |t: &T, stands| {
        if let Some(clock) = &t.app.test_watch {
            clock.stand(stands);
        }
    };
    let _waiting = Waiting::begin();
    transit_rt::testing::stall::until(what, || {
        stand(t, true);
        t.frames(1);
        stand(t, false);
        done(t)
    });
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
