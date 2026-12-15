//! Point groups and point identity at the interface (#614 paths, design a.1 and b.5, step 4.1 of the
//! pivot split): the reports of one application of one lane form a group the interface turns into
//! one lane point, written once at the group's last report with its guards; a later group naming
//! the point the lane wrote last updates it in place; a group naming an earlier point of the run,
//! or the same application at another position, is refused. The reports come through the test seam
//! (`Stamps::deliver`), as a Player's would. Each report carries a run (as the mix's do), so its
//! identity is its run and ordinal.

use super::*;
use crate::automation::stamps::PointId;
use transit_mix::{SourceOrd, StampKind, StampLane, WriteStamp};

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

/// A report of `a`'s Volume read at `at` (ordinal `at`) in run `run`, the last of its group or not.
fn stamp(kind: StampKind, serial: u64, a: TrackId, at: i64, run: u64, group_end: bool) -> WriteStamp {
    WriteStamp { run, group_end, ..WriteStamp::new(kind, serial, a, StampLane::Volume, at, SourceOrd::new(at)) }
}

/// The points the pass wrote for run `run` (not their updates).
fn written(t: &T, run: u64) -> Vec<(PointId, i64)> {
    t.app.auto.stamps.written.iter().copied().filter(|(id, _)| id.run() == run).collect()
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
/// per report", design j.5).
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
    assert_eq!(
        window(&t, a, 1_000, 1_200),
        vec![(1_037, OLD), (1_049, OLD), (1_050, -6.0), (1_051, OLD), (1_137, OLD)],
        "the island's one point with the value after its Applied, between both guards"
    );
}
