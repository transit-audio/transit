//! A drag that would land on a locked clip shows the refusal before release (#819): every ghost is
//! hatched (the design language's "cannot take input" pattern) and the layout carries the notice;
//! a drop made anyway changes nothing and the status line says why. Read through
//! `Layout::drag_ghosts` and `Layout::drag_refused`, not pixels.

use crate::tests::*;

/// Clip A at bar 0 (the rig's) and a time-locked clip B at bar 1, both on track 1.
fn locked_b(r: &mut CopyRig) -> ClipId {
    let bar = 4 * r.beat;
    let c = r.app.run("midi.new_clip", json!({"tracks": [r.t.0], "start": bar, "end": 2 * bar})).unwrap();
    let b = ClipId(c["clip"].as_u64().unwrap());
    r.app.run("clip.time_lock", json!({"clips": [b.0]})).unwrap();
    r.app.run("edit.select_none", json!({})).unwrap();
    frames(&mut r.app, &r.ctx, 3, &mut r.time);
    b
}

fn notice(r: &CopyRig) -> String {
    let name = r.app.engine.session().track(r.t).unwrap().name.clone();
    format!("{name} has a locked clip where this would land")
}

#[test]
fn a_move_onto_a_locked_clip_is_hatched_before_release_and_refused_on_it() {
    let mut r = copy_rig();
    let b = locked_b(&mut r);
    let before = spans(&r.app, r.t);
    let bar_px = 4.0 * r.px_per_beat;
    let onto = (r.grab.0 + bar_px, r.grab.1);
    hold_drag(&mut r.app, &r.ctx, &mut r.time, r.grab, onto, egui::Modifiers::NONE);
    let layout = r.app.arrange.layout.clone();
    assert_eq!(layout.drag_refused.as_deref(), Some(notice(&r).as_str()));
    assert!(!layout.drag_ghosts.is_empty() && layout.drag_ghosts.iter().all(|g| g.hatch.is_some()), "{:?}", layout.drag_ghosts);
    let b = layout.clips.iter().find(|c| c.id == b.0).unwrap().rect;
    assert_eq!(layout.drag_blocker.as_ref().map(|h| h.rect), Some(b), "the locked clip in the way is hatched");
    release_at(&mut r.app, &r.ctx, &mut r.time, onto, egui::Modifiers::NONE);
    assert_eq!(spans(&r.app, r.t), before, "nothing moved");
    assert_eq!(r.app.status.last_text(), notice(&r));
    assert!(r.app.arrange.layout.drag_refused.is_none(), "the notice goes with the drag");
}

#[test]
fn a_move_clear_of_the_locked_clip_is_not_hatched_and_lands() {
    let mut r = copy_rig();
    let _b = locked_b(&mut r);
    let past = (r.grab.0 + 8.0 * r.px_per_beat, r.grab.1);
    hold_drag(&mut r.app, &r.ctx, &mut r.time, r.grab, past, egui::Modifiers::NONE);
    assert!(r.app.arrange.layout.drag_refused.is_none());
    assert!(r.app.arrange.layout.drag_blocker.is_none());
    assert!(r.app.arrange.layout.drag_ghosts.iter().all(|g| g.hatch.is_none()));
    release_at(&mut r.app, &r.ctx, &mut r.time, past, egui::Modifiers::NONE);
    assert_eq!(spans(&r.app, r.t), vec![(4 * r.beat, 8 * r.beat), (8 * r.beat, 12 * r.beat)], "B stays, A lands after it");
}

#[test]
fn a_copy_onto_a_locked_clip_is_hatched_and_refused() {
    let mut r = copy_rig();
    let _b = locked_b(&mut r);
    let before = spans(&r.app, r.t);
    let onto = (r.grab.0 + 4.0 * r.px_per_beat, r.grab.1);
    hold_drag(&mut r.app, &r.ctx, &mut r.time, r.grab, onto, egui::Modifiers::ALT);
    assert_eq!(r.app.arrange.layout.drag_refused.as_deref(), Some(notice(&r).as_str()));
    assert!(r.app.arrange.layout.drag_ghosts.iter().all(|g| g.hatch.is_some()));
    release_at(&mut r.app, &r.ctx, &mut r.time, onto, egui::Modifiers::ALT);
    assert_eq!(spans(&r.app, r.t), before, "no copy");
    assert_eq!(r.app.status.last_text(), notice(&r));
}

/// Delete and Cut of a selection that holds an edit-locked clip (#819): the others go, the locked
/// clip stays, and the status line says what was kept. A time-locked clip is deleted with them.
#[test]
fn delete_and_cut_of_a_selection_keep_an_edit_locked_clip_and_say_so() {
    for cut in [false, true] {
        let mut r = copy_rig();
        let a = ClipId(clips_on(&r.app, r.t)[0].0);
        let bar = 4 * r.beat;
        let c = r.app.run("midi.new_clip", json!({"tracks": [r.t.0], "start": bar, "end": 2 * bar})).unwrap();
        let b = ClipId(c["clip"].as_u64().unwrap());
        r.app.run("clip.edit_lock", json!({"clips": [b.0]})).unwrap();
        r.app.run("edit.select", json!({"clips": [a.0, b.0]})).unwrap();
        frames(&mut r.app, &r.ctx, 2, &mut r.time);
        let verb = if cut { r.app.copy_selected(true) } else { r.app.delete_selected() };
        verb.unwrap();
        assert_eq!(spans(&r.app, r.t), vec![(bar, 2 * bar)], "only the edit-locked clip is left");
        let name = r.app.engine.session().track(r.t).unwrap().name.clone();
        let word = if cut { "cut" } else { "delete" };
        assert_eq!(r.app.status.last_text(), format!("Kept 1 edit-locked clip on {name}: unlock it to {word} it"));
    }
    // A time-locked clip in the selection is deleted like the others.
    let mut r = copy_rig();
    let a = ClipId(clips_on(&r.app, r.t)[0].0);
    r.app.run("clip.time_lock", json!({"clips": [a.0]})).unwrap();
    r.app.run("edit.select", json!({"clips": [a.0]})).unwrap();
    r.app.delete_selected().unwrap();
    assert!(spans(&r.app, r.t).is_empty());
}
