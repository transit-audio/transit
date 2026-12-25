//! #847: one automation pass is one undo step, whatever else is moved during it. A control of a
//! track that is not written, moved during the pass, is its own step below the pass's.

use super::*;
use crate::fine::Target;

/// A Write track with its Volume lane shown and a plain (Read) track beside it, the pass running
/// and a few points written. The undo depth before the pass.
fn pass_with_other(t: &mut T) -> (TrackId, TrackId, usize) {
    let a = write_mode(t);
    let b = t.track("audio", "Other");
    t.app.ui.show_mixer = true;
    t.frames(3);
    let before = t.undo_len();
    t.key("Space");
    ramp(t, a, 5);
    assert!(t.app.pass_on(a));
    (a, b, before)
}

fn volume(t: &T, id: TrackId) -> f32 {
    t.app.engine.session().track(id).unwrap().mixer.volume_db
}

fn stop(t: &mut T) {
    t.key("Space");
    t.frames(3);
}

fn undo(t: &mut T) {
    t.app.run("edit.undo", json!({})).unwrap();
}

/// A drag of another track's fader, the pass writing on between its steps: one step of its own,
/// below the pass's. A second drag of the same fader is a second step. The first Undo takes the
/// whole pass and leaves both drags; the next two take the drags one by one; Redo brings all back.
///
/// Negative control: `beside_pass` returning false: the drags are undone with the pass.
#[test]
fn another_tracks_fader_drag_during_a_pass_is_its_own_step() {
    let mut t = T::new();
    let (a, b, before) = pass_with_other(&mut t);
    let start = volume(&t, b);
    let drag = |t: &mut T, dy: f32| {
        let f = strip_of(t, b).fader;
        let (x, y) = ((f[0] + f[2]) / 2.0, (f[1] + f[3]) / 2.0);
        // One event a frame: `input` returns after 30 frames, in the middle of the drag.
        t.input("ui.drag", json!({"x": x, "y": y, "to_x": x, "to_y": y + dy, "steps": 60}));
        ramp(t, a, 5);
        t.frames(60);
        volume(t, b)
    };
    let first = drag(&mut t, 40.0);
    assert_ne!(first, start, "the drag moved the fader");
    let second = drag(&mut t, -20.0);
    assert_ne!(second, first, "the second drag moved it again");
    stop(&mut t);
    let written = t.points(a, &AutoParam::Volume);
    assert!(!written.is_empty());
    let h = t.app.engine.undo_history();
    assert_eq!(h.len(), before + 3, "two drags, then the pass: {h:?}");
    assert_eq!(h.last().map(String::as_str), Some("Write Automation"), "{h:?}");
    undo(&mut t);
    assert!(t.points(a, &AutoParam::Volume).is_empty(), "one Undo removes the whole pass");
    assert_eq!(volume(&t, b), second, "and leaves the other track's fader");
    undo(&mut t);
    assert_eq!(volume(&t, b), first, "the next Undo takes the second drag");
    undo(&mut t);
    assert_eq!(volume(&t, b), start, "and the next the first");
    for _ in 0..3 {
        t.app.run("edit.redo", json!({})).unwrap();
    }
    assert_eq!((t.points(a, &AutoParam::Volume), volume(&t, b)), (written, second), "Redo brings everything back");
}

/// `n` moves of the written track's fader, two frames each, made the way the pass makes its own
/// writes: through the path that is no boundary of a height drag (ADR 0044, decision 5).
fn ride(t: &mut T, a: TrackId, n: usize) {
    for i in 0..n {
        t.app.execute_merged("mix.volume", &json!({"tracks": [a.0], "db": -12.0 - i as f32 * 0.1}), "ride").unwrap();
        crate::automation::note_pass_edit(&mut t.app);
        t.frames(2);
    }
}

/// A drag of another track's height handle across the pass's writes: the preview goes on to the
/// release, its one command is its own step below the pass's, and the pass stays one.
///
/// Negative control: `commit_height_preview` through `execute`: the pass is split.
#[test]
fn a_track_height_drag_during_a_pass_is_its_own_step() {
    let mut t = T::new();
    let (a, b, before) = pass_with_other(&mut t);
    // Under the mixer the second row's lower edge is scrolled out, and its handle with it.
    t.app.ui.show_mixer = false;
    t.frames(3);
    let height = |t: &T| t.app.engine.session().track(b).unwrap().height.points();
    let start = height(&t);
    let h = t.row(b).height_handle.unwrap();
    let (x, y) = mid(h);
    t.input("ui.drag", json!({"x": x, "y": y, "to_x": x, "to_y": y + 40.0, "steps": 60}));
    let points = t.app.auto.points_written;
    ride(&mut t, a, 5);
    assert!(t.app.arrange.height_gesture.is_some(), "the drag is still going");
    assert!(t.app.auto.points_written > points, "the pass wrote during it");
    t.frames(60);
    assert!((height(&t) - start - 40.0).abs() <= 1.0, "the whole drag counts: {start} to {}", height(&t));
    let dragged = height(&t);
    ramp(&mut t, a, 5);
    stop(&mut t);
    let h = t.app.engine.undo_history();
    assert_eq!(h.len(), before + 2, "the height, then the pass: {h:?}");
    undo(&mut t);
    assert!(t.points(a, &AutoParam::Volume).is_empty(), "one Undo removes the whole pass");
    assert_eq!(height(&t), dragged, "and leaves the height");
    undo(&mut t);
    assert_eq!(height(&t), start, "the next Undo takes the height");
}

/// A Pan value typed (or reset) during a pass: on the written track it joins the pass, on another
/// track it is its own step below. An unrelated rename after them leaves the pass's own Pan move
/// in the pass: one Undo gives it back.
///
/// Negative controls: `set_value` ending the merge during a pass (the pass is split); `pass_revert`
/// without Pan (the first Undo leaves the written track's Pan).
#[test]
fn a_typed_pan_during_a_pass_does_not_split_it() {
    let mut t = T::new();
    let (a, b, before) = pass_with_other(&mut t);
    let pan = |t: &T, id: TrackId| t.app.engine.session().track(id).unwrap().mixer.pan.clone();
    let (a0, b0) = (pan(&t, a), pan(&t, b));
    t.app.set_value(Target::Pan(a), 0.5).unwrap();
    ramp(&mut t, a, 5);
    t.app.set_value(Target::Pan(b), -0.5).unwrap();
    ramp(&mut t, a, 5);
    t.app.run("track.rename", json!({"track": b.0, "name": "Renamed"})).unwrap();
    ramp(&mut t, a, 5);
    stop(&mut t);
    let b1 = pan(&t, b);
    assert!(pan(&t, a) != a0 && b1 != b0);
    let h = t.app.engine.undo_history();
    assert_eq!(h.len(), before + 3, "the other track's Pan, the rename, the pass: {h:?}");
    undo(&mut t);
    assert!(t.points(a, &AutoParam::Volume).is_empty(), "one Undo removes the whole pass");
    assert_eq!((pan(&t, a), pan(&t, b)), (a0, b1), "with its own Pan move, not the other track's");
    assert_eq!(t.app.engine.session().track(b).unwrap().name, "Renamed");
    undo(&mut t);
    undo(&mut t);
    assert_eq!(pan(&t, b), b0);
    assert_eq!(t.app.engine.session().track(b).unwrap().name, "Other");
}

/// One of two written tracks leaves Write during the pass, by the header's menu or the plain
/// command; the other goes on. The pass stays one step: one Undo gives back both tracks' lanes.
///
/// Negative control: `thin_after_pass` squashing in the middle of the pass: the plain command
/// splits it.
#[test]
fn a_track_leaving_write_does_not_split_the_pass_of_the_others() {
    for menu in [true, false] {
        for thin in [true, false] {
            let row = format!("by the menu {menu}, thinned {thin}");
            let mut t = T::new();
            t.app.ui.thin_after_write = thin;
            let a = write_mode(&mut t);
            let b = write_track(&mut t, "Second");
            t.key("Space");
            ramp(&mut t, b, 10);
            ramp(&mut t, a, 10);
            if menu {
                t.app.set_automation_mode(b, AutomationMode::Read).unwrap();
            } else {
                t.app.run("mix.automation_mode", json!({"tracks": [b.0], "mode": "read"})).unwrap();
            }
            ramp(&mut t, a, 10);
            // An unrelated edit after it: the track that left is still part of the pass.
            t.app.run("track.rename", json!({"track": b.0, "name": "Renamed"})).unwrap();
            ramp(&mut t, a, 10);
            stop(&mut t);
            assert!(!t.points(a, &AutoParam::Volume).is_empty() && !t.points(b, &AutoParam::Volume).is_empty(), "{row}: both written");
            let h = t.app.engine.undo_history();
            assert_eq!(h.last().map(String::as_str), Some("Write Automation"), "{row}: {h:?}");
            undo(&mut t);
            assert!(t.points(a, &AutoParam::Volume).is_empty(), "{row}: one Undo removes the pass from the track that went on: {h:?}");
            assert!(t.points(b, &AutoParam::Volume).is_empty(), "{row}: and from the one that left: {h:?}");
            assert_eq!(t.app.engine.session().track(b).unwrap().name, "Renamed", "{row}: the rename stays");
        }
    }
}

/// A control of the written track that the pass moved goes back with the pass, whatever kind it is,
/// after an unrelated command placed below: a MIDI effect's value, and a rack macro with the member
/// parameter it maps.
///
/// Negative control: `pass_revert` without MIDI effects and racks: the first Undo leaves them moved.
#[test]
fn an_unrelated_command_leaves_midi_effect_and_macro_moves_in_the_pass() {
    let mut t = T::new();
    let keys = t.track("instrument", "Keys");
    let b = t.track("audio", "Other");
    t.app.add_midi_effect(keys, "midi_transpose").unwrap();
    t.app.add_device(keys, "compressor").unwrap();
    let rack = TrackId(t.app.run("rack.new", json!({"tracks": [keys.0]})).unwrap()["rack"].as_u64().unwrap());
    t.app.run("rack.macro_map", json!({"track": rack.0, "macro": 1, "member": keys.0, "slot": 0, "param": "threshold"})).unwrap();
    for id in [keys, rack] {
        t.app.set_automation_mode(id, AutomationMode::Write).unwrap();
    }
    t.frames(3);
    let held = |t: &T| {
        let s = t.app.engine.session();
        let k = s.track(keys).unwrap();
        (
            k.midi_effects[0].params.clone(),
            k.mixer.inserts[0].as_ref().unwrap().params.clone(),
            s.track(rack).unwrap().rack.as_ref().unwrap().macros[0].value,
        )
    };
    let (before, start) = (t.undo_len(), held(&t));
    t.key("Space");
    ramp(&mut t, keys, 5);
    t.app.execute_ui_merged("mix.midi_effect_param", &json!({"track": keys.0, "index": 0, "param": "semitones", "value": 7.0}), "midi").unwrap();
    t.app.execute_ui_merged("rack.macro", &json!({"track": rack.0, "macro": 1, "value": 0.6}), "macro").unwrap();
    ramp(&mut t, keys, 2);
    let moved = held(&t);
    assert!(moved.0 != start.0 && moved.1 != start.1 && moved.2 != start.2, "each one moved: {moved:?}");
    t.app.run("track.rename", json!({"track": b.0, "name": "Renamed"})).unwrap();
    ramp(&mut t, keys, 5);
    stop(&mut t);
    let h = t.app.engine.undo_history();
    assert_eq!(h.len(), before + 2, "the rename, then the pass: {h:?}");
    undo(&mut t);
    assert!(t.points(keys, &AutoParam::Volume).is_empty(), "one Undo removes the whole pass");
    assert_eq!(held(&t), start, "with every control it moved");
    assert_eq!(t.app.engine.session().track(b).unwrap().name, "Renamed", "and leaves the rename");
}

/// A send and a device added to the written track during a pass that rides another of its sends and
/// another device's parameter: what was added stays when the pass is undone, what the pass rode
/// goes back.
///
/// Negative control: `pass_revert` comparing the sends, or the inserts, as a whole: the ridden send
/// and parameter stay where the pass left them.
#[test]
fn a_send_and_a_device_added_during_a_pass_leave_what_it_rides_to_it() {
    let mut t = T::new();
    let a = write_mode(&mut t);
    t.app.run("mix.send", json!({"track": a.0, "slot": 0, "bus": "One", "level_db": -20.0})).unwrap();
    t.app.add_device(a, "compressor").unwrap();
    t.frames(3);
    let sends = |t: &T| t.app.engine.session().track(a).unwrap().mixer.sends.iter().map(|s| s.as_ref().map(|s| s.level_db)).collect::<Vec<_>>();
    let devices = |t: &T| {
        let s = t.app.engine.session();
        s.track(a).unwrap().mixer.inserts.iter().flatten().map(|i| (i.plugin.clone(), i.params.get("threshold").copied())).collect::<Vec<_>>()
    };
    let (before, sends0, devices0) = (t.undo_len(), sends(&t), devices(&t));
    t.key("Space");
    ramp(&mut t, a, 5);
    t.app.set_value_merged(Target::Send(a, 0), -6.0, None).unwrap();
    t.app.set_builtin_param((a, 0), "threshold", -35.0);
    ramp(&mut t, a, 2);
    t.app.run("mix.send", json!({"track": a.0, "slot": 1, "bus": "Two", "level_db": -3.0})).unwrap();
    ramp(&mut t, a, 2);
    t.app.add_device(a, "gain").unwrap();
    ramp(&mut t, a, 2);
    stop(&mut t);
    let h = t.app.engine.undo_history();
    assert_eq!(h.len(), before + 3, "the send, the device, the pass: {h:?}");
    undo(&mut t);
    let mut want = sends0.clone();
    want[1] = Some(-3.0);
    assert_eq!(sends(&t), want, "the ridden send goes back, the added one stays");
    let d = devices(&t);
    assert_eq!((d.len(), &d[0], d[1].0.as_str()), (2, &devices0[0], "gain"), "and so with the devices");
    undo(&mut t);
    undo(&mut t);
    assert_eq!((sends(&t), devices(&t)), (sends0, devices0), "the next two take what was added");
}
