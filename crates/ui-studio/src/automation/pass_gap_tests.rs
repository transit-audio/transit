//! #826: what lies between two written stretches of one pass stays as it was. These run without a
//! Player, so the pass itself gives every lane its positions (as it always does for Pan, sends and
//! plug-in parameters); the lanes the mix reports are covered by `stamps_mix_tests.rs`.

use super::*;
use crate::fine::Target;

/// Points of `hand` strictly between `from` and `to`, away from the two edges by more than a write
/// step.
fn between(hand: &[(i64, f32)], from: i64, to: i64) -> Vec<(i64, f32)> {
    hand.iter().copied().filter(|p| p.0 > from + 2_000 && p.0 < to - 2_000).collect()
}

/// `n` frames with the hand on `lane` of `a` in each.
fn touching(t: &mut T, a: TrackId, lane: &Lane, n: usize) {
    for _ in 0..n {
        t.app.auto.stamps.seam_touch.push((a, lane.clone()));
        t.frames(1);
    }
}

/// A track leaves its writing mode while another track goes on writing, and comes back in the same
/// pass with its control still. Both ways to change the mode (the header's menu and the plain
/// command), Write and Latch. The points in the gap stay bit for bit; what the track ran over
/// before it left and after it came back is replaced, still control or not; one Undo gives back
/// every lane as before the pass. A Latch track's control is moved again when it comes back: whether
/// Latch goes on without that is not what this holds.
///
/// Negative control: `write_pass` without `end_runs`: the gap is cleared at Stop.
#[test]
fn a_track_that_leaves_its_mode_and_comes_back_keeps_the_automation_between() {
    for (mode, label) in [(AutomationMode::Write, "write"), (AutomationMode::Latch, "latch")] {
        for menu in [true, false] {
            let row = format!("{label}, by the menu {menu}");
            let mut t = T::new();
            t.app.ui.thin_after_write = false;
            let a = t.with_lane();
            t.app.set_automation_mode(a, mode).unwrap();
            write_track(&mut t, "Other");
            let hand = comb(&mut t, a);
            let set = |t: &mut T, mode: AutomationMode, label: &str| {
                if menu {
                    t.app.set_automation_mode(a, mode).unwrap();
                } else {
                    t.app.run("mix.automation_mode", json!({"tracks": [a.0], "mode": label})).unwrap();
                }
            };
            t.key("Space");
            touching(&mut t, a, &Lane::Volume, 4);
            let began = t.app.engine.transport.position;
            t.frames(20);
            let left = t.app.engine.transport.position;
            set(&mut t, AutomationMode::Read, "read");
            t.frames(60);
            let back = t.app.engine.transport.position;
            set(&mut t, mode, label);
            if mode == AutomationMode::Latch {
                touching(&mut t, a, &Lane::Volume, 4);
            }
            t.frames(30);
            let stop = t.app.engine.transport.position;
            t.key("Space");
            t.frames(3);
            let pts = t.points(a, &AutoParam::Volume);
            let gap = between(&hand, left, back);
            assert!(gap.len() >= 8, "{row}: {} points in the gap", gap.len());
            for p in &gap {
                assert!(pts.contains(p), "{row}: the point {p:?} between the stretches ({left}..{back}) is kept: {pts:?}");
            }
            for (from, to) in [(began, left), (back, stop)] {
                let run_over = between(&hand, from, to);
                assert!(!run_over.is_empty(), "{row}: old points in {from}..{to}");
                assert!(!run_over.iter().any(|p| pts.contains(p)), "{row}: the written stretch {from}..{to} is replaced: {pts:?}");
            }
            t.app.run("edit.undo", json!({})).unwrap();
            assert_eq!(t.points(a, &AutoParam::Volume), hand, "{row}: one Undo gives the lane back: {:?}", t.app.engine.undo_history());
        }
    }
}

/// In Write mode a control other than the fader is written while it is held. Pan, let go and taken
/// again in the same pass: the points between the release and the second grab stay, before Stop and
/// after it. Touch does the same.
///
/// Negative control: as above: the second grab clears the points since the release.
#[test]
fn a_control_let_go_and_taken_again_keeps_the_automation_between() {
    for mode in [AutomationMode::Write, AutomationMode::Touch] {
        let mut t = T::new();
        t.app.ui.thin_after_write = false;
        let a = t.with_lane();
        t.app.set_automation_mode(a, mode).unwrap();
        let hand: Vec<(i64, f32)> = (1..=100).map(|k| (k * 2_000, if k % 2 == 0 { 0.5 } else { -0.5 })).collect();
        for (at, v) in &hand {
            t.app.run("automation.set_point", json!({"track": a.0, "param": "pan", "at": at, "value": v})).unwrap();
        }
        let ride = |t: &mut T, base: f32| {
            for i in 0..10 {
                t.app.set_value_merged(Target::Pan(a), base + 0.01 * i as f32, None).unwrap();
                touching(t, a, &Lane::Pan, 1);
            }
        };
        t.key("Space");
        ride(&mut t, 0.1);
        let released = t.app.engine.transport.position;
        t.frames(60);
        let again = t.app.engine.transport.position;
        ride(&mut t, -0.2);
        let gap = between(&hand, released, again);
        assert!(gap.len() >= 8, "{mode:?}: {} points in the gap", gap.len());
        for stopped in [false, true] {
            if stopped {
                t.key("Space");
                t.frames(3);
            }
            let pts = t.points(a, &AutoParam::Pan(0));
            for p in &gap {
                assert!(pts.contains(p), "{mode:?}, stopped {stopped}: the point {p:?} between the rides ({released}..{again}) is kept: {pts:?}");
            }
        }
    }
}

/// One lane stops being written while its track goes on writing another: a track in Write with its
/// fader still goes to Touch with the hand on Pan. The fader's hold is written up to there (Write
/// replaces what it ran over) and the Volume points after it stay.
///
/// Negative control: the release in `write_pass` without `close_holds`: the points the hold ran
/// over come back.
#[test]
fn one_lane_dropped_from_a_writing_track_ends_where_it_was_last_written() {
    let mut t = T::new();
    t.app.ui.thin_after_write = false;
    let a = write_mode(&mut t);
    let hand = comb(&mut t, a);
    t.key("Space");
    let began = t.app.engine.transport.position;
    touching(&mut t, a, &Lane::Pan, 20);
    let left = t.app.engine.transport.position;
    t.app.set_automation_mode(a, AutomationMode::Touch).unwrap();
    touching(&mut t, a, &Lane::Pan, 60);
    let stop = t.app.engine.transport.position;
    t.key("Space");
    t.frames(3);
    let pts = t.points(a, &AutoParam::Volume);
    let (under, after) = (between(&hand, began, left), between(&hand, left, stop));
    assert!(!under.is_empty() && !after.is_empty());
    assert!(!under.iter().any(|p| pts.contains(p)), "the hold replaced what it ran over up to {left}: {pts:?}");
    assert!(after.iter().all(|p| pts.contains(p)), "the points after the fader stopped being written stay: {pts:?}");
}
