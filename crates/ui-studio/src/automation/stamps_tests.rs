//! The write pass's stamped lanes (ADR 0058, amendment 2026-12-10, #614, P.8 and P.14.10's
//! interface parts): a point of Volume, the trim lane or Mute waits for the mix's report of where
//! its value took effect and is written there; dropped reports write nothing and say so once; a
//! report under an older tempo map is retimed; nothing goes before the pass start; a report behind
//! the previous one continues its run unless the mix reports a jump; only reads the mix flags as
//! lead-in are kept back; a lane stays named until its own report comes; a still hand publishes
//! nothing and its hold closes at a real report; a Stop waits for the reports still on their way.
//! The reports come through the test seam (`Stamps::deliver`), as a Player's would, and name the
//! lanes the published snapshot names (`report_named`).
//!
//! Frames that report or move a control run with the clock held ([`T::held`]), so no write step
//! falls between them and the report positions are the test's own.

use super::*;
use crate::automation::stamps::{DROPPED_NOTE, STOP_WAIT_FRAMES};
use transit_mix::{StampKind, StampLane, WriteStamp};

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
    t.app.auto.stamps.deliver(WriteStamp::applied(serial, a, StampLane::Volume, at));
    t.held(1);
}

/// A report of `kind` for `a`'s Volume under the published step.
fn report_kind(t: &mut T, a: TrackId, kind: StampKind, at: i64, lead_in: bool) {
    let serial = t.app.engine.session().write_serial;
    t.app.auto.stamps.deliver(WriteStamp { serial, track: a, lane: StampLane::Volume, at, kind, lead_in });
    t.held(1);
}

/// What the mix reports at the first sample under the published snapshot: every lane it names, at
/// `at`.
fn report_named(t: &mut T, at: i64) {
    let s = t.app.engine.session_arc();
    for tr in &s.tracks {
        for lane in tr.mixer.writing.iter().filter_map(StampLane::of) {
            t.app.auto.stamps.deliver(WriteStamp::applied(s.write_serial, tr.id, lane, at));
        }
    }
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

/// P.8's lead-in, decided by the maintainer 2026-12-12 ("Keep old automation"): a pass begun at
/// 48,000 (and at 480, where a read behind the latency is negative) writes nothing from the lead-in
/// and no point at the pass start; before the lane's first stamped point the lane keeps its existing
/// automation bit for bit (that is what was heard there), and the new curve begins at that point.
/// A Write lane that never moves (its control held still) begins its hold at its first report.
///
/// The mix flags the lead-in read. Negative controls: in `stamps::applied`, write a lead-in report
/// instead of keeping it back; restore the point at the pass start (the old fill: it clears the
/// automation between the start and the first stamp).
#[test]
fn a_pass_keeps_the_lanes_automation_before_its_first_stamped_point() {
    for begun in [48_000_i64, 480] {
        let mut t = T::new();
        t.app.auto.stamps.seam = true;
        t.app.ui.thin_after_write = false;
        let a = t.with_lane();
        t.click(mid(t.row(a).mode_chip));
        t.menu("Write");
        if begun >= 600 {
            set_point(&mut t, a, begun - 600, -20.0);
        }
        set_point(&mut t, a, begun + 1_000, -10.0);
        set_point(&mut t, a, begun + 1_100, -11.0);
        t.app.run("transport.locate", json!({"at": begun})).unwrap();
        t.frames(2);
        t.key("Space");
        let start = t.app.auto.stamps.pass_start().expect("a pass runs");
        // The pass starts a frame in; the old points lie between it and the first stamp.
        assert!(start >= begun && start + 420 > begun + 1_100 && start < begun + 1_000, "the pass began where play began: {start}");
        let prior = t.points(a, &AutoParam::Volume);
        let bits = |v: &[(i64, f32)]| v.iter().map(|(at, x)| (*at, x.to_bits())).collect::<Vec<_>>();
        move_to(&mut t, a, -3.0);
        report_kind(&mut t, a, StampKind::Applied, start - 1_536, true);
        assert_eq!(bits(&t.points(a, &AutoParam::Volume)), bits(&prior), "begun at {begun}: the lead-in writes nothing");
        let first = move_to(&mut t, a, -6.0);
        report(&mut t, a, first, start + 420);
        let pts = t.points(a, &AutoParam::Volume);
        let before: Vec<(i64, f32)> = pts.iter().copied().filter(|p| p.0 < start + 420).collect();
        let kept: Vec<(i64, f32)> = prior.iter().copied().filter(|p| p.0 < start + 420).collect();
        assert_eq!(bits(&before), bits(&kept), "begun at {begun}: the automation before the first stamp is as it was");
        assert!(
            pts.contains(&(start + 420, -6.0)) && !pts.iter().any(|p| p.0 == start),
            "begun at {begun}: the curve begins at the first stamp: {pts:?}"
        );
    }
    // A still Write lane: its hold begins at its first report, nothing at the pass start.
    let mut t = T::new();
    let a = stamped_pass(&mut t, 10_000);
    let start = t.app.auto.stamps.pass_start().unwrap();
    t.frames(10);
    report_named(&mut t, start + 1_000);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(start + 1_000, 0.0)], "the hold begins at the first report");
}

/// Review of A1 (C3's lesson): a lane's run breaks only where the mix reports that its reads jumped.
/// A report behind the previous one with no End and Start continues the run (one span); with them,
/// the first run ends at the End report (its hold closed there) and the next starts at the Start
/// report (two spans).
///
/// Negative control: in `stamps::place`, ignore End (no hold close, one run).
#[test]
fn a_run_breaks_only_where_the_mix_reports_a_jump() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    for (db, at) in [(-1.0, 100_000), (-2.0, 120_000), (-3.0, 110_000)] {
        let s = move_to(&mut t, a, db);
        report(&mut t, a, s, at);
    }
    assert_eq!(t.app.pass_spans(a).len(), 1, "no jump reported: one run");
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    set_point(&mut t, a, 115_000, -20.0);
    let s = move_to(&mut t, a, -1.0);
    report(&mut t, a, s, 100_000);
    report_kind(&mut t, a, StampKind::End, 130_000, false);
    report_kind(&mut t, a, StampKind::Start, 48_000, false);
    let s = move_to(&mut t, a, -2.0);
    report(&mut t, a, s, 48_500);
    let pts = t.points(a, &AutoParam::Volume);
    assert_eq!(pts, vec![(48_000, -1.0), (48_500, -2.0), (100_000, -1.0), (130_000, -1.0)], "the hold closed at End, the run again at Start");
    assert_eq!(t.app.pass_spans(a).len(), 2, "two runs");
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
    move_to(&mut t, a, -1.0);
    report_kind(&mut t, a, StampKind::Applied, start - 1_536, true);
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
/// 1,536: only the lead-in report (58,464) is kept back; lap 1 begins at its first stamp (nothing at the pass start); every
/// later lap writes its points below the start as well as above it, each where it is reported.
///
/// Fails before the fix: laps 2 and 3 lose everything in [48,000, 60,000) and gain a point at
/// 60,000 each. Negative control: as above.
#[test]
fn a_ride_across_three_laps_writes_every_lap_where_it_played() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 60_000);
    let start = t.app.auto.stamps.pass_start().unwrap();
    move_to(&mut t, a, -1.0);
    report_kind(&mut t, a, StampKind::Applied, start - 1_536, true);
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
    assert!(!pts.iter().any(|p| p.0 == start), "no point at the pass start, in any lap: {pts:?}");
}

/// G2 (review of A1) without guessing: a still hand publishes nothing (no new step number, no new
/// document), before and after its lane's report; the hold is closed at a real report, the sample
/// before the report of the next move (the old value held through it).
///
/// Negative control: in `stamps::step`, publish at every write step (the cost of 61c7c266).
#[test]
fn a_still_hand_publishes_nothing_and_its_hold_closes_before_the_next_moves_report() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    let serial = t.app.engine.session().write_serial;
    let doc = t.app.engine.session_arc();
    t.frames(30);
    assert_eq!(t.app.engine.session().write_serial, serial, "no new step number while still");
    assert!(std::sync::Arc::ptr_eq(&doc, &t.app.engine.session_arc()), "no new document while still");
    report_named(&mut t, 10_000);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(10_000, 0.0)]);
    let doc = t.app.engine.session_arc();
    t.frames(30);
    assert!(std::sync::Arc::ptr_eq(&doc, &t.app.engine.session_arc()), "still steps after the report publish nothing either");
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -6.0})).unwrap();
    t.frames(1);
    assert!(t.app.engine.session().write_serial > serial, "the move publishes");
    report_named(&mut t, 60_000);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(10_000, 0.0), (59_999, 0.0), (60_000, -6.0)]);
}

/// C2 (review 2 of A1), the reviewer's scenario: tracks A and B in Write. A settles at -30 dB in
/// frame k, only B moves in frame k+1, and step k's snapshot is replaced before it renders. Step
/// k+1 still names A (its point is pending), so the mix reports A there and A's -30 dB is written
/// at that report; A's hold then closes before its next move's report.
///
/// Fails at 5124e4eb (step k+1 named only B; B's report dropped A's point). Negative control: in
/// `stamps::step`, name only the lanes whose value changed.
#[test]
fn a_lane_settled_before_another_moves_is_written_where_the_next_snapshot_reports_it() {
    let mut t = T::new();
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    t.app.set_automation_mode(a, AutomationMode::Write).unwrap();
    let b = t.track("audio", "B");
    t.app.set_automation_mode(b, AutomationMode::Write).unwrap();
    t.frames(3);
    t.key("Space");
    report_named(&mut t, 1_000);
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -30.0})).unwrap();
    t.held(1);
    let k = t.app.engine.session().write_serial;
    t.app.run("mix.volume", json!({"tracks": [b.0], "db": -10.0})).unwrap();
    t.held(1);
    assert_eq!(t.app.engine.session().write_serial, k + 1);
    // Step k never renders; k+1 does.
    report_named(&mut t, 100_000);
    // Each lane held 0 dB through the sample before its move took effect.
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(1_000, 0.0), (99_999, 0.0), (100_000, -30.0)], "A's move is written where it was heard");
    assert_eq!(t.points(b, &AutoParam::Volume), vec![(1_000, 0.0), (99_999, 0.0), (100_000, -10.0)]);
    t.frames(10);
    t.app.run("mix.volume", json!({"tracks": [b.0], "db": -12.0})).unwrap();
    t.held(1);
    report_named(&mut t, 110_000);
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -20.0})).unwrap();
    t.held(1);
    report_named(&mut t, 120_000);
    assert_eq!(
        t.points(a, &AutoParam::Volume),
        vec![(1_000, 0.0), (99_999, 0.0), (100_000, -30.0), (119_999, -30.0), (120_000, -20.0)],
        "A's hold closes before its next move"
    );
}

/// C2's variant: a Mute pressed while the same track's Volume is ridden. Step k names Volume and
/// Mute; step k+1 moves only Volume, and step k is replaced before it renders. Mute stays named
/// until its own report, so its press is written where step k+1 reports it. (The interface does not
/// write Mute from a click yet; the seam touches it for one frame.)
///
/// Fails at 5124e4eb. Negative control: as above.
#[test]
fn a_mute_pressed_while_the_volume_is_ridden_is_written_where_it_was_heard() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    report_named(&mut t, 1_000);
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -5.0})).unwrap();
    t.app.run("mix.mute", json!({"tracks": [a.0], "value": true})).unwrap();
    t.app.auto.stamps.seam_touch.push((a, Lane::Mute));
    t.held(1);
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -6.0})).unwrap();
    t.held(1);
    report_named(&mut t, 50_000);
    assert_eq!(t.points(a, &AutoParam::Mute), vec![(50_000, 1.0)], "the press is written where it was heard");
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(1_000, 0.0), (49_999, 0.0), (50_000, -6.0)]);
}

/// The Stopped report of the mix and the Stop wait (G5 and review 2's N3): a move made just before
/// Stop is written when its report comes after the Stop; the End report at Stop closes the hold (the
/// pass replaces what it ran over up to there); a Stopped report of an earlier pass ends nothing;
/// this pass's Stopped report ends the wait; with none, the wait ends after `STOP_WAIT_FRAMES`
/// frames; and after a Stop and a quick Play, the previous pass's late Stopped report does not end
/// the new pass's wait. The pass stays one undo step.
///
/// Negative controls: `stamps::wait_for_stop` returning false (the late report is lost); in
/// `stamps::place`, accept a Stopped report of any step (the stale one ends the wait).
#[test]
fn a_stopped_pass_writes_the_reports_still_on_their_way() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    report_named(&mut t, 10_000);
    set_point(&mut t, a, 30_000, -20.0);
    let s = move_to(&mut t, a, -60.0);
    t.app.run("transport.stop", json!({})).unwrap();
    t.held(1);
    assert!(!t.app.is_playing());
    assert!(t.app.auto.stamps.is_waiting(), "the pass waits for the mix");
    report(&mut t, a, s, 20_000);
    report_kind(&mut t, a, StampKind::End, 40_000, false);
    t.app.auto.stamps.deliver(WriteStamp { serial: 0, track: a, lane: StampLane::Volume, at: 0, kind: StampKind::Stopped, lead_in: false });
    t.held(1);
    // Stopped under step 0: not a step of this pass.
    assert!(t.app.auto.stamps.is_waiting(), "a Stopped report of another pass ends nothing");
    let serial = t.app.engine.session().write_serial;
    t.app.auto.stamps.deliver(WriteStamp { serial, track: a, lane: StampLane::Volume, at: 0, kind: StampKind::Stopped, lead_in: false });
    t.held(1);
    assert!(!t.app.auto.stamps.is_waiting(), "this pass's Stopped report ends the wait");
    assert_eq!(
        t.points(a, &AutoParam::Volume),
        vec![(10_000, 0.0), (19_999, 0.0), (20_000, -60.0), (40_000, -60.0)],
        "the last move and the hold's end; the old point inside is replaced"
    );
    assert_eq!(t.app.engine.session().write_serial, 0, "nothing stays named");
    t.frames(3);
    assert_eq!(t.app.engine.undo_label(), Some("Write Automation"), "one pass step: {:?}", t.app.engine.undo_history());
    // No Stopped report: the bound ends the wait.
    t.key("Space");
    move_to(&mut t, a, -12.0);
    let old = t.app.engine.session().write_serial;
    t.app.run("transport.stop", json!({})).unwrap();
    t.held(STOP_WAIT_FRAMES as usize);
    assert!(t.app.auto.stamps.is_waiting(), "waiting through the bound");
    t.held(1);
    assert!(!t.app.auto.stamps.is_waiting(), "the bound ends the wait");
    // Play again at once: the earlier pass's Stopped report arrives late, during the new pass.
    t.key("Space");
    t.app.auto.stamps.deliver(WriteStamp { serial: old, track: a, lane: StampLane::Volume, at: 0, kind: StampKind::Stopped, lead_in: false });
    t.held(1);
    move_to(&mut t, a, -3.0);
    t.app.run("transport.stop", json!({})).unwrap();
    t.held(1);
    assert!(t.app.auto.stamps.is_waiting(), "the late Stopped report of the earlier pass does not end this one's wait");
}

/// Review 2's related defect, for a stamped lane: a hold that no move follows is closed where the mix
/// reports the stage's reads jumped (End at a loop wrap), and the run goes on from Start, so the pass
/// replaces what it ran over before the wrap.
///
/// Negative control: in `stamps::place`, ignore End.
#[test]
fn a_hold_across_a_wrap_closes_at_the_mix_s_end_report() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    report_named(&mut t, 10_000);
    set_point(&mut t, a, 30_000, -20.0);
    t.frames(20);
    report_kind(&mut t, a, StampKind::End, 47_999, false);
    report_kind(&mut t, a, StampKind::Start, 2_000, false);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(2_000, 0.0), (10_000, 0.0), (47_999, 0.0)], "the old point under the hold is replaced");
}

/// Review of A1, Touch release: a released Touch lane is named once more at its release, and only a
/// released lane's points can have never taken effect. Here its release step is replaced before it
/// renders and a later step (naming only the other track) reports: the released lane's points are
/// not written and its run ends, so a touch again shortly after starts a new run and leaves the
/// automation between the touches alone.
///
/// Negative control: in `stamps::place`, skip the lapsed-release rule (the old run continues and the
/// new touch clears back to it).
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
    let released = t.app.engine.session().track(a).unwrap().mixer.writing.is_empty();
    assert!(released, "after its release step the lane is no longer named");
    // A later step reports, naming only B: A's release step never rendered.
    let sb = move_to(&mut t, b, -3.0);
    t.app.auto.stamps.deliver(WriteStamp::applied(sb, b, StampLane::Volume, X0 + 500));
    t.held(1);
    assert!(t.app.auto.stamps.pending_for(a).is_empty());
    drag(&mut t, -40.0);
    let second = t.app.auto.stamps.pending_for(a);
    assert!(!second.is_empty(), "the second touch named its moves");
    report(&mut t, a, second[0], X0 + 2_000);
    let pts = t.points(a, &AutoParam::Volume);
    assert!(pts.contains(&(X0 + 1_000, -20.0)), "the automation between the touches is left alone: {pts:?}");
}
