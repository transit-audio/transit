//! The write pass's stamped lanes (ADR 0058, amendment 2026-12-10, #614, P.8 and P.14.10's
//! interface parts): a point of Volume, the trim lane or Mute waits for the mix's report of where
//! its value took effect and is written there; dropped reports write nothing and say so once; a
//! report under an older tempo map is retimed; nothing goes before the pass start; a report behind
//! the previous one starts a new run. The reports come through the test seam
//! (`Stamps::deliver`), as a Player's would.

use super::*;
use crate::automation::stamps::DROPPED_NOTE;
use transit_mix::{StampLane, WriteStamp};

/// A Write track whose Volume points come from reports, playing from `from`.
fn stamped_pass(t: &mut T, from: i64) -> TrackId {
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    t.click(mid(t.row(a).mode_chip));
    t.menu("Write");
    t.app.run("transport.locate", json!({"at": from})).unwrap();
    t.frames(2);
    t.key("Space");
    assert!(t.app.is_playing());
    a
}

/// Moves the fader to `db` and lets the pass name it; the newest step's number.
fn move_to(t: &mut T, a: TrackId, db: f32) -> u64 {
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": db})).unwrap();
    t.frames(2);
    *t.app.auto.stamps.pending_serials().last().expect("a pending point")
}

fn report(t: &mut T, a: TrackId, serial: u64, at: i64) {
    t.app.auto.stamps.deliver(WriteStamp { serial, track: a, lane: StampLane::Volume, at });
    t.frames(1);
}

/// P.8: a stamped lane writes nothing at the transport position; its point goes where the report
/// says, and a report for a later step drops the earlier steps' points (their snapshots were
/// replaced before they rendered).
///
/// Fails on the base: the pass writes Volume points at the transport position at once. Negative
/// control: `stamps::stamp_lane` returning `None` (every lane stamped by the interface again).
#[test]
fn a_stamped_lane_is_written_where_the_mix_reports_and_nowhere_else() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    t.frames(20);
    assert!(t.points(a, &AutoParam::Volume).is_empty(), "nothing before a report");
    let pending = t.app.auto.stamps.pending_serials();
    assert!(pending.len() > 1, "every step names the lane: {pending:?}");
    let s1 = move_to(&mut t, a, -6.0);
    report(&mut t, a, s1, 100_000);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(100_000, -6.0)]);
    assert!(t.app.auto.stamps.pending_serials().iter().all(|s| *s > s1), "earlier steps dropped, never written");
    let s2 = move_to(&mut t, a, -9.0);
    report(&mut t, a, s2, 101_000);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(100_000, -6.0), (101_000, -9.0)]);
    t.key("Space");
    assert!(t.app.auto.stamps.pending_serials().is_empty(), "stopped: nothing stays pending");
    assert_eq!(t.app.engine.session().write_serial, 0, "stopped: nothing stays named");
    assert!(t.app.engine.session().track(a).unwrap().mixer.writing.is_empty());
}

/// P.8 and L9: a report the ring dropped writes no point (a later report's step drops it), and the
/// status line says so once per pass.
///
/// Negative control: in `stamps::receive`, drop the `said` check (the line is set again).
#[test]
fn a_dropped_report_writes_no_point_and_the_status_line_says_so_once() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    let lost = move_to(&mut t, a, -3.0);
    t.app.auto.stamps.seam_dropped = 1;
    let kept = move_to(&mut t, a, -12.0);
    assert!(kept > lost);
    report(&mut t, a, kept, 50_000);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(50_000, -12.0)], "the dropped step's point is not written");
    assert_eq!(t.app.status.message().map(|m| m.text.as_str()), Some(DROPPED_NOTE));
    t.app.status.set("something else");
    t.app.auto.stamps.seam_dropped = 2;
    t.frames(3);
    assert_eq!(t.app.status.message().map(|m| m.text.as_str()), Some("something else"), "once per pass");
}

/// P.8's tempo example: a move reported at 43,200 under 120 BPM and written after the map became
/// 60 BPM lands at 86,400 on a bar-timebase track (the same 1.8 beats) and stays at 43,200 on a
/// samples-timebase track.
///
/// Fails on the base: no retime (43,200 on both). Negative control: in `stamps::place`, skip the
/// retime.
#[test]
fn a_point_reported_under_the_old_tempo_map_lands_at_the_retimed_position() {
    for (ticks, want) in [(true, 86_400), (false, 43_200)] {
        let mut t = T::new();
        t.app.engine.session_mut().tempo = transit_time::TempoMap::new(120.0, 4, 4).unwrap();
        let a = stamped_pass(&mut t, 0);
        t.app.engine.session_mut().track_mut(a).unwrap().ticks_timebase = ticks;
        let s = move_to(&mut t, a, -6.0);
        t.app.engine.session_mut().tempo = transit_time::TempoMap::new(60.0, 4, 4).unwrap();
        report(&mut t, a, s, 43_200);
        assert_eq!(t.points(a, &AutoParam::Volume), vec![(want, -6.0)], "ticks timebase {ticks}");
    }
}

/// P.8's pre-start policy and P.14.10: a pass begun at 48,000 writes nothing before it and starts
/// with one point there holding its first point's value; begun at 480, nothing below 480 and no
/// point at 0 (a read behind the latency there is negative).
///
/// Fails on the base: points before the start (clamped to 0 below it). Negative control: in
/// `stamps::place`, write a report before the start instead of keeping it back.
#[test]
fn a_pass_writes_nothing_before_its_start_and_begins_there() {
    for begun in [48_000_i64, 480] {
        let mut t = T::new();
        let a = stamped_pass(&mut t, begun);
        let start = t.app.auto.stamps.pass_start().expect("a pass runs");
        assert!(start >= begun, "the pass began where play began: {start}");
        let early = move_to(&mut t, a, -3.0);
        report(&mut t, a, early, start - 1_536);
        assert!(t.points(a, &AutoParam::Volume).is_empty(), "begun at {begun}: nothing before the start");
        let first = move_to(&mut t, a, -6.0);
        report(&mut t, a, first, start + 420);
        assert_eq!(t.points(a, &AutoParam::Volume), vec![(start, -6.0), (start + 420, -6.0)], "begun at {begun}");
    }
}

/// P.14.10's wrap, at the interface: the mix reports the previous lap's end just after a wrap and
/// then the new lap; a report behind the previous one starts a new run, so the first lap's points
/// stay, and the new lap's next point clears only its own run.
///
/// Negative control: in `stamps::place`, drop the run check (the new lap's first point clears from
/// the first lap's last point backward: the command's `from` lies after `at`).
#[test]
fn a_report_behind_the_previous_one_starts_a_new_run() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    for (db, at) in [(-1.0, 94_000), (-2.0, 94_900), (-3.0, 48_100), (-4.0, 48_500)] {
        let s = move_to(&mut t, a, db);
        report(&mut t, a, s, at);
    }
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(48_100, -3.0), (48_500, -4.0), (94_000, -1.0), (94_900, -2.0)]);
}
