//! The write pass's stamped lanes (ADR 0058, amendment 2026-12-10, #614, P.8 and P.14.10's
//! interface parts): a point of Volume, the trim lane or Mute waits for the mix's report of where
//! its value took effect and is written there; dropped reports write nothing and say so once; a
//! report under an older tempo map is retimed; nothing goes before the pass start; a report behind
//! the previous one starts a new run; the lead-in rule holds only until a wrap or a Locate; a still
//! hand publishes nothing; a Stop waits for the reports still on their way. The reports come
//! through the test seam (`Stamps::deliver`), as a Player's would.
//!
//! Frames that report or move a control run with the clock held ([`T::held`]), so no write step
//! falls between them and the report positions are the test's own.

use super::*;
use crate::automation::stamps::{DROPPED_NOTE, STOP_WAIT_FRAMES};
use transit_mix::{StampLane, WriteStamp};

impl T {
    /// `n` frames in which no time passes: the simulated transport stands still, so no write step
    /// falls in them (a value that changes is still named).
    fn held(&mut self, n: usize) {
        for _ in 0..n {
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))),
                time: Some(self.time),
                ..Default::default()
            };
            self.app.raw_input_hook(&mut raw);
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.textures_delta.clear();
            self.shapes = out.shapes;
        }
    }
}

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
    t.held(2);
    *t.app.auto.stamps.pending_for(a).last().expect("a pending point")
}

fn report(t: &mut T, a: TrackId, serial: u64, at: i64) {
    t.app.auto.stamps.deliver(WriteStamp { serial, track: a, lane: StampLane::Volume, at });
    t.held(1);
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
    assert_eq!(pending.len(), 1, "a still lane is named once: {pending:?}");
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

/// C1 (review of A1): the lead-in rule holds only until a wrap or a Locate. A pass begun at 60,000
/// inside a cycle [48,000, 96,000): the end of lap 1 is reported at 94,500, then lap 2 at 48,100 and
/// 48,600, before the pass start: real audio that played, written where it falls; and no point is
/// added at the pass start (the lane had no lead-in report).
///
/// Fails before the fix: 48,100 and 48,600 are dropped as "before the start". Negative control: in
/// `stamps::lead_in`, return `at < start` (the rule for the whole pass).
#[test]
fn after_a_wrap_points_before_the_pass_start_are_written_where_they_fall() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 60_000);
    let start = t.app.auto.stamps.pass_start().unwrap();
    assert!((60_000..62_000).contains(&start), "{start}");
    for (db, at) in [(-1.0, 94_500), (-2.0, 48_100), (-3.0, 48_600)] {
        let s = move_to(&mut t, a, db);
        report(&mut t, a, s, at);
    }
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(48_100, -2.0), (48_600, -3.0), (94_500, -1.0)], "no point at the start {start}");
}

/// C1, a backward Locate: a lane whose lead-in report (before the start, kept back) is followed by
/// a report behind it (the stage reached the Locate) writes from there, with no point at the pass
/// start; a lane whose first report comes after the transport jumped back has no lead-in at all.
///
/// Fails before the fix: every report below the start is dropped. Negative control: in
/// `stamps::lead_in`, ignore the report behind the previous one (keep it back), then separately,
/// ignore `jumped`.
#[test]
fn after_a_backward_locate_points_before_the_pass_start_are_written() {
    // The lead-in report, then the Locate reaching the stage.
    let mut t = T::new();
    let a = stamped_pass(&mut t, 60_000);
    let start = t.app.auto.stamps.pass_start().unwrap();
    let lead = move_to(&mut t, a, -1.0);
    report(&mut t, a, lead, start - 1_536);
    assert!(t.points(a, &AutoParam::Volume).is_empty(), "the lead-in is kept back");
    for (db, at) in [(-2.0, 50_100), (-3.0, 50_600)] {
        let s = move_to(&mut t, a, db);
        report(&mut t, a, s, at);
    }
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(50_100, -2.0), (50_600, -3.0)], "written, nothing at the start {start}");
    // The transport jumps back before the lane's first report.
    let mut t = T::new();
    let a = stamped_pass(&mut t, 60_000);
    t.app.run("transport.locate", json!({"at": 50_000})).unwrap();
    t.frames(2);
    assert!(t.app.engine.transport.position < 60_000, "the Locate took");
    for (db, at) in [(-2.0, 50_100), (-3.0, 50_600)] {
        let s = move_to(&mut t, a, db);
        report(&mut t, a, s, at);
    }
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(50_100, -2.0), (50_600, -3.0)]);
}

/// C1 over three laps of the cycle [48,000, 96,000), the pass begun at 60,000 behind a latency of
/// 1,536: only the lead-in report (58,464) is kept back; lap 1 begins at the pass start; every
/// later lap writes its points below the start as well as above it, each where it is reported.
///
/// Fails before the fix: laps 2 and 3 lose everything in [48,000, 60,000) and gain a point at
/// 60,000 each. Negative control: as above.
#[test]
fn a_ride_across_three_laps_writes_every_lap_where_it_played() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 60_000);
    let start = t.app.auto.stamps.pass_start().unwrap();
    let lead = move_to(&mut t, a, -1.0);
    report(&mut t, a, lead, start - 1_536);
    let laps: [&[(f32, i64)]; 3] = [
        &[(-2.0, start + 100), (-3.0, 95_000)],
        &[(-4.0, 95_900), (-5.0, 48_100), (-6.0, 59_000), (-7.0, 61_000), (-8.0, 95_500)],
        &[(-9.0, 48_200), (-10.0, 59_500)],
    ];
    for (lap, reports) in laps.iter().enumerate() {
        for &(db, at) in *reports {
            let s = move_to(&mut t, a, db);
            report(&mut t, a, s, at);
            assert!(t.points(a, &AutoParam::Volume).contains(&(at, db)), "lap {}: {db} dB at {at}: {:?}", lap + 1, t.points(a, &AutoParam::Volume));
        }
    }
    let pts = t.points(a, &AutoParam::Volume);
    assert!(!pts.iter().any(|p| p.0 == start - 1_536), "the lead-in is never written: {pts:?}");
    assert!(pts.iter().filter(|p| (48_000..60_000).contains(&p.0)).count() >= 3, "laps 2 and 3 below the start: {pts:?}");
    assert!(!pts.contains(&(start, -5.0)) && !pts.contains(&(start, -9.0)), "no point at the start for a later lap: {pts:?}");
}

/// G2 (review of A1): a still hand publishes nothing: no new step number, no new document. Its
/// write steps ride on the step that last named the lane, at that step's report plus the
/// transport's advance, so the next move still closes the hold at the old value first.
///
/// Fails before the fix: every 20 ms step names the lane (a new document each time). Negative
/// control: in `write_pass`, drop the `stamps::still` branch (every step names the lane again).
#[test]
fn a_still_hand_publishes_nothing_and_its_steps_ride_on_the_last_naming() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    let (s1, p1) = t.app.auto.stamps.last_named().unwrap();
    let serial = t.app.engine.session().write_serial;
    let doc = t.app.engine.session_arc();
    t.frames(30);
    assert_eq!(t.app.engine.session().write_serial, serial, "no new step number while still");
    assert!(std::sync::Arc::ptr_eq(&doc, &t.app.engine.session_arc()), "no new document while still");
    report(&mut t, a, s1, p1);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(p1, 0.0)]);
    let doc = t.app.engine.session_arc();
    t.frames(30);
    assert!(std::sync::Arc::ptr_eq(&doc, &t.app.engine.session_arc()), "still steps after the report publish nothing either");
    // The move's frame moves the transport on, as a hand's would.
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -6.0})).unwrap();
    t.frames(1);
    let (s2, p2) = t.app.auto.stamps.last_named().unwrap();
    assert!(s2 > s1 && p2 > p1);
    report(&mut t, a, s2, p2);
    let pts = t.points(a, &AutoParam::Volume);
    assert_eq!(pts.len(), 3, "the first point, the hold's end, the move: {pts:?}");
    assert_eq!((pts[0], pts[2]), ((p1, 0.0), (p2, -6.0)));
    assert!(pts[1].0 > p1 + 20_000 && pts[1].0 < p2 && pts[1].1 == 0.0, "the hold ran to the last still step: {pts:?}");
}

/// G5 (review of A1): a move made just before Stop is written when its report arrives after the
/// transport stopped. The pass waits while points are pending, until the engine counts the stop
/// (then every report is in) or for at most `STOP_WAIT_FRAMES` frames, and stays one undo step.
///
/// Fails before the fix: the pending point is cleared on the stop frame and the late report writes
/// nothing. Negative control: `stamps::wait_for_stop` returning false.
#[test]
fn a_report_arriving_after_stop_is_written_and_the_wait_is_bounded() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    let s = move_to(&mut t, a, -60.0);
    t.app.run("transport.stop", json!({})).unwrap();
    t.held(1);
    assert!(!t.app.is_playing());
    assert!(t.app.auto.stamps.is_waiting(), "a point is pending: the pass waits");
    report(&mut t, a, s, 30_000);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(30_000, -60.0)], "the ride's last move is written");
    t.app.auto.stamps.seam_stops += 1;
    t.held(1);
    assert!(!t.app.auto.stamps.is_waiting(), "the engine counted the stop: the wait ends");
    assert!(t.app.auto.stamps.pending_serials().is_empty());
    assert_eq!(t.app.engine.session().write_serial, 0, "nothing stays named");
    t.frames(3);
    assert_eq!(t.app.engine.undo_label(), Some("Write Automation"), "one pass step: {:?}", t.app.engine.undo_history());
    // No count: the wait ends by its bound.
    let a = stamped_pass(&mut t, 0);
    move_to(&mut t, a, -12.0);
    t.app.run("transport.stop", json!({})).unwrap();
    t.held(STOP_WAIT_FRAMES as usize);
    assert!(t.app.auto.stamps.is_waiting(), "waiting through the bound");
    t.held(1);
    assert!(!t.app.auto.stamps.is_waiting(), "the bound ends the wait");
    assert!(t.app.auto.stamps.pending_serials().is_empty());
}

/// Review of A1, Touch release with a superseded step: a lane released while its last step is
/// pending, whose step is then replaced unrendered by a step that does not name it, ends its run
/// when the later step reports; a touch again shortly after starts a new run and leaves the
/// automation between the touches alone.
///
/// Fails before the fix: the released lane keeps its run, and the new touch's first point clears
/// back to the old run's last point. Negative control: in `stamps::place`, drop only the same
/// lane's earlier steps (the rule before the fix).
#[test]
fn a_touch_released_with_a_superseded_step_ends_its_run() {
    let mut t = T::new();
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    t.app.set_automation_mode(a, AutomationMode::Touch).unwrap();
    let b = t.track("audio", "Bass");
    t.app.set_automation_mode(b, AutomationMode::Write).unwrap();
    const X0: i64 = 200_000;
    set_point(&mut t, a, X0 + 1_000, -20.0);
    t.frames(3);
    t.key("Space");
    let drag = |t: &mut T, dx: f32| {
        let (x, y) = mid(t.row(a).volume);
        t.input("ui.drag", json!({"x": x, "y": y, "to_x": x + dx, "to_y": y, "steps": 10}));
        t.frames(15);
    };
    drag(&mut t, 40.0);
    let first = t.app.auto.stamps.pending_for(a);
    assert!(first.len() >= 2, "the touch named its moves: {first:?}");
    report(&mut t, a, first[0], X0);
    assert!(t.points(a, &AutoParam::Volume).iter().any(|p| p.0 == X0), "the touch's first point");
    // A later step names only the other track: the released lane's last steps never took effect.
    let sb = move_to(&mut t, b, -3.0);
    t.app.auto.stamps.deliver(WriteStamp { serial: sb, track: b, lane: StampLane::Volume, at: X0 + 500 });
    t.held(1);
    assert!(t.app.auto.stamps.pending_for(a).is_empty());
    drag(&mut t, -40.0);
    let second = t.app.auto.stamps.pending_for(a);
    assert!(!second.is_empty(), "the second touch named its moves");
    report(&mut t, a, second[0], X0 + 2_000);
    let pts = t.points(a, &AutoParam::Volume);
    assert!(pts.contains(&(X0 + 1_000, -20.0)), "the automation between the touches is left alone: {pts:?}");
}
