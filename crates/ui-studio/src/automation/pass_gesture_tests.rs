//! #847: gestures that go on across several frames while a pass writes, and are no part of it: an
//! automation point dragged by hand, a hosted editor's knob, the tempo field.

use super::*;
use crate::fine::Target;

fn undo(t: &mut T) {
    t.app.run("edit.undo", json!({})).unwrap();
}

/// A Write track and a Read track, both with their Volume lanes shown, neither thinned.
fn two_lanes(t: &mut T) -> (TrackId, TrackId) {
    t.app.ui.thin_after_write = false;
    let a = write_mode(t);
    let b = t.track("audio", "Other");
    t.click(mid(t.row(b).automation));
    (a, b)
}

/// A point far ahead of the playhead, dragged up twice during a pass, on the written track's own
/// lane and on another track's: each drag is a step of its own below the pass's. The first Undo
/// removes what the pass wrote and leaves the point where the hand put it.
///
/// Negative control: the drag's press and release ending the merge: the pass is split and the
/// drags are in its steps.
#[test]
fn an_automation_point_dragged_during_a_pass_is_its_own_step() {
    const AT: i64 = 600_000;
    for written in [false, true] {
        let row = format!("on the written track {written}");
        let mut t = T::new();
        let (a, b) = two_lanes(&mut t);
        let on = if written { a } else { b };
        set_point(&mut t, on, AT, -24.0);
        t.frames(3);
        let before = t.undo_len();
        let value = |t: &T| t.points(on, &AutoParam::Volume).iter().find(|p| p.0 == AT).map(|p| p.1);
        let drag = |t: &mut T| {
            let p = t.lane(on, "volume").points.iter().find(|p| p.at == AT).cloned().expect("the point is drawn");
            t.input("ui.drag", json!({"x": p.x, "y": p.y, "to_x": p.x, "to_y": p.y - 12.0, "steps": 10}));
            value(t)
        };
        t.key("Space");
        ramp(&mut t, a, 5);
        let first = drag(&mut t);
        ramp(&mut t, a, 5);
        let second = drag(&mut t);
        ramp(&mut t, a, 5);
        assert!(first > Some(-24.0) && second > first, "{row}: both drags moved it: {first:?} {second:?}");
        t.key("Space");
        t.frames(3);
        let h = t.app.engine.undo_history();
        assert_eq!(h.len(), before + 3, "{row}: two drags, then the pass: {h:?}");
        assert_eq!(h.last().map(String::as_str), Some("Write Automation"), "{row}: {h:?}");
        for (left, what) in [(second, "the pass"), (first, "the second drag"), (Some(-24.0), "the first drag")] {
            undo(&mut t);
            assert_eq!(t.points(on, &AutoParam::Volume), left.map(|v| (AT, v)).into_iter().collect::<Vec<_>>(), "{row}: Undo takes {what}");
            assert!(written || t.points(a, &AutoParam::Volume).is_empty(), "{row}: nothing of the pass is left after Undo takes {what}");
        }
    }
}

/// A point added and one deleted by hand during a pass, on the written lane: a step each.
///
/// Negative control: `auto_exec` ending the merge around its commands: the pass is split.
#[test]
fn points_added_and_deleted_during_a_pass_are_their_own_steps() {
    let mut t = T::new();
    let (a, _) = two_lanes(&mut t);
    set_point(&mut t, a, 600_000, -12.0);
    let before = t.undo_len();
    t.key("Space");
    ramp(&mut t, a, 5);
    t.app.add_point(a, "volume", 700_000, -3.0).unwrap();
    ramp(&mut t, a, 5);
    t.app.auto.selection = vec![crate::automation::PointRef { track: a.0, lane: "volume".into(), at: 600_000 }];
    t.app.delete_points().unwrap();
    ramp(&mut t, a, 5);
    t.key("Space");
    t.frames(3);
    let h = t.app.engine.undo_history();
    assert_eq!(h.len(), before + 3, "the added point, the deleted one, the pass: {h:?}");
    for left in [vec![(700_000, -3.0)], vec![(600_000, -12.0), (700_000, -3.0)], vec![(600_000, -12.0)]] {
        undo(&mut t);
        assert_eq!(t.points(a, &AutoParam::Volume), left);
    }
}

/// A plug-in's own editor sends its parameter every frame, with no pointer the app can see: the run
/// is one step, on its own below a pass (on a track that is not written) or without one. A second
/// run after a rest is a second step.
///
/// Negative control: the idle frame ending the gesture while the touch is live: a step per frame.
#[test]
fn a_hosted_editors_run_of_values_is_one_step() {
    for passing in [true, false] {
        let mut t = T::new();
        let a = write_mode(&mut t);
        let b = t.track("audio", "Other");
        t.app.add_device(b, "gain").unwrap();
        t.frames(3);
        let before = t.undo_len();
        let gain = |t: &T| t.app.engine.session().track(b).unwrap().mixer.inserts[0].as_ref().and_then(|i| i.params.get("gain").copied());
        let start = gain(&t);
        if passing {
            t.key("Space");
            ramp(&mut t, a, 5);
        }
        let run = |t: &mut T, from: f32| {
            for i in 0..12 {
                t.app.apply_edits(vec![(b, 0, "gain".into(), from - 0.1 * i as f32)]);
                t.frames(1);
            }
            let end = gain(t);
            // The run ends when no value has come for a while.
            t.frames(30);
            end
        };
        let first = run(&mut t, -1.0);
        let second = run(&mut t, -4.0);
        if passing {
            t.key("Space");
            t.frames(3);
        }
        let h = t.app.engine.undo_history();
        assert_eq!(h.len(), before + 2 + usize::from(passing), "passing {passing}: {h:?}");
        if passing {
            undo(&mut t);
            assert!(t.points(a, &AutoParam::Volume).is_empty(), "one Undo removes the whole pass");
        }
        assert_eq!(gain(&t), second, "passing {passing}");
        undo(&mut t);
        assert_eq!(gain(&t), first, "passing {passing}");
        undo(&mut t);
        assert_eq!(gain(&t), start, "passing {passing}");
    }
}

/// Presses the tempo field and queues a drag up and back to where it began, one event a frame; the
/// release is the last event.
fn tempo_there_and_back(t: &mut T) {
    let (x, y) = mid(t.app.arrange.layout.transport["tempo"]);
    let at = |dy: f32| egui::pos2(x, y - dy);
    let button =
        |pressed| egui::Event::PointerButton { pos: at(0.0), button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    t.app.synthetic.push(egui::Event::PointerMoved(at(0.0)));
    t.app.synthetic.push(button(true));
    t.app.synthetic.extend((1..=10).chain((0..10).rev()).map(|i| egui::Event::PointerMoved(at(3.0 * i as f32))));
    t.app.synthetic.push(button(false));
}

/// The tempo field dragged and brought back to its start during a pass: that is no tempo edit, and
/// taking it back must not take the automation the pass wrote meanwhile.
///
/// Negative control: the release undoing the newest step during a pass: the points are gone.
#[test]
fn a_tempo_drag_brought_back_during_a_pass_keeps_the_automation_written_meanwhile() {
    let mut t = T::new();
    t.app.ui.thin_after_write = false;
    let a = write_mode(&mut t);
    let bpm = |t: &T| t.app.engine.session().tempo.tempos()[0].bpm;
    let tempo = bpm(&t);
    t.key("Space");
    ramp(&mut t, a, 5);
    tempo_there_and_back(&mut t);
    let mut highest = tempo;
    for i in 0..30 {
        t.app.set_value_merged(Target::Fader(a), -12.0 - 0.1 * i as f32, None).unwrap();
        t.frames(1);
        highest = highest.max(bpm(&t));
    }
    assert!(t.app.synthetic.is_empty(), "the drag is over");
    assert!(highest > tempo + 5.0 && bpm(&t) == tempo, "the tempo went up to {highest} and came back to {}", bpm(&t));
    t.key("Space");
    t.frames(3);
    // Every other of the 30 frames writes; most of them fall in the drag.
    let kept = t.points(a, &AutoParam::Volume).iter().filter(|p| p.1 <= -12.0 && p.1 > -14.2).count();
    assert!(kept >= 8, "the points written during the drag are kept: {:?}", t.points(a, &AutoParam::Volume));
}

/// A tempo drag during a pass is a step of its own, and the pass stays one.
#[test]
#[ignore = "witness (#847): a tempo drag still splits the pass. Its steps convert the material from the drag's start, which the route beside a pass does not do"]
fn a_tempo_drag_during_a_pass_is_its_own_step() {
    let mut t = T::new();
    let a = write_mode(&mut t);
    let bpm = |t: &T| t.app.engine.session().tempo.tempos()[0].bpm;
    let tempo = bpm(&t);
    let before = t.undo_len();
    t.key("Space");
    ramp(&mut t, a, 5);
    let (x, y) = mid(t.app.arrange.layout.transport["tempo"]);
    t.input("ui.drag", json!({"x": x, "y": y, "to_x": x, "to_y": y - 30.0, "steps": 10}));
    let dragged = bpm(&t);
    assert!(dragged > tempo);
    ramp(&mut t, a, 5);
    t.key("Space");
    t.frames(3);
    let h = t.app.engine.undo_history();
    assert_eq!(h.len(), before + 2, "the tempo, then the pass: {h:?}");
    undo(&mut t);
    assert!(t.points(a, &AutoParam::Volume).is_empty(), "one Undo removes the whole pass");
    assert_eq!(bpm(&t), dragged, "and leaves the tempo");
    undo(&mut t);
    assert_eq!(bpm(&t), tempo);
}
