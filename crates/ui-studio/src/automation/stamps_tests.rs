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
use transit_mix::{SourceOrd, StampKind, StampLane, WriteStamp};

impl T {
    /// `n` frames, the clock running (`advance`: write steps fall in them) or held, with `touch`'s
    /// Volume touched in each (a Touch or Latch hand on the control).
    fn steps(&mut self, n: usize, advance: bool, touch: Option<TrackId>) {
        for _ in 0..n {
            if let Some(a) = touch {
                self.app.auto.stamps.seam_touch.push((a, Lane::Volume));
            }
            if advance {
                self.frames(1);
            } else {
                self.held(1);
            }
        }
    }

    /// `n` frames in which no time passes: the simulated transport stands still, so no write step
    /// falls in them (a value that changes is still named).
    pub(super) fn held(&mut self, n: usize) {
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
pub(super) fn stamped_pass(t: &mut T, from: i64) -> TrackId {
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
pub(super) fn move_to(t: &mut T, a: TrackId, db: f32) -> u64 {
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": db})).unwrap();
    t.held(2);
    *t.app.auto.stamps.pending_for(a).last().expect("a pending point")
}

pub(super) fn report(t: &mut T, a: TrackId, serial: u64, at: i64) {
    t.app.auto.stamps.deliver_hand(WriteStamp::applied(serial, a, StampLane::Volume, at));
    t.held(1);
}

/// A report of `kind` for `a`'s Volume under the published step.
fn report_kind(t: &mut T, a: TrackId, kind: StampKind, at: i64, lead_in: bool) {
    let serial = t.app.engine.session().write_serial;
    t.app.auto.stamps.deliver_hand(WriteStamp::new(kind, serial, a, StampLane::Volume, at, SourceOrd::new(if lead_in { -1 } else { 0 })));
    t.held(1);
}

/// What the mix reports at the first sample under the published snapshot: every lane it names, at
/// `at`.
fn report_named(t: &mut T, at: i64) {
    let s = t.app.engine.session_arc();
    for tr in &s.tracks {
        for lane in tr.mixer.writing.iter().filter_map(StampLane::of) {
            t.app.auto.stamps.deliver_hand(WriteStamp::applied(s.write_serial, tr.id, lane, at));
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
        // The curve protection's guard (#614) before the first stamp holds the old curve there.
        let guard = t.app.engine.session().track(a).unwrap().lane(&AutoParam::Volume).unwrap().value_at(start + 419, 0.0);
        let bits = |v: &[(i64, f32)]| v.iter().map(|(at, x)| (*at, x.to_bits())).collect::<Vec<_>>();
        move_to(&mut t, a, -3.0);
        report_kind(&mut t, a, StampKind::Applied, start - 1_536, true);
        assert_eq!(bits(&t.points(a, &AutoParam::Volume)), bits(&prior), "begun at {begun}: the lead-in writes nothing");
        let first = move_to(&mut t, a, -6.0);
        report(&mut t, a, first, start + 420);
        let pts = t.points(a, &AutoParam::Volume);
        let before: Vec<(i64, f32)> = pts.iter().copied().filter(|p| p.0 < start + 420).collect();
        let mut kept: Vec<(i64, f32)> = prior.iter().copied().filter(|p| p.0 < start + 420).collect();
        kept.push((start + 419, guard));
        assert_eq!(bits(&before), bits(&kept), "begun at {begun}: the automation before the first stamp is as it was");
        assert!(
            pts.contains(&(start + 420, -6.0)) && !pts.iter().any(|p| p.0 == start),
            "begun at {begun}: the curve begins at the first stamp: {pts:?}"
        );
    }
    // A still Write lane behind latency (review 3, C4): its only Applied report is a lead-in read,
    // so its hold begins at the mix's Start report of its first read of played audio and runs to
    // the End report at Stop, replacing the old ride there; nothing before it changes.
    let mut t = T::new();
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    t.click(mid(t.row(a).mode_chip));
    t.menu("Write");
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -6.0})).unwrap();
    set_point(&mut t, a, 90_000, -2.0);
    set_point(&mut t, a, 100_000, -10.0);
    set_point(&mut t, a, 200_000, -4.0);
    // The curve protection's guards (#614) beside the hold hold this lane's curve.
    let old = t.app.engine.session().track(a).unwrap().lane(&AutoParam::Volume).unwrap().clone();
    t.app.run("transport.locate", json!({"at": 96_000})).unwrap();
    t.frames(2);
    t.key("Space");
    t.frames(10);
    report_kind(&mut t, a, StampKind::Applied, 93_952, true);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(90_000, -2.0), (100_000, -10.0), (200_000, -4.0)], "the lead-in writes nothing");
    report_kind(&mut t, a, StampKind::Start, 96_000, false);
    t.app.run("transport.stop", json!({})).unwrap();
    t.held(1);
    report_kind(&mut t, a, StampKind::End, 284_927, false);
    t.held(STOP_WAIT_FRAMES as usize + 1);
    assert_eq!(
        t.points(a, &AutoParam::Volume),
        vec![(90_000, -2.0), (95_999, old.value_at(95_999, 0.0)), (96_000, -6.0), (284_927, -6.0), (284_928, old.value_at(284_928, 0.0))],
        "the hold from the first read of played audio to Stop; the point before it as it was"
    );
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
    t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::Stopped, 0, a, StampLane::Volume, 0, SourceOrd::new(0)));
    t.held(1);
    // Stopped under step 0: not a step of this pass.
    assert!(t.app.auto.stamps.is_waiting(), "a Stopped report of another pass ends nothing");
    let serial = t.app.engine.session().write_serial;
    t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::Stopped, serial, a, StampLane::Volume, 0, SourceOrd::new(0)));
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
    t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::Stopped, old, a, StampLane::Volume, 0, SourceOrd::new(0)));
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

/// Touch in this module's tests: lane `a` in Touch over old points, `b` in Write; a drag of `a`'s
/// header volume by `dx` in `steps` steps, released at its end.
fn touch_scene(t: &mut T, old: &[(i64, f32)]) -> (TrackId, TrackId) {
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    t.app.set_automation_mode(a, AutomationMode::Touch).unwrap();
    let b = t.track("audio", "Bass");
    t.app.set_automation_mode(b, AutomationMode::Write).unwrap();
    for (at, v) in old {
        set_point(t, a, *at, *v);
    }
    t.frames(3);
    t.key("Space");
    (a, b)
}

/// Review 3, C5: the ordinary Touch gesture. Grab, move to a value, hold still over old points,
/// let go: the hold is written up to the release report (the run's last point, whatever the value),
/// so the old points under the hold are replaced, and nothing after the release changes.
///
/// Negative control: in `stamps::applied`, write the closing report with the step's `held` (false
/// for a still lane: no point, the hold forgotten).
#[test]
fn a_touch_held_still_then_released_writes_its_hold_to_the_release() {
    let mut t = T::new();
    let (a, _) = touch_scene(&mut t, &[(150_000, -20.0), (250_000, -8.0), (400_000, -1.0)]);
    let drag = |t: &mut T, dx: f32| {
        let (x, y) = mid(t.row(a).volume);
        t.input("ui.drag", json!({"x": x, "y": y, "to_x": x + dx, "to_y": y, "steps": 10}));
        t.frames(15);
    };
    drag(&mut t, 40.0);
    // The moves' reports: the last pending step at 100,500, then the release step at 340,000.
    let moved = *t.app.auto.stamps.pending_for(a).last().expect("the touch named its moves");
    report(&mut t, a, moved, 100_500);
    let v = t.points(a, &AutoParam::Volume).iter().find(|p| p.0 == 100_500).expect("the move").1;
    assert!(t.app.engine.session().write_serial > moved, "the release step is published");
    report_named(&mut t, 340_000);
    let pts = t.points(a, &AutoParam::Volume);
    assert!(pts.contains(&(340_000, v)), "the release report is the run's last point: {pts:?}");
    assert!(!pts.iter().any(|p| p.0 == 150_000 || p.0 == 250_000), "the old points under the hold are replaced: {pts:?}");
    assert!(pts.contains(&(400_000, -1.0)), "after the release the lane is as it was: {pts:?}");
    // The release report named the lane for the last time; the mix then ends it where it last read
    // (#826's End for a lane that stops being named): a closed run has nothing to end, so the
    // released lane writes nothing extra.
    report_kind(&mut t, a, StampKind::End, 341_000, false);
    assert_eq!(t.points(a, &AutoParam::Volume), pts, "the End after the release writes nothing");
}

/// C5 across a loop wrap: a Touch hold that a wrap interrupts is closed at the End report, starts
/// again at the Start report, and ends at the release report.
///
/// Negative control: as above.
#[test]
fn a_touch_hold_across_a_wrap_is_written_to_the_release() {
    let mut t = T::new();
    let (a, _) = touch_scene(&mut t, &[(5_000, -12.0), (30_000, -20.0)]);
    let (x, y) = mid(t.row(a).volume);
    t.input("ui.drag", json!({"x": x, "y": y, "to_x": x + 40.0, "to_y": y, "steps": 10}));
    t.frames(15);
    let moved = *t.app.auto.stamps.pending_for(a).last().expect("moves");
    report(&mut t, a, moved, 20_000);
    let v = t.points(a, &AutoParam::Volume).iter().find(|p| p.0 == 20_000).expect("the move").1;
    report_kind(&mut t, a, StampKind::End, 47_999, false);
    report_kind(&mut t, a, StampKind::Start, 0, false);
    // The second lap's hold ends at the release, before it reaches the first lap's points.
    report_named(&mut t, 10_000);
    let pts = t.points(a, &AutoParam::Volume);
    for p in [(0, v), (10_000, v), (20_000, v), (47_999, v)] {
        assert!(pts.contains(&p), "{p:?} in {pts:?}");
    }
    assert!(!pts.iter().any(|p| p.0 == 5_000 || p.0 == 30_000), "the old points under the holds are replaced: {pts:?}");
}

/// C5 in Latch: a latched lane still after the release keeps being written; its hold closes at the
/// End report at Stop.
///
/// Negative control: in `stamps::place`, ignore End.
#[test]
fn a_latch_hold_is_written_to_stop() {
    let mut t = T::new();
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    t.app.set_automation_mode(a, AutomationMode::Latch).unwrap();
    set_point(&mut t, a, 150_000, -20.0);
    t.frames(3);
    t.key("Space");
    let (x, y) = mid(t.row(a).volume);
    t.input("ui.drag", json!({"x": x, "y": y, "to_x": x + 40.0, "to_y": y, "steps": 10}));
    t.frames(15);
    let moved = *t.app.auto.stamps.pending_for(a).last().expect("moves");
    report(&mut t, a, moved, 100_000);
    let v = t.points(a, &AutoParam::Volume).iter().find(|p| p.0 == 100_000).expect("the move").1;
    t.frames(20);
    t.app.run("transport.stop", json!({})).unwrap();
    t.held(1);
    report_kind(&mut t, a, StampKind::End, 200_000, false);
    let pts = t.points(a, &AutoParam::Volume);
    assert!(pts.contains(&(200_000, v)) && !pts.iter().any(|p| p.0 == 150_000), "the hold to Stop: {pts:?}");
    t.held(STOP_WAIT_FRAMES as usize + 1);
}

/// Review 3, N1: the last move's step and the release step are both replaced before they render;
/// the released lane stays named, so the next snapshot's report writes the last move there as the
/// run's last point (nothing of the ride is dropped).
///
/// Negative control: in `stamps::step`, name a released lane only once (the old rule).
#[test]
fn a_release_whose_steps_coalesce_still_writes_the_rides_end() {
    let mut t = T::new();
    let (a, b) = touch_scene(&mut t, &[]);
    let (x, y) = mid(t.row(a).volume);
    t.input("ui.drag", json!({"x": x, "y": y, "to_x": x + 40.0, "to_y": y, "steps": 10}));
    t.frames(15);
    // Another lane moves: its snapshot is the first to render.
    move_to(&mut t, b, -3.0);
    assert!(t.app.engine.session().track(a).unwrap().mixer.writing.contains(&AutoParam::Volume), "the released lane is still named");
    report_named(&mut t, 200_000);
    assert!(t.points(a, &AutoParam::Volume).iter().any(|p| p.0 == 200_000), "the ride's end: {:?}", t.points(a, &AutoParam::Volume));
    assert!(t.app.auto.stamps.pending_for(a).is_empty());
}

/// Review 3, N2: touched again before the release report arrives: the new touch's points are kept
/// and written at their reports, and its run goes on.
///
/// Negative control: in `stamps::applied`, drop every pending point of the lane at a closing
/// report (the old `retain`).
#[test]
fn a_retouch_before_the_release_report_keeps_the_new_touchs_points() {
    let mut t = T::new();
    let (a, _) = touch_scene(&mut t, &[]);
    let drag = |t: &mut T, dx: f32| {
        let (x, y) = mid(t.row(a).volume);
        t.input("ui.drag", json!({"x": x, "y": y, "to_x": x + dx, "to_y": y, "steps": 10}));
        t.frames(15);
    };
    drag(&mut t, 40.0);
    let release = t.app.engine.session().write_serial;
    drag(&mut t, -40.0);
    let second = t.app.auto.stamps.pending_for(a);
    let newest = *second.last().expect("the new touch's moves");
    assert!(newest > release);
    // The release step's report comes first, then the new touch's.
    t.app.auto.stamps.deliver_hand(WriteStamp::applied(release, a, StampLane::Volume, 100_000));
    t.held(1);
    assert!(t.app.auto.stamps.pending_for(a).contains(&newest), "the new touch's points are kept");
    report(&mut t, a, newest, 110_000);
    assert!(t.points(a, &AutoParam::Volume).iter().any(|p| p.0 == 110_000), "{:?}", t.points(a, &AutoParam::Volume));
}

/// Review 3, C4's milder form: a latent Write lane still from Play and moved later: its hold runs
/// from its first read of played audio (the mix's Start report) to the move, replacing the old
/// points there; before that read nothing changes.
///
/// Negative control: in `stamps::place`, ignore Start.
#[test]
fn a_latent_still_lane_moved_later_holds_from_its_first_read_of_played_audio() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 96_000);
    set_point(&mut t, a, 90_000, -2.0);
    set_point(&mut t, a, 120_000, -10.0);
    t.frames(10);
    report_kind(&mut t, a, StampKind::Applied, 93_952, true);
    report_kind(&mut t, a, StampKind::Start, 96_000, false);
    t.frames(10);
    let s = move_to(&mut t, a, -6.0);
    report(&mut t, a, s, 150_000);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(90_000, -2.0), (96_000, 0.0), (149_999, 0.0), (150_000, -6.0)]);
}

/// Review 3, the hard step at the interface: a move's glide is written as heard, both ends at the
/// mix's reports: the move's report writes where the glide starts (after a hold, the old value: the
/// hold ends there), GlideEnd writes the new value where it landed. A move before the glide lands
/// starts from where it stood and no stale end is written; a wrap inside a glide writes where it
/// stood at End and Start, and it lands after the wrap.
///
/// Negative control: in `stamps::place`, ignore GlideEnd.
#[test]
fn a_moves_glide_is_written_from_where_it_started_to_where_it_landed() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    report_named(&mut t, 10_000);
    t.frames(10);
    let glide = |t: &mut T, kind: StampKind, serial: u64, at: i64, db: f32| {
        t.app.auto.stamps.deliver_hand(WriteStamp::new(kind, serial, a, StampLane::Volume, at, SourceOrd::new(0)).with_glide(db));
        t.held(1);
    };
    let s1 = move_to(&mut t, a, -6.0);
    glide(&mut t, StampKind::Applied, s1, 60_000, 6.0);
    glide(&mut t, StampKind::GlideEnd, s1, 60_959, 0.0);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(10_000, 0.0), (60_000, 0.0), (60_959, -6.0)], "a hold, then the glide");
    let s2 = move_to(&mut t, a, -12.0);
    glide(&mut t, StampKind::Applied, s2, 70_000, 6.0);
    let s3 = move_to(&mut t, a, -18.0);
    glide(&mut t, StampKind::Applied, s3, 70_480, 3.0);
    glide(&mut t, StampKind::GlideEnd, s3, 71_439, 0.0);
    let pts = t.points(a, &AutoParam::Volume);
    assert!(!pts.iter().any(|p| p.1 == -12.0), "the first glide never landed: no point at its target: {pts:?}");
    for p in [(70_000, -6.0), (70_480, -15.0), (71_439, -18.0)] {
        assert!(pts.contains(&p), "{p:?} in {pts:?}");
    }
    let s4 = move_to(&mut t, a, -6.0);
    glide(&mut t, StampKind::Applied, s4, 80_000, -12.0);
    glide(&mut t, StampKind::End, s4, 80_479, -6.0);
    glide(&mut t, StampKind::Start, s4, 2_000, -6.0);
    glide(&mut t, StampKind::GlideEnd, s4, 2_479, 0.0);
    let pts = t.points(a, &AutoParam::Volume);
    for p in [(80_479, -12.0), (2_000, -12.0), (2_479, -6.0)] {
        assert!(pts.contains(&p), "{p:?} in {pts:?}");
    }
}

/// Review 3, N4: after the ring dropped a report, no lane's remembered value is written (the dropped
/// report may have carried a newer one): an End at Stop writes nothing for the lane, and the status
/// line says points could not be written; the lane's next report of a step that moved it is trusted
/// again.
///
/// Negative control: in `stamps::receive`, keep the trusted lanes when the dropped count moves.
#[test]
fn after_a_dropped_report_no_remembered_value_is_written() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    let s1 = move_to(&mut t, a, -6.0);
    report(&mut t, a, s1, 10_000);
    set_point(&mut t, a, 30_000, -20.0);
    // A later step's report is dropped: the lane's value there is unknown.
    move_to(&mut t, a, -9.0);
    t.app.auto.stamps.seam_dropped = 1;
    report_kind(&mut t, a, StampKind::End, 40_000, false);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(10_000, -6.0), (30_000, -20.0)], "no stale value at the End");
    assert_eq!(t.app.status.message().map(|m| m.text.as_str()), Some(DROPPED_NOTE));
    let s3 = move_to(&mut t, a, -12.0);
    report(&mut t, a, s3, 50_000);
    assert!(t.points(a, &AutoParam::Volume).contains(&(50_000, -12.0)), "trusted again at its next moved step");
}

/// With ADR 0066 T2 underneath, each report carries the identity of the map the mix rendered it
/// under (`WriteStamp::map`, `TempoMap::fingerprint`), and `stamps::report_position` converts from
/// that map for every report kind (enabled by the A1/H2 integration). What this test proves (runs
/// of 2026-12-13): the ride across the edit keeps its beats through the edit's retime of the lane
/// and the run's own move (`follow_tempo`): the move written before the edit is retimed with the
/// lane, the hold covers exactly what the pass ran over, and the reports after the re-anchor are
/// written where they fall. It does NOT exercise the report conversion: its only old-map report
/// placed after the edit is a hold mark, whose position no point takes, so it passes with
/// `report_position` ignoring `x.map` and even with it converting nothing.
/// `a_jump_reported_under_the_old_map_after_a_tempo_edit_lands_on_its_beat` and
/// `host::tempo_automation_tests` are the conversion's tests. Negative control (run 2026-12-13):
/// `stamps::follow_tempo` not moving the runs: the retimed move at 48,000 is cleared.
///
/// A Write ride with a hold across a tempo edit made by the engine's tempo command during play (the
/// lane's points retimed by it): a move heard before the edit, a hold mark reported between the
/// edit and the re-anchor (still rendered under 120 BPM, so in the old map's positions), a move
/// after it under 60 BPM, End at Stop. Every point lands on the beat it was heard at; the hold
/// covers exactly the beats the pass ran over; the old automation the pass did not run over is
/// kept, retimed.
#[test]
fn a_ride_across_a_tempo_edit_is_written_on_the_beats_it_was_heard_at() {
    let old = transit_time::TempoMap::new(120.0, 4, 4).unwrap();
    let new = transit_time::TempoMap::new(60.0, 4, 4).unwrap();
    let mut t = T::new();
    t.app.engine.session_mut().tempo = old.clone();
    let a = stamped_pass(&mut t, 0);
    t.app.engine.session_mut().track_mut(a).unwrap().ticks_timebase = true;
    set_point(&mut t, a, 10_000, -20.0);
    set_point(&mut t, a, 300_000, -1.0);
    let deliver = |t: &mut T, x: WriteStamp, map: &transit_time::TempoMap| {
        t.app.auto.stamps.deliver_hand(WriteStamp { map: map.fingerprint(), ..x });
        t.held(1);
    };
    let s1 = move_to(&mut t, a, -6.0);
    deliver(&mut t, WriteStamp::applied(s1, a, StampLane::Volume, 24_000), &old);
    t.frames(10);
    t.app.run("event.tempo", json!({"bpm": 60.0, "at": 0})).unwrap();
    // The hold's mark from a block rendered before the re-anchor: old map, 40,000 (new 80,000).
    let serial = t.app.engine.session().write_serial;
    deliver(&mut t, WriteStamp::applied(serial, a, StampLane::Volume, 40_000), &old);
    t.frames(10);
    let s2 = move_to(&mut t, a, -9.0);
    deliver(&mut t, WriteStamp::applied(s2, a, StampLane::Volume, 120_000), &new);
    t.app.run("transport.stop", json!({})).unwrap();
    t.held(1);
    let serial = t.app.engine.session().write_serial;
    deliver(&mut t, WriteStamp::new(StampKind::End, serial, a, StampLane::Volume, 144_000, SourceOrd::new(0)), &new);
    t.held(STOP_WAIT_FRAMES as usize + 1);
    assert_eq!(
        t.points(a, &AutoParam::Volume),
        vec![(20_000, -20.0), (48_000, -6.0), (119_999, -6.0), (120_000, -9.0), (144_000, -9.0), (600_000, -1.0)],
        "on the beats heard; the hold over exactly what the pass ran over"
    );
}

/// ADR 0058 P.8's tempo-map generation for every report kind (ADR 0066 T2, the A1/H2 integration):
/// a Write ride on a bar-timebase track at 120 BPM; the engine's tempo command makes it 60 BPM while
/// blocks rendered under the old map are still on their way: a loop wrap's End (47,999) and Start
/// (0) reports from such a block, delivered after the edit, carry the old map's identity, so the
/// hold closes at 95,998, the old position's beat under the new map, and the run starts again at 0.
/// A report with no identity (made without a block) falls back to its step's map.
///
/// Fails before the integration: End and Start are written at their old-map positions (the hold
/// closes at 47,999). Negative control: `report_position` ignoring `x.map`.
#[test]
fn a_jump_reported_under_the_old_map_after_a_tempo_edit_lands_on_its_beat() {
    let old = transit_time::TempoMap::new(120.0, 4, 4).unwrap();
    let mut t = T::new();
    t.app.engine.session_mut().tempo = old.clone();
    let a = stamped_pass(&mut t, 0);
    t.app.engine.session_mut().track_mut(a).unwrap().ticks_timebase = true;
    let s1 = move_to(&mut t, a, -6.0);
    t.app.auto.stamps.deliver_hand(WriteStamp { map: old.fingerprint(), ..WriteStamp::applied(s1, a, StampLane::Volume, 24_000) });
    t.held(1);
    t.frames(5);
    t.app.run("event.tempo", json!({"bpm": 60.0, "at": 0})).unwrap();
    t.held(1);
    let serial = t.app.engine.session().write_serial;
    for (kind, at) in [(StampKind::End, 47_999), (StampKind::Start, 0)] {
        t.app
            .auto
            .stamps
            .deliver(WriteStamp { map: old.fingerprint(), ..WriteStamp::new(kind, serial, a, StampLane::Volume, at, SourceOrd::new(0)) });
    }
    t.held(1);
    let pts = t.points(a, &AutoParam::Volume);
    assert_eq!(pts, vec![(0, -6.0), (48_000, -6.0), (95_998, -6.0)], "the hold closes on the beat its End was read at");
}

/// Review 4, C6: a ride with a hold across a tempo edit made by the engine's tempo command during a
/// pass, on a bar-timebase track, in Write, Touch and Latch, slowing down (120 to 60 BPM) and
/// speeding up (120 to 240): the edit retimes the lane's points, and the run goes on in beats (the
/// mix reports no jump at a bar-timebase re-anchor). A move after the edit, reported at its new
/// map position, closes the hold there; End at Stop ends the run. The lane holds exactly the ride
/// as retimed, the hold over what the pass ran over (the old point under it replaced), and the old
/// automation the pass did not run over, retimed: nothing before the lane's first stamped point is
/// overwritten, nothing the pass did not run over is deleted.
///
/// Negative control: `stamps::follow_tempo` not converting (the run's last point stays in the old
/// map's positions: slowing down deletes the retimed ride; speeding up keeps the old point under
/// the hold).
#[test]
fn a_ride_across_a_tempo_command_keeps_the_retimed_ride_and_replaces_only_what_it_ran_over() {
    for mode in [AutomationMode::Write, AutomationMode::Touch, AutomationMode::Latch] {
        for bpm in [60.0, 240.0] {
            let ctx = format!("{mode:?}, 120 to {bpm} BPM");
            let conv = |x: i64| (x as f64 * 120.0 / bpm).round() as i64;
            let mut t = T::new();
            t.app.engine.session_mut().tempo = transit_time::TempoMap::new(120.0, 4, 4).unwrap();
            t.app.auto.stamps.seam = true;
            t.app.ui.thin_after_write = false;
            let a = t.with_lane();
            t.app.engine.session_mut().track_mut(a).unwrap().ticks_timebase = true;
            t.app.set_automation_mode(a, mode).unwrap();
            // Before the ride, under the hold, after the pass.
            for (at, v) in [(10_000, -20.0), (30_000, -15.0), (300_000, -1.0)] {
                set_point(&mut t, a, at, v);
            }
            // The curve protection's guards (#614): before the ride, written before the tempo
            // command from the lane as the pass began (then retimed with every point); after the
            // End, written after it from that lane retimed with the command.
            let orig = t.app.engine.session().track(a).unwrap().lane(&AutoParam::Volume).unwrap().clone();
            let mut retimed = orig.clone();
            retimed.points.iter_mut().for_each(|p| p.at = conv(p.at));
            let pre = (conv(23_999), orig.value_at(23_999, 0.0));
            let post = (conv(72_000) + 1, retimed.value_at(conv(72_000) + 1, 0.0));
            t.frames(3);
            t.key("Space");
            assert!(t.app.is_playing(), "{ctx}");
            let hand = (mode != AutomationMode::Write).then_some(a);
            t.app.run("mix.volume", json!({"tracks": [a.0], "db": -6.0})).unwrap();
            t.steps(2, false, hand);
            let s1 = *t.app.auto.stamps.pending_for(a).last().expect("the move is named");
            t.app.auto.stamps.deliver_hand(WriteStamp::applied(s1, a, StampLane::Volume, 24_000));
            t.steps(1, false, hand);
            // The hand holds still over the old point at 30,000; the tempo command at old 48,000.
            t.steps(10, true, hand);
            t.app.run("event.tempo", json!({"bpm": bpm, "at": 0})).unwrap();
            assert!(t.points(a, &AutoParam::Volume).contains(&(conv(24_000), -6.0)), "{ctx}: the edit retimed the lane");
            t.steps(10, true, hand);
            t.app.run("mix.volume", json!({"tracks": [a.0], "db": -9.0})).unwrap();
            t.steps(2, false, hand);
            let s2 = *t.app.auto.stamps.pending_for(a).last().expect("the move is named");
            t.app.auto.stamps.deliver_hand(WriteStamp::applied(s2, a, StampLane::Volume, conv(60_000)));
            t.steps(1, false, hand);
            t.app.run("transport.stop", json!({})).unwrap();
            t.held(1);
            report_kind(&mut t, a, StampKind::End, conv(72_000), false);
            t.held(STOP_WAIT_FRAMES as usize + 1);
            assert_eq!(
                t.points(a, &AutoParam::Volume),
                vec![
                    (conv(10_000), -20.0),
                    pre,
                    (conv(24_000), -6.0),
                    (conv(60_000) - 1, -6.0),
                    (conv(60_000), -9.0),
                    (conv(72_000), -9.0),
                    post,
                    (conv(300_000), -1.0)
                ],
                "{ctx}"
            );
        }
    }
}

/// Review 4, N10: a Touch lane released, touched again and released again before the first
/// release's report: each run closes at its own release report (the first hold to the first
/// release, the re-touch's run to the second), and the automation between them is kept.
///
/// Negative control: in `stamps::release`, return at once while the lane is releasing (the old
/// rule: the second release is lost and the re-touch's run stays open).
#[test]
fn a_second_release_before_the_first_ones_report_closes_its_own_run() {
    let mut t = T::new();
    let (a, _) = touch_scene(&mut t, &[(15_000, -3.0), (25_000, -12.0), (35_000, -20.0), (50_000, -1.0)]);
    // The curve protection's guards (#614) beside each run hold this lane's curve.
    let old = t.app.engine.session().track(a).unwrap().lane(&AutoParam::Volume).unwrap().clone();
    let g = |x: i64| (x, old.value_at(x, 0.0));
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -6.0})).unwrap();
    t.steps(2, false, Some(a));
    let s1 = *t.app.auto.stamps.pending_for(a).last().expect("the move is named");
    t.steps(2, true, Some(a));
    // Released (at the next write step, a frame or two on): the release step is published.
    t.steps(3, true, None);
    let r1 = t.app.engine.session().write_serial;
    // Touched again with a move, then released again, all before any report.
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -9.0})).unwrap();
    t.steps(3, true, Some(a));
    let s2 = *t.app.auto.stamps.pending_for(a).last().expect("the re-touch's move");
    assert!(s2 > r1);
    t.steps(3, true, None);
    let r2 = t.app.engine.session().write_serial;
    assert!(r2 > s2, "the second release is published");
    for (serial, at) in [(s1, 10_000), (r1, 20_000), (s2, 30_000), (r2, 40_000)] {
        t.app.auto.stamps.deliver_hand(WriteStamp::applied(serial, a, StampLane::Volume, at));
        t.held(1);
    }
    assert_eq!(
        t.points(a, &AutoParam::Volume),
        vec![
            g(9_999),
            (10_000, -6.0),
            (20_000, -6.0),
            g(20_001),
            (25_000, -12.0),
            g(29_999),
            (30_000, -9.0),
            (40_000, -9.0),
            g(40_001),
            (50_000, -1.0)
        ],
        "two runs, each closed at its release"
    );
}

/// Review 4, N13: a Touch release heard in the lead-in (grabbed and let go within the stage's
/// latency after Play) ends the run with no point: the crossing Start report starts nothing for the
/// released lane, and End at Stop writes nothing.
///
/// Negative control: in `stamps::applied`, return on a lead-in report before ending the closing
/// run.
#[test]
fn a_release_heard_in_the_lead_in_ends_the_run() {
    let mut t = T::new();
    let (a, _) = touch_scene(&mut t, &[(20_000, -20.0)]);
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -6.0})).unwrap();
    t.steps(2, true, Some(a));
    t.steps(3, true, None);
    report_kind(&mut t, a, StampKind::Applied, -500, true);
    report_kind(&mut t, a, StampKind::Start, 0, false);
    t.app.run("transport.stop", json!({})).unwrap();
    t.held(1);
    report_kind(&mut t, a, StampKind::End, 50_000, false);
    t.held(STOP_WAIT_FRAMES as usize + 1);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(20_000, -20.0)], "nothing written for the released lane");
}

// ---- ADR 0072 section 4.2: the write pass's floor is the heard position and its ordinal ----

/// Track `a` in Write, its Volume points from reports, played from `from` with the heard position
/// shown at `heard` with the render ordinal `ordinal` of its sample (the host's record, through the
/// seam).
fn heard_pass(t: &mut T, a: TrackId, from: i64, heard: i64, ordinal: i64) {
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    t.app.heard.seam =
        Some(crate::host::heard::Heard { position: heard, time: heard, approximate: false, playing: true, generation: 1, ordinal: Some(ordinal) });
    t.click(mid(t.row(a).mode_chip));
    t.menu("Write");
    t.app.run("transport.locate", json!({"at": from})).unwrap();
    t.frames(2);
    t.key("Space");
    assert!(t.app.is_playing());
}

/// A report of `kind` for `a`'s Volume under the published step, at `at` with render ordinal `k`.
fn report_at(t: &mut T, a: TrackId, kind: StampKind, at: i64, k: i64) {
    let serial = t.app.engine.session().write_serial;
    t.app.auto.stamps.deliver_hand(WriteStamp::new(kind, serial, a, StampLane::Volume, at, SourceOrd::new(k)));
    t.held(1);
}

/// `the_write_pass_floor_is_the_heard_position` (ADR 0072 section 4.2): in the loop [48,000,
/// 96,000), played from 48,000, a pass begins with the heard position at 95,000 (ordinal 47,000)
/// while the render position is past the wrap. Its start is the heard position and its floor that
/// ordinal (the mix gets the floor too); a report read below the floor (94,900, ordinal 46,900) is
/// not written; a report after the wrap (48,400, ordinal 48,400: a position compare would drop it,
/// being below 95,000) is written where it falls, and nothing is written at 95,000. In a second
/// pass, the first report exactly at the floor (95,000, ordinal 47,000) is a real report and is
/// written. A pass begun in a Locate's lead-in (the heard position
/// held at the Locate's 20,000, ordinal 10,000 after a discarded render advanced it) drops the
/// lead-in's report (59,000, ordinal 9,000) and writes the first after the Locate.
///
/// Negative control: in `stamps::below_floor`, compare with nothing but the mix's flag (the render
/// floor, ordinal 0): the report below the heard floor is written.
#[test]
fn the_write_pass_floor_is_the_heard_position() {
    let mut t = T::new();
    let a = t.with_lane();
    heard_pass(&mut t, a, 48_000, 95_000, 47_000);
    assert_eq!(t.app.auto.stamps.pass_start(), Some(95_000), "the pass starts at the heard position");
    assert_eq!(t.app.auto.stamps.pass_floor(), 47_000, "with the ordinal of its sample");
    assert_eq!(t.app.engine.session().write_floor, 47_000, "the mix floors at the same ordinal");
    let s = move_to(&mut t, a, -3.0);
    t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::Applied, s, a, StampLane::Volume, 94_900, SourceOrd::new(46_900)));
    t.held(1);
    assert!(t.points(a, &AutoParam::Volume).is_empty(), "a read below the floor is not written");
    let s = move_to(&mut t, a, -5.0);
    t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::Applied, s, a, StampLane::Volume, 48_400, SourceOrd::new(48_400)));
    t.held(1);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(48_400, -5.0)], "the read after the wrap, where it falls; nothing at 95,000");
    // The pass ends: the floor goes with it.
    t.key("Space");
    t.held(STOP_WAIT_FRAMES as usize + 1);
    assert_eq!(t.app.engine.session().write_floor, 0, "no floor without a pass");
    // The first report exactly at the floor is real, and written.
    let mut t = T::new();
    let a = t.with_lane();
    heard_pass(&mut t, a, 48_000, 95_000, 47_000);
    let s = move_to(&mut t, a, -4.0);
    t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::Applied, s, a, StampLane::Volume, 95_000, SourceOrd::new(47_000)));
    t.held(1);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(95_000, -4.0)], "the floor's own read");
    // A pass begun in a Locate's lead-in.
    let mut t = T::new();
    let a = t.with_lane();
    heard_pass(&mut t, a, 20_000, 20_000, 10_000);
    let s = move_to(&mut t, a, -3.0);
    t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::Applied, s, a, StampLane::Volume, 59_000, SourceOrd::new(9_000)));
    t.held(1);
    let s = move_to(&mut t, a, -6.0);
    t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::Applied, s, a, StampLane::Volume, 20_100, SourceOrd::new(10_100)));
    t.held(1);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(20_100, -6.0)], "the lead-in's move is dropped, the first after the Locate written");
}

/// `the_stretch_before_a_lanes_first_stamp_keeps_prior_automation` (ADR 0072 section 4.2): a lane
/// with points, a Write pass begun with the heard position at 100,000 (ordinal 5,000); the first
/// engine report is at 102,000 (ordinal 7,000). Every point of the lane between the pass start and
/// that report is unchanged, bit for bit, and the new curve begins at the report: no point at
/// 100,000.
///
/// Negative control: in `stamps::applied`, start a lane's first run at the pass start (the fill:
/// the first point clears from the start), which removes the points at 100,500 and 101,000.
#[test]
fn the_stretch_before_a_lanes_first_stamp_keeps_prior_automation() {
    let mut t = T::new();
    t.app.ui.thin_after_write = false;
    let lane_track = t.with_lane();
    set_point(&mut t, lane_track, 99_000, -1.0);
    set_point(&mut t, lane_track, 100_500, -7.5);
    set_point(&mut t, lane_track, 101_000, -8.25);
    let a = lane_track;
    heard_pass(&mut t, a, 96_000, 100_000, 5_000);
    let bits = |v: &[(i64, f32)]| v.iter().map(|(at, x)| (*at, x.to_bits())).collect::<Vec<_>>();
    let prior = t.points(a, &AutoParam::Volume);
    // The curve protection's guard (#614) before the first report holds the old curve there.
    let guard = t.app.engine.session().track(a).unwrap().lane(&AutoParam::Volume).unwrap().value_at(101_999, 0.0);
    let s = move_to(&mut t, a, -12.0);
    t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::Applied, s, a, StampLane::Volume, 102_000, SourceOrd::new(7_000)));
    t.held(1);
    let pts = t.points(a, &AutoParam::Volume);
    let before: Vec<(i64, f32)> = pts.iter().copied().filter(|p| p.0 < 102_000).collect();
    let mut kept = prior.clone();
    kept.push((101_999, guard));
    assert_eq!(bits(&before), bits(&kept), "the stretch before the first stamp is as it was");
    assert!(pts.contains(&(102_000, -12.0)) && !pts.iter().any(|p| p.0 == 100_000), "the curve begins at the first report: {pts:?}");
}

/// `a_held_control_in_write_mode_begins_at_its_first_engine_report` (ADR 0072 section 4.2): a Write
/// control held still for a whole pass begun with the heard position at 100,000 (ordinal 5,000):
/// its first point is at the lane's first engine report (102,500, ordinal 7,500), to the right of the
/// heard pass start, and its hold runs to the End report at Stop. Nothing at 100,000.
///
/// Negative control: as above (the fill): a point at 100,000.
#[test]
fn a_held_control_in_write_mode_begins_at_its_first_engine_report() {
    let mut t = T::new();
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    set_point(&mut t, a, 99_000, -1.0);
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -6.0})).unwrap();
    heard_pass(&mut t, a, 96_000, 100_000, 5_000);
    t.frames(5);
    report_at(&mut t, a, StampKind::Applied, 102_500, 7_500);
    t.app.run("transport.stop", json!({})).unwrap();
    t.held(1);
    report_at(&mut t, a, StampKind::End, 150_000, 55_000);
    t.held(STOP_WAIT_FRAMES as usize + 1);
    // With the curve protection's guards (#614) beside the run: the old curve (-1 dB) at 102,499 and
    // 150,001.
    assert_eq!(
        t.points(a, &AutoParam::Volume),
        vec![(99_000, -1.0), (102_499, -1.0), (102_500, -6.0), (150_000, -6.0), (150_001, -1.0)],
        "the hold from the first report to Stop"
    );
}

// ---- The grab rule (ADR 0058 P.8 and P.11 as amended 2026-12-13) ----

/// A Touch track `a` over a lane ramping -48 dB over two bars, playing from 40,000, with its Volume
/// held by the seam each frame.
fn grab_scene(t: &mut T) -> TrackId {
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    set_point(t, a, 0, 0.0);
    set_point(t, a, 192_000, -48.0);
    t.click(mid(t.row(a).mode_chip));
    t.menu("Touch");
    t.app.run("transport.locate", json!({"at": 40_000})).unwrap();
    t.frames(2);
    t.key("Space");
    assert!(t.app.is_playing());
    a
}

/// The grab rule, the interface's half: a relative grab of a Touch fader names its identity and the
/// value the control showed (-10 dB, at the heard playhead); the user's displacement (0, then -0.5
/// dB) is applied to the volume; the snapshot is adopted late and the mix reports the origin it took
/// where the stage took over (-11.392 dB, the lane 116 ms further on). The gesture is rebased on
/// it: the volume becomes the origin plus the displacement, the grab names the origin as shown, and
/// the point the pass writes for the step taken before the report is moved by the same rebase, so
/// the written ride starts from the value in force at the stage (no 1.4 dB step), with the
/// displacement kept. The grab ends with the drag.
///
/// Negative control: in `grab::value`, return the step's value as taken: the written point is the
/// value shown at the heard playhead plus the displacement (-10.5 instead of -11.892).
#[test]
fn a_grab_writes_from_the_origin_the_stage_took_over_at() {
    for d in [0.0f32, -0.5] {
        let mut t = T::new();
        let a = grab_scene(&mut t);
        crate::automation::grab::begin(&mut t.app, a, -10.0);
        t.app.run("mix.volume", json!({"tracks": [a.0], "db": -10.0 + d})).unwrap();
        t.steps(2, false, Some(a));
        let grab = t.app.engine.session().track(a).unwrap().mixer.grab.expect("the grab is named");
        assert_eq!(grab.shown_db, -10.0, "the value the control showed");
        let serial = *t.app.auto.stamps.pending_for(a).last().expect("the step's point waits for its report");
        let origin = -11.392f32;
        let took = WriteStamp::new(StampKind::Took, serial, a, StampLane::Volume, 50_000, SourceOrd::new(10_000));
        t.app.auto.stamps.seam_touch.push((a, Lane::Volume));
        t.app.auto.stamps.deliver_hand(WriteStamp { grab: grab.id, origin_db: origin, ..took });
        t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::Applied, serial, a, StampLane::Volume, 50_000, SourceOrd::new(10_000)));
        t.held(1);
        let m = &t.app.engine.session().track(a).unwrap().mixer;
        assert!((m.volume_db - (origin + d)).abs() < 1e-6, "d {d}: the control follows the acquired value: {}", m.volume_db);
        assert_eq!(m.grab.map(|g| g.shown_db), Some(origin), "d {d}: the grab names the origin");
        let pts = t.points(a, &AutoParam::Volume);
        let written = pts.iter().find(|p| p.0 == 50_000).map(|p| p.1);
        assert!(written.is_some_and(|v| (v - (origin + d)).abs() < 1e-6), "d {d}: the ride starts at the origin plus the displacement: {pts:?}");
        crate::automation::grab::end(&mut t.app, a);
        assert_eq!(t.app.engine.session().track(a).unwrap().mixer.grab, None, "the grab ends with the drag");
    }
}

/// The grab and its reports racing the drag's end (review of the integration, N1). A drag ended
/// before the mix's Took arrived keeps its grab named until that Took, which rebases the released
/// value (the document holds origin + d, as the stage applied) and then ends the grab. A drag ended
/// after Took but before the Applied report of a step taken before the rebase: that step's point is
/// still converted from the grab's origin (origins are kept until the pass ends).
/// Negative controls: `grab::end` ending the grab at once (the released value stays shown + d);
/// `grab::end` dropping the origin (the late step's point is written at shown + d).
#[test]
fn a_grab_released_before_its_reports_still_lands_on_its_origin() {
    let d = -0.5f32;
    let origin = -11.392f32;
    // Released before Took.
    let mut t = T::new();
    let a = grab_scene(&mut t);
    crate::automation::grab::begin(&mut t.app, a, -10.0);
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -10.0 + d})).unwrap();
    t.steps(2, false, Some(a));
    let id = t.app.engine.session().track(a).unwrap().mixer.grab.unwrap().id;
    let serial = *t.app.auto.stamps.pending_for(a).last().unwrap();
    crate::automation::grab::end(&mut t.app, a);
    assert!(t.app.engine.session().track(a).unwrap().mixer.grab.is_some(), "named until its Took");
    let took = WriteStamp::new(StampKind::Took, serial, a, StampLane::Volume, 50_000, SourceOrd::new(10_000));
    t.app.auto.stamps.deliver_hand(WriteStamp { grab: id, origin_db: origin, ..took });
    t.held(1);
    let m = &t.app.engine.session().track(a).unwrap().mixer;
    assert!((m.volume_db - (origin + d)).abs() < 1e-6, "the released value is rebased: {}", m.volume_db);
    assert_eq!(m.grab, None, "and the grab ends at its Took");
    // Released after Took, before an earlier step's Applied report.
    let mut t = T::new();
    let a = grab_scene(&mut t);
    crate::automation::grab::begin(&mut t.app, a, -10.0);
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -10.0 + d})).unwrap();
    t.steps(2, false, Some(a));
    let id = t.app.engine.session().track(a).unwrap().mixer.grab.unwrap().id;
    let serial = *t.app.auto.stamps.pending_for(a).last().unwrap();
    let took = WriteStamp::new(StampKind::Took, serial, a, StampLane::Volume, 50_000, SourceOrd::new(10_000));
    t.app.auto.stamps.deliver_hand(WriteStamp { grab: id, origin_db: origin, ..took });
    t.held(1);
    crate::automation::grab::end(&mut t.app, a);
    t.app.auto.stamps.seam_touch.push((a, Lane::Volume));
    t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::Applied, serial, a, StampLane::Volume, 50_000, SourceOrd::new(10_000)));
    t.held(1);
    let pts = t.points(a, &AutoParam::Volume);
    let written = pts.iter().find(|p| p.0 == 50_000).map(|p| p.1);
    assert!(written.is_some_and(|v| (v - (origin + d)).abs() < 1e-6), "the earlier step's point is converted: {pts:?}");
}

/// Undo and redo keep the runtime grab and floor (review of the integration, B2), through the
/// interface: a Touch drag (a grab, then its edits) is undone after the drag ended; the track has
/// no grab afterwards, so a later absolute move (a MIDI-mapped or hosted Volume, a command) takes no
/// displacement from a stale shown value, and a Latch pass would name no stale grab. Undo during a
/// pass keeps that pass's floor, so the mix does not flag its reports against another pass's.
/// Negative control: `Engine::keep_runtime_state` not carrying the grab and the floor.
#[test]
fn undo_keeps_no_stale_grab_and_the_pass_floor() {
    let mut t = T::new();
    let a = grab_scene(&mut t);
    // The document the undo returns to holds one floor; the pass running at the undo has set
    // another (so the check bites: review round 2, R2-6).
    t.app.engine.set_write_floor(100);
    crate::automation::grab::begin(&mut t.app, a, -10.0);
    t.app.set_value_merged(crate::fine::Target::Fader(a), -12.0, None).unwrap();
    t.held(1);
    t.app.engine.set_write_floor(5_000);
    let floor = t.app.engine.session().write_floor;
    assert_eq!(floor, 5_000);
    // The drag's grab ended (its Took came).
    t.app.engine.set_grab(a, None);
    assert_eq!(t.app.engine.session().track(a).unwrap().mixer.grab, None);
    t.app.engine.end_merge();
    t.app.engine.undo();
    assert_eq!(t.app.engine.session().track(a).unwrap().mixer.grab, None, "no stale grab after undo");
    assert_eq!(t.app.engine.session().write_floor, floor, "the running pass's floor is kept");
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -3.0})).unwrap();
    assert_eq!(t.app.engine.session().track(a).unwrap().mixer.grab, None, "an absolute move takes no displacement");
}

/// #826, the interface's half: a Write lane that is not named for a stretch (the track left Write
/// and came back in the same pass, or one lane was dropped) keeps the automation it had in that
/// stretch. The mix ends the lane's write at its last read when the lane stops being named (End,
/// `end_unnamed`); the hold closes there and the lane's next report begins a new run, so the old
/// point inside the gap survives. Without that End (what the mix reported before the fix) the run
/// stayed open across the gap and the next write cleared the old points inside it.
///
/// Negative control: in `stamps::place`, ignore End (the gap is cleared again).
#[test]
fn automation_between_two_written_stretches_survives_a_lane_not_named_in_it() {
    for end_reported in [true, false] {
        let mut t = T::new();
        let a = stamped_pass(&mut t, 0);
        report_named(&mut t, 10_000);
        set_point(&mut t, a, 30_000, -20.0);
        t.frames(20);
        if end_reported {
            report_kind(&mut t, a, StampKind::End, 14_999, false);
        }
        // The lane is named again from 60,000 and the pass runs to Stop at 70,000.
        report_named(&mut t, 60_000);
        t.app.run("transport.stop", json!({})).unwrap();
        t.held(1);
        report_kind(&mut t, a, StampKind::End, 70_000, false);
        t.held(STOP_WAIT_FRAMES as usize + 1);
        let pts = t.points(a, &AutoParam::Volume);
        if end_reported {
            assert_eq!(pts, vec![(10_000, 0.0), (14_999, 0.0), (30_000, -20.0), (60_000, 0.0), (70_000, 0.0)], "the gap keeps its point");
        } else {
            assert!(!pts.iter().any(|p| p.0 == 30_000), "without the End the run spans the gap and clears it: {pts:?}");
        }
    }
}

/// ADR 0073 rule 3.10 as amended, item 5: a report carrying another run identity than the lane's
/// last one breaks the run before it writes, whether or not the cut's End and Start arrived: the
/// lane's next point starts a new run and clears nothing across the gap, so a point already in the
/// lane there is kept.
/// Negative control: `stamps::place` without the run check: the point at 3,000 is cleared (one
/// run from 1,000 to 5,000).
#[test]
fn a_changed_run_breaks_the_lane_before_anything_later_is_written() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    set_point(&mut t, a, 3_000, -20.0);
    let s = move_to(&mut t, a, -1.0);
    t.app.auto.stamps.deliver_hand(WriteStamp { run: 1, ..WriteStamp::applied(s, a, StampLane::Volume, 1_000) });
    t.held(1);
    let s = move_to(&mut t, a, -2.0);
    // The cut's End and Start were lost: only the run identity says the reads were cut.
    t.app.auto.stamps.deliver_hand(WriteStamp { run: 2, ..WriteStamp::applied(s, a, StampLane::Volume, 5_000) });
    t.held(1);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(1_000, -1.0), (3_000, -20.0), (5_000, -2.0)], "nothing cleared across the cut");
    assert_eq!(t.app.pass_spans(a).len(), 2, "two runs");
}

/// The confirmed writes (#614): a report the Player never presented arrives `unheard` and carries
/// governing state only. Between a cut End at the last heard read (1,097) and a Start at the first
/// heard read after the hole (1,115), an unheard Applied (a move made in the hole) writes no point:
/// the old point inside the hole is kept, and the move's value governs the Start. An unheard
/// GlideEnd ends the glide with no point.
/// Negative control: `below_floor` ignoring `unheard`: the hole's Applied is written at 1,100.
#[test]
fn an_unheard_report_keeps_its_value_and_writes_no_point() {
    let mut t = T::new();
    let a = stamped_pass(&mut t, 0);
    set_point(&mut t, a, 1_105, -20.0);
    let s = move_to(&mut t, a, -1.0);
    t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::Applied, s, a, StampLane::Volume, 1_000, SourceOrd::new(1_000)));
    t.held(1);
    t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::End, s, a, StampLane::Volume, 1_097, SourceOrd::new(1_097)));
    t.held(1);
    let s = move_to(&mut t, a, -5.0);
    t.app
        .auto
        .stamps
        .deliver(WriteStamp { unheard: true, ..WriteStamp::new(StampKind::Applied, s, a, StampLane::Volume, 1_100, SourceOrd::new(1_100)) });
    t.held(1);
    t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::Start, s, a, StampLane::Volume, 1_115, SourceOrd::new(1_115)));
    t.held(1);
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(1_000, -1.0), (1_097, -1.0), (1_105, -20.0), (1_115, -5.0)], "the hole keeps its old point");
}
