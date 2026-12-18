//! Point groups and point identity at the interface (#614 paths, design a.1 and b.5, step 4.1 of the
//! pivot split): the reports of one application of one lane form a group the interface turns into
//! one lane point, written once at the group's last report with its guards; a later group naming
//! the point the lane wrote last updates it in place; a group naming an earlier point of the run,
//! or the same application at another position, is refused. The reports come through the test seam
//! (`Stamps::deliver`), as a Player's would. Each report carries a run (as the mix's do), so its
//! identity is its run and ordinal.

use super::*;
use crate::automation::stamps::PointId;
use transit_mix::{EvRef, SourceOrd, StampKind, StampLane, WriteStamp};

/// The old curve's value.
const OLD: f32 = -20.0;

/// A Write track over an old Volume curve (a point every 100 samples from 37), playing, its points
/// coming from reports.
fn pass_over_old(t: &mut T) -> TrackId {
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    for j in 0..40 {
        set_point(t, a, 37 + 100 * j, OLD);
    }
    t.click(mid(t.row(a).mode_chip));
    t.menu("Write");
    t.frames(2);
    t.key("Space");
    assert!(t.app.is_playing());
    a
}

/// A report of `a`'s Volume read at `at` (ordinal `at`) in run `run`, the last of its group or not,
/// about the application of play `run` applied at `at` (`PointId` names it exactly: play, stage,
/// lane and `r`; a test that means another application at the same read names it itself).
fn stamp(kind: StampKind, serial: u64, a: TrackId, at: i64, run: u64, group_end: bool) -> WriteStamp {
    let x = WriteStamp { run, group_end, ..WriteStamp::new(kind, serial, a, StampLane::Volume, at, SourceOrd::new(at)) };
    x.of_application(run, at, EvRef::NONE)
}

/// The points the pass wrote for play `play` (not their updates).
fn written(t: &T, play: u64) -> Vec<(PointId, i64)> {
    t.app.auto.stamps.written.iter().copied().filter(|(id, _)| id.play() == play).collect()
}

/// The lane's points in `[from, to]`.
fn window(t: &T, a: TrackId, from: i64, to: i64) -> Vec<(i64, f32)> {
    t.points(a, &AutoParam::Volume).into_iter().filter(|p| p.0 >= from && p.0 <= to).collect()
}

/// Design b.6, "One-sample island": a Start, an Applied and an End of one application form one
/// group; the interface writes one point at its position with the value after the Applied, and both
/// guards of the old curve beside it.
///
/// Red at 35a05c7e plus the seam: three point writes at 1,050 (Start, Applied, End each wrote).
/// Negative control: the group written at every report instead of at its end ("interface writes
/// per report", design j.5). Since the point identity (2a379d59) that mutation writes once and
/// updates twice, which the write count alone accepts; the test also asserts no update (review of
/// step 4.1, C3).
#[test]
fn a_one_sample_island_writes_one_point() {
    let mut t = T::new();
    let a = pass_over_old(&mut t);
    let s1 = super::stamps_tests::move_to(&mut t, a, -3.0);
    t.app.auto.stamps.deliver(stamp(StampKind::Applied, s1, a, 500, 8, true));
    t.held(1);
    let s2 = super::stamps_tests::move_to(&mut t, a, -6.0);
    for (kind, end) in [(StampKind::Start, false), (StampKind::Applied, false), (StampKind::End, true)] {
        t.app.auto.stamps.deliver(stamp(kind, s2, a, 1_050, 9, end));
    }
    t.held(1);
    let w = written(&t, 9);
    assert_eq!(w.len(), 1, "one point write for the island: {w:?}");
    assert_eq!(w[0].1, 1_050);
    // No point written inside the group: neither a second write nor an update of the first.
    assert_eq!(t.app.auto.stamps.updated, 0, "the island's point was written inside its group and updated after");
    assert_eq!(
        window(&t, a, 1_000, 1_200),
        vec![(1_037, OLD), (1_049, OLD), (1_050, -6.0), (1_051, OLD), (1_137, OLD)],
        "the island's one point with the value after its Applied, between both guards"
    );
}

/// Design b.5 item 4 and b.6: a point written by one group (Start and Applied at 1,050) and the
/// End of the same application decided in a later release (as when a Stop makes the next
/// application unheard). The End updates that point in place and ends the run: one point write,
/// one update, the trailing guard kept, and the next point begins a new run (its own leading guard
/// at 1,299; the old curve between them kept).
///
/// Red at the group commit: two point writes at 1,050. Negative control: the identity ignored across
/// releases (every group writes a new point, design j.5 "`PointId` ignored across releases").
#[test]
fn a_cached_end_decided_later_updates_the_same_point() {
    let mut t = T::new();
    let a = pass_over_old(&mut t);
    let s1 = super::stamps_tests::move_to(&mut t, a, -6.0);
    t.app.auto.stamps.deliver(stamp(StampKind::Start, s1, a, 1_050, 9, false));
    t.app.auto.stamps.deliver(stamp(StampKind::Applied, s1, a, 1_050, 9, true));
    t.held(1);
    t.app.auto.stamps.deliver(stamp(StampKind::End, s1, a, 1_050, 9, true));
    t.held(1);
    let w = written(&t, 9);
    assert_eq!(w.len(), 1, "one point write for the application: {w:?}");
    assert_eq!(t.app.auto.stamps.updated, 1, "the later End updated it");
    let s2 = super::stamps_tests::move_to(&mut t, a, -9.0);
    t.app.auto.stamps.deliver(stamp(StampKind::Applied, s2, a, 1_300, 9, true));
    t.held(1);
    assert_eq!(
        window(&t, a, 1_000, 1_400),
        vec![
            (1_037, OLD),
            (1_049, OLD),
            (1_050, -6.0),
            (1_051, OLD),
            (1_137, OLD),
            (1_237, OLD),
            (1_299, OLD),
            (1_300, -9.0),
            (1_301, OLD),
            (1_337, OLD)
        ],
        "one point at 1,050 between its guards; the End ended the run, so the old curve up to 1,300 is kept"
    );
}

/// The maintainer's "multiple confirmations cannot produce duplicate writes, conflicting timeline
/// placement or unintended curve edits", at the interface: the same application's group delivered
/// twice in a row (two surviving paths confirming it) yields one point at one position; delivered
/// again after a later point of the run was written, it is refused, and the curve between the two
/// points is exactly as it was.
///
/// Negative control: the refusal removed (an earlier point of the run written again).
#[test]
fn duplicate_confirmations_of_one_application_write_one_point() {
    let mut t = T::new();
    let a = pass_over_old(&mut t);
    t.app.auto.stamps.seam_refuse = true;
    let s1 = super::stamps_tests::move_to(&mut t, a, -6.0);
    for _ in 0..2 {
        t.app.auto.stamps.deliver(stamp(StampKind::Applied, s1, a, 1_050, 9, true));
    }
    t.held(1);
    let s2 = super::stamps_tests::move_to(&mut t, a, -9.0);
    t.app.auto.stamps.deliver(stamp(StampKind::Applied, s2, a, 1_300, 9, true));
    t.held(1);
    let before = t.points(a, &AutoParam::Volume);
    t.app.auto.stamps.deliver(stamp(StampKind::Applied, s1, a, 1_050, 9, true));
    t.held(1);
    let w = written(&t, 9);
    assert_eq!(w.iter().map(|p| p.1).collect::<Vec<_>>(), vec![1_050, 1_300], "one point write per application: {w:?}");
    assert_eq!(t.app.auto.stamps.updated, 1, "the second confirmation in a row updated the point");
    assert_eq!(t.app.auto.stamps.refused, 1, "the late duplicate was refused");
    assert_eq!(t.points(a, &AutoParam::Volume), before, "no curve edit from a confirmation that adds no point");
    assert_eq!(window(&t, a, 1_000, 1_400), vec![(1_037, OLD), (1_049, OLD), (1_050, -6.0), (1_300, -9.0), (1_301, OLD), (1_337, OLD)]);
}

/// Design b.2, "no conflicting timeline placement": a report of an application already written,
/// at another position, cannot be placed where it says. It is refused (counted; a debug build
/// asserts it): the point stays where it was written, nothing is written at the other position, and
/// the End still ends the run.
///
/// Negative control: the update made at the later report's position.
#[test]
fn the_same_application_at_another_position_is_refused() {
    let mut t = T::new();
    let a = pass_over_old(&mut t);
    t.app.auto.stamps.seam_refuse = true;
    let s1 = super::stamps_tests::move_to(&mut t, a, -6.0);
    t.app.auto.stamps.deliver(stamp(StampKind::Applied, s1, a, 1_050, 9, true));
    t.held(1);
    let x = WriteStamp { at: 1_060, ..stamp(StampKind::End, s1, a, 1_050, 9, true) };
    t.app.auto.stamps.deliver(x);
    t.held(1);
    assert_eq!(t.app.auto.stamps.refused, 1, "refused");
    assert_eq!(written(&t, 9).len(), 1);
    assert_eq!(window(&t, a, 1_000, 1_200), vec![(1_037, OLD), (1_049, OLD), (1_050, -6.0), (1_051, OLD), (1_137, OLD)], "nothing at 1,060");
    let s2 = super::stamps_tests::move_to(&mut t, a, -9.0);
    t.app.auto.stamps.deliver(stamp(StampKind::Applied, s2, a, 1_300, 9, true));
    t.held(1);
    assert!(window(&t, a, 1_200, 1_300).contains(&(1_299, OLD)), "the End ended the run: the next point begins a new one");
}

/// Review of step 4.1, C2: a point written by one group (Start and Applied at 43,200 under 120
/// BPM, on a bar-timebase lane over a flat old curve at -20 dB) and the cached End of the same
/// application delivered after a tempo edit to 60 BPM. The edit moves the point to 86,400 and its
/// trailing guard to 86,402; the End updates the point in place. The curve after the point must
/// be the old curve from the very next sample: -20 dB at 86,401, never a ramp toward the guard.
///
/// Red at 2a379d59: the update writes no guard, so 86,401 interpolates between -6 and -20 (-13).
/// Negative control: the guard restored at `pos + 2`.
#[test]
fn an_update_after_a_tempo_edit_restores_the_trailing_guard() {
    let old = transit_time::TempoMap::new(120.0, 4, 4).unwrap();
    let mut t = T::new();
    t.app.engine.session_mut().tempo = old.clone();
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    t.app.engine.session_mut().track_mut(a).unwrap().ticks_timebase = true;
    // The old curve exists when the pass begins (guards keep only a curve that was there).
    set_point(&mut t, a, 10_000, OLD);
    set_point(&mut t, a, 200_000, OLD);
    t.click(mid(t.row(a).mode_chip));
    t.menu("Write");
    t.frames(2);
    t.key("Space");
    assert!(t.app.is_playing());
    let s1 = super::stamps_tests::move_to(&mut t, a, -6.0);
    let at = |kind, end| WriteStamp { map: old.fingerprint(), ..stamp(kind, s1, a, 43_200, 9, end) };
    t.app.auto.stamps.deliver(at(StampKind::Start, false));
    t.app.auto.stamps.deliver(at(StampKind::Applied, true));
    t.held(1);
    t.app.run("event.tempo", json!({"bpm": 60.0, "at": 0})).unwrap();
    t.held(1);
    t.app.auto.stamps.deliver(at(StampKind::End, true));
    t.held(1);
    assert_eq!(t.app.auto.stamps.updated, 1, "the End updated the point");
    let lane = t.app.engine.session().track(a).unwrap().lane(&AutoParam::Volume).unwrap().clone();
    assert_eq!(lane.value_at(86_400, 0.0), -6.0, "the performed point: {:?}", window(&t, a, 86_000, 87_000));
    for at in [86_397, 86_401, 86_402, 90_000] {
        let v = lane.value_at(at, 0.0);
        assert!((v - OLD).abs() < 1e-4, "the old curve at {at}: {v} ({:?})", window(&t, a, 86_000, 87_000));
    }
}

/// The interface's point key is the application (design a.1 and b.5, `PointId = (play, stage, lane,
/// r)`; review of step 4.1, (a)): two applications that read the same source ordinal in one run (a
/// stage offset increase while the strip was not named keeps its run and rereads the ordinal) are
/// two points, written where each was applied. Each report names its application as the mix does
/// (`WriteStamp::app`); the run and the ordinal are equal.
///
/// Red at fa800f79: keyed by the interim (track, lane, run, ordinal), the second application is
/// taken for the first one at another position and refused (no point at 1,300).
/// Negative control: the interim key restored in `PointId::of`.
#[test]
fn two_applications_reading_one_source_ordinal_are_two_points() {
    let mut t = T::new();
    let a = pass_over_old(&mut t);
    t.app.auto.stamps.seam_refuse = true;
    let s1 = super::stamps_tests::move_to(&mut t, a, -6.0);
    t.app.auto.stamps.deliver(stamp(StampKind::Applied, s1, a, 1_050, 9, true));
    t.held(1);
    let s2 = super::stamps_tests::move_to(&mut t, a, -9.0);
    // The same run and source ordinal, read again 250 samples later (another application).
    let reread = WriteStamp { at: 1_300, ..stamp(StampKind::Applied, s2, a, 1_050, 9, true) }.of_application(9, 1_300, EvRef::NONE);
    t.app.auto.stamps.deliver(reread);
    t.held(1);
    assert_eq!(t.app.auto.stamps.refused, 0, "nothing refused");
    let w = written(&t, 9);
    assert_eq!(w.iter().map(|p| p.1).collect::<Vec<_>>(), vec![1_050, 1_300], "one point per application: {w:?}");
    assert_eq!(window(&t, a, 1_000, 1_400), vec![(1_037, OLD), (1_049, OLD), (1_050, -6.0), (1_300, -9.0), (1_301, OLD), (1_337, OLD)]);
}
