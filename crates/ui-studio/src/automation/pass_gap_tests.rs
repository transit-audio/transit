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
/// every lane as before the pass. A Latch track's control is moved again when it comes back, since
/// Latch writes nothing before that.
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

/// The way out of Latch and back: by the header's menu or by the plain command.
fn set_mode(t: &mut T, a: TrackId, mode: AutomationMode, menu: bool) {
    if menu {
        t.app.set_automation_mode(a, mode).unwrap();
    } else {
        t.app.run("mix.automation_mode", json!({"tracks": [a.0], "mode": mode.label()})).unwrap();
    }
}

/// A Latch track with the comb on Volume and a square wave on Pan, both lanes latched for 20 frames
/// of a pass that another track keeps going. The two lanes' points as drawn.
fn latched_volume_and_pan(t: &mut T) -> (TrackId, Vec<(i64, f32)>, Vec<(i64, f32)>) {
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    t.app.set_automation_mode(a, AutomationMode::Latch).unwrap();
    write_track(t, "Other");
    let volume = comb(t, a);
    let pan: Vec<(i64, f32)> = (1..=100).map(|k| (k * 2_000, if k % 2 == 0 { 0.5 } else { -0.5 })).collect();
    for (at, v) in &pan {
        t.app.run("automation.set_point", json!({"track": a.0, "param": "pan", "at": at, "value": v})).unwrap();
    }
    t.key("Space");
    touching(t, a, &Lane::Volume, 2);
    touching(t, a, &Lane::Pan, 2);
    t.frames(16);
    (a, volume, pan)
}

/// A track that leaves Latch and comes back writes nothing until a control on it is touched again,
/// lane by lane: with Volume and Pan both latched before, neither goes on by itself, and a new touch
/// of Volume resumes Volume only. Every way out (Read, Off, Touch, Write), by the menu and by the
/// command, coming back 60 frames later and between the same two frames. While the track is in Write
/// its Volume is written, as always, so there only what follows is held.
///
/// Expected failure before the fix: both lanes go on being written from the return (the comb between
/// the return and the new touch is gone).
#[test]
fn a_track_back_in_latch_waits_for_a_new_touch_on_each_lane() {
    use AutomationMode as M;
    for out in [M::Read, M::Off, M::Touch, M::Write] {
        for menu in [true, false] {
            for away in [60, 0] {
                let row = format!("{}, by the menu {menu}, {away} frames away", out.label());
                let mut t = T::new();
                let (a, volume, pan) = latched_volume_and_pan(&mut t);
                let left = t.app.engine.transport.position;
                set_mode(&mut t, a, out, menu);
                t.frames(away);
                let back = t.app.engine.transport.position;
                set_mode(&mut t, a, M::Latch, menu);
                t.frames(40);
                let again = t.app.engine.transport.position;
                touching(&mut t, a, &Lane::Volume, 2);
                t.frames(30);
                let stop = t.app.engine.transport.position;
                t.key("Space");
                t.frames(3);
                let (v, p) = (t.points(a, &AutoParam::Volume), t.points(a, &AutoParam::Pan(0)));
                assert!(between(&volume, back, again).len() >= 8, "{row}: old points after the return");
                assert_eq!(between(&v, back, again), between(&volume, back, again), "{row}: Volume waits for its touch ({back}..{again})");
                if out != M::Write {
                    assert_eq!(between(&v, left, back), between(&volume, left, back), "{row}: Volume while away ({left}..{back})");
                }
                assert_eq!(between(&p, left, stop), between(&pan, left, stop), "{row}: Pan was not touched again ({left}..{stop})");
                let resumed = between(&volume, again, stop);
                assert!(!resumed.is_empty() && !resumed.iter().any(|x| v.contains(x)), "{row}: the new touch writes on ({again}..{stop}): {v:?}");
            }
        }
    }
}

/// The other end of the same rule: in a track that stays in Latch both lanes go on being written
/// until Stop, and after Stop the next Play waits for a new touch too.
#[test]
fn latch_goes_on_until_stop_and_the_next_play_waits_for_a_touch() {
    let mut t = T::new();
    let (a, volume, pan) = latched_volume_and_pan(&mut t);
    let from = t.app.engine.transport.position;
    t.frames(40);
    let stop = t.app.engine.transport.position;
    t.key("Space");
    t.frames(3);
    let (v, p) = (t.points(a, &AutoParam::Volume), t.points(a, &AutoParam::Pan(0)));
    for (old, now) in [(&volume, &v), (&pan, &p)] {
        let run_over = between(old, from, stop);
        assert!(!run_over.is_empty() && !run_over.iter().any(|x| now.contains(x)), "written until Stop ({from}..{stop}): {now:?}");
    }
    t.key("Space");
    t.frames(40);
    t.key("Space");
    t.frames(3);
    assert_eq!((t.points(a, &AutoParam::Volume), t.points(a, &AutoParam::Pan(0))), (v, p), "the next Play writes nothing untouched");
}

/// What is left of a plug-in editor's last move (it counts as held for `HOSTED_HOLD_S`) is not a new
/// touch: Latch, Read and Latch again within that time write nothing more. The editor's next value is
/// one.
///
/// Expected failure before the fix: the lane is still latched after the return (a still value adds
/// no points until its hold ends, so the latch is what shows it). The knob turned in Read, just before
/// the return, latches it too.
#[test]
fn the_rest_of_an_editors_move_is_no_new_touch() {
    let mut t = T::new();
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    t.app.add_device(a, "gain").unwrap();
    t.app.set_automation_mode(a, AutomationMode::Latch).unwrap();
    write_track(&mut t, "Other");
    let param = AutoParam::Plugin { slot: 0, param: "gain".into() };
    t.key("Space");
    t.frames(4);
    t.app.apply_edits(vec![(a, 0, "gain".into(), -3.0)]);
    t.frames(2);
    assert!(t.app.auto.latched.iter().any(|k| k.0 == a), "the editor's move latched its lane");
    set_mode(&mut t, a, AutomationMode::Read, true);
    set_mode(&mut t, a, AutomationMode::Latch, true);
    t.frames(3);
    assert!(!t.app.auto.latched.iter().any(|k| k.0 == a), "what is left of the move latches nothing");
    let settled = t.points(a, &param);
    assert!(!settled.is_empty());
    t.frames(30);
    assert_eq!(t.points(a, &param), settled, "nothing is written without a new touch");
    t.app.apply_edits(vec![(a, 0, "gain".into(), -6.0)]);
    t.frames(4);
    assert!(t.points(a, &param).len() > settled.len(), "the editor's next value is a new touch");
    // A knob turned while the track is in Read is no touch of Latch either.
    set_mode(&mut t, a, AutomationMode::Read, true);
    t.frames(20);
    let settled = t.points(a, &param);
    t.app.apply_edits(vec![(a, 0, "gain".into(), -9.0)]);
    t.frames(2);
    set_mode(&mut t, a, AutomationMode::Latch, true);
    t.frames(3);
    assert!(!t.app.auto.latched.iter().any(|k| k.0 == a), "what is left of a move made in Read latches nothing");
    t.frames(30);
    assert_eq!(t.points(a, &param), settled, "nothing is written after the return without a new touch");
    t.app.apply_edits(vec![(a, 0, "gain".into(), -12.0)]);
    t.frames(4);
    assert!(t.app.auto.latched.iter().any(|k| k.0 == a), "the editor's next value latches");
    t.key("Space");
}

/// A fader drag whose fader went away before the button came up (the mixer was hidden) ends with the
/// button: the next press, anywhere, is not its touch.
///
/// Expected failure before the fix: the gesture is still there, and the press on the track's own
/// header latches Volume.
#[test]
fn a_drag_whose_control_went_away_is_no_touch_for_the_next_press() {
    for header in [false, true] {
        let mut t = T::new();
        let a = t.with_lane();
        t.app.set_automation_mode(a, AutomationMode::Latch).unwrap();
        t.frames(3);
        t.key("Space");
        // As the drag's first frame leaves it; no control on the screen sees the button come up.
        if header {
            assert!(crate::arrange::begin_header_volume(&mut t.app, a, 0.0));
        } else {
            assert!(crate::mixer::begin_drag(&mut t.app, Target::Fader(a), 100.0));
        }
        t.frames(2);
        let name = mid(t.row(a).name_rect);
        t.click(name);
        assert!(!t.app.auto.latched.iter().any(|k| k.0 == a), "header {header}: a press elsewhere latches nothing");
        assert!(t.app.mixer.gesture.is_none() && t.app.arrange.gesture.is_none(), "header {header}");
        t.key("Space");
        t.frames(3);
        assert_eq!(t.app.engine.session().track(a).unwrap().mixer.grab, None, "header {header}: the grab ended with the drag and its pass");
    }
}

/// A plug-in editor's ride while its track goes to Latch. From Touch or Write the hand is on the
/// control and the pass writes it already: it goes on without a gap, though the editor sends no value
/// for a few write steps after the change. From Read or Off the ride was no automation move, so what
/// is left of its last value latches nothing until the next one.
///
/// Expected failure before the fix: from Touch and Write, the run ends at the change and a new one
/// starts at the editor's next value, with the old points between them still there.
#[test]
fn a_ride_goes_on_into_latch_only_from_a_writing_mode() {
    use AutomationMode as M;
    let param = AutoParam::Plugin { slot: 0, param: "gain".into() };
    let lane = Lane::Plugin { slot: 0, param: "gain".into() }.id();
    for (from, writes) in [(M::Touch, true), (M::Write, true), (M::Read, false), (M::Off, false)] {
        for menu in [true, false] {
            let row = format!("from {}, by the menu {menu}", from.label());
            let mut t = T::new();
            t.app.ui.thin_after_write = false;
            let a = t.with_lane();
            t.app.add_device(a, "gain").unwrap();
            let hand: Vec<(i64, f32)> = (1..=100).map(|k| (k * 2_000, if k % 2 == 0 { -1.0 } else { -2.0 })).collect();
            for (at, v) in &hand {
                t.app.run("automation.set_point", json!({"track": a.0, "param": lane, "at": at, "value": v})).unwrap();
            }
            t.app.set_automation_mode(a, from).unwrap();
            write_track(&mut t, "Other");
            t.key("Space");
            let ride = |t: &mut T, from: usize| {
                for k in from..from + 10 {
                    t.app.apply_edits(vec![(a, 0, "gain".into(), -10.0 - k as f32 * 0.5)]);
                    t.frames(1);
                }
            };
            ride(&mut t, 0);
            let start = t.app.engine.transport.position;
            set_mode(&mut t, a, M::Latch, menu);
            // Less than `HOSTED_HOLD_S` with no new value, and several write steps.
            t.frames(7);
            assert_eq!(t.app.auto.latched.iter().any(|k| k.0 == a), writes, "{row}: before the next value");
            let next = t.app.engine.transport.position;
            ride(&mut t, 10);
            assert!(t.app.auto.latched.iter().any(|k| k.0 == a), "{row}: the next value latches");
            t.key("Space");
            t.frames(3);
            let now = t.points(a, &param);
            let gap: Vec<_> = hand.iter().filter(|p| p.0 > start && p.0 < next).collect();
            assert!(gap.len() >= 2, "{row}: old points between the two values: {gap:?}");
            let kept = gap.iter().filter(|p| now.contains(p)).count();
            assert_eq!(kept, if writes { 0 } else { gap.len() }, "{row}: {start}..{next}: {now:?}");
        }
    }
}

/// A click (a switch, a preset) whose button came up before the track entered Latch latches nothing,
/// though no write step has seen it yet: Latch is chosen between the same two frames. A click made in
/// Latch does latch its lane.
///
/// Negative control: `release_left_latches` without taking `fresh` from the touches of a track that
/// enters Latch: the parameter is latched and written.
#[test]
fn a_click_released_before_the_track_enters_latch_latches_nothing() {
    let param = AutoParam::Plugin { slot: 0, param: "gain".into() };
    for from in [AutomationMode::Read, AutomationMode::Off] {
        for menu in [true, false] {
            let row = format!("from {}, by the menu {menu}", from.label());
            let mut t = T::new();
            let a = t.with_lane();
            t.app.add_device(a, "gain").unwrap();
            t.app.set_automation_mode(a, from).unwrap();
            write_track(&mut t, "Other");
            t.key("Space");
            assert!(t.app.auto.writing, "{row}: the pass runs");
            // As a device window's click leaves it: the value set, and no button down.
            let click = |t: &mut T, v: f32| {
                t.app.run("mix.insert_param", json!({"track": a.0, "slot": 0, "param": "gain", "value": v})).unwrap();
                t.app.touch_param(a, 0, "gain", false);
            };
            click(&mut t, -3.0);
            set_mode(&mut t, a, AutomationMode::Latch, menu);
            t.frames(30);
            assert!(!t.app.auto.latched.iter().any(|k| k.0 == a), "{row}: the click before Latch latches nothing");
            assert_eq!(t.points(a, &param), vec![], "{row}: and is not written");
            click(&mut t, -6.0);
            t.frames(4);
            assert!(t.app.auto.latched.iter().any(|k| k.0 == a), "{row}: a click in Latch latches");
            assert!(!t.points(a, &param).is_empty(), "{row}: and is written");
        }
    }
}

/// A Write track goes to Read for one frame and back while another track goes on writing. A frame is
/// shorter than a write step, so the step that ends the run of a lane no longer written (the dropped
/// lanes in `write_pass`) can miss that the track was away; leaving in either of two frames in a row,
/// one of the two misses it. The old points of that frame stay all the same.
fn a_frame_away_keeps_its_points(menu: bool) {
    for later in 0..2 {
        let row = format!("by the menu {menu}, left {later} frames later");
        let mut t = T::new();
        t.app.ui.thin_after_write = false;
        let a = t.with_lane();
        t.app.set_automation_mode(a, AutomationMode::Write).unwrap();
        write_track(&mut t, "Other");
        let hand: Vec<(i64, f32)> = (100..300).map(|k| (k * 200, if k % 2 == 0 { -3.0 } else { -9.0 })).collect();
        for (at, v) in &hand {
            set_point(&mut t, a, *at, *v);
        }
        t.key("Space");
        t.frames(later);
        let left = t.app.engine.transport.position;
        set_mode(&mut t, a, AutomationMode::Read, menu);
        t.frames(1);
        let back = t.app.engine.transport.position;
        set_mode(&mut t, a, AutomationMode::Write, menu);
        t.frames(20);
        let stop = t.app.engine.transport.position;
        t.key("Space");
        t.frames(3);
        let pts = t.points(a, &AutoParam::Volume);
        let away: Vec<_> = hand.iter().filter(|p| p.0 > left && p.0 < back).collect();
        assert!(away.len() >= 2, "{row}: old points in {left}..{back}: {away:?}");
        for p in &away {
            assert!(pts.contains(p), "{row}: the point {p:?} of the frame away ({left}..{back}) is kept: {pts:?}");
        }
        let after = between(&hand, back, stop);
        assert!(!after.is_empty() && !after.iter().any(|p| pts.contains(p)), "{row}: written again after the return ({back}..{stop}): {pts:?}");
    }
}

/// By the header's menu, which takes the track out of the pass at once.
///
/// Negative control: `set_automation_mode` without `end_track_runs`: the frame's points are gone.
#[test]
fn a_frame_away_from_write_by_the_menu_keeps_its_points() {
    a_frame_away_keeps_its_points(true);
}

/// By the plain command (the control channel, an Undo), which the pass sees in its next frame.
///
/// Negative control: `write_pass` without `end_runs` for the tracks that left: the frame's points are
/// gone.
#[test]
fn a_frame_away_from_write_by_the_command_keeps_its_points() {
    a_frame_away_keeps_its_points(false);
}
