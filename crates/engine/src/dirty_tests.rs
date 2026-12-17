//! The engine's dirty-state tests (moved from lib.rs).
use super::*;

#[test]
fn selecting_locating_and_zooming_leave_the_session_clean() {
    let mut e = crate::demo::demo_engine();
    for (id, p) in [
        ("edit.select", json!({"tracks": ["Kick"], "start": 0, "end": 48_000})),
        ("edit.select_none", json!({})),
        ("transport.locate", json!({"at": 96_000})),
        ("view.zoom_in", json!({})),
        ("view.scroll", json!({"to": 48_000})),
    ] {
        e.execute(id, &p).unwrap();
        assert!(!e.is_dirty(), "{id}");
    }
    e.execute("mix.mute", &json!({"track": "Kick"})).unwrap();
    assert!(e.is_dirty());
    e.undo();
    assert!(!e.is_dirty());
}

/// #188: holding a control is runtime state. No undo step, not dirty, no journal entry, a
/// running gesture goes on, and undo keeps what is held now.
#[test]
fn a_held_control_is_runtime_state() {
    use transit_model::AutoParam;
    let mut e = crate::demo::demo_engine();
    let t = e.session().tracks[0].id;
    e.execute_merged("mix.volume", &json!({"tracks": [t.0], "db": -3.0}), "fader").unwrap();
    let (undo, journal, rev) = (e.undo_history().len(), e.journal.len(), e.revision);
    let before = e.session_arc();
    e.set_touched(&[(t, vec![AutoParam::Volume])]);
    assert!(!Arc::ptr_eq(&before, &e.session_arc()), "a new document pointer, so the next publish carries it");
    assert_eq!(e.session().track(t).unwrap().mixer.touched, vec![AutoParam::Volume]);
    assert_eq!((e.undo_history().len(), e.journal.len(), e.revision), (undo, journal, rev));
    e.execute_merged("mix.volume", &json!({"tracks": [t.0], "db": -4.0}), "fader").unwrap();
    assert_eq!(e.undo_history().len(), undo, "the drag is still one step");
    e.mark_clean();
    e.set_touched(&[(t, Vec::new())]);
    assert!(!e.is_dirty(), "holding is not an edit");
    e.set_touched(&[(t, vec![AutoParam::Volume])]);
    e.undo();
    assert_eq!(e.session().track(t).unwrap().mixer.touched, vec![AutoParam::Volume], "undo keeps what is held now");
    let same = e.session_arc();
    e.set_touched(&[(t, vec![AutoParam::Volume])]);
    assert!(Arc::ptr_eq(&same, &e.session_arc()), "no change, no copy");
}

/// ADR 0058 P.8: the lanes a write pass step names, and its number, are runtime state like a
/// held control: no undo step, not dirty, no new revision, a new document pointer for the next
/// publish, undo keeps them, every track not named names none, and the same names give no copy.
#[test]
fn the_lanes_a_write_pass_names_are_runtime_state() {
    use transit_model::AutoParam;
    let mut e = crate::demo::demo_engine();
    let (a, b) = (e.session().tracks[0].id, e.session().tracks[1].id);
    e.execute_merged("mix.volume", &json!({"tracks": [a.0], "db": -3.0}), "fader").unwrap();
    e.mark_clean();
    let (undo, journal, rev) = (e.undo_history().len(), e.journal.len(), e.revision);
    let before = e.session_arc();
    e.set_writing(7, &[(a, vec![AutoParam::Volume, AutoParam::Mute])]);
    assert!(!Arc::ptr_eq(&before, &e.session_arc()), "a new document pointer, so the next publish carries it");
    assert_eq!(e.session().write_serial, 7);
    assert_eq!(e.session().track(a).unwrap().mixer.writing, vec![AutoParam::Volume, AutoParam::Mute]);
    assert_eq!((e.undo_history().len(), e.journal.len(), e.revision), (undo, journal, rev));
    assert!(!e.is_dirty(), "naming lanes is not an edit");
    e.set_writing(8, &[(b, vec![AutoParam::Volume])]);
    assert!(e.session().track(a).unwrap().mixer.writing.is_empty(), "a track not named names none");
    e.undo();
    assert_eq!(e.session().write_serial, 8, "undo keeps the step number");
    assert_eq!(e.session().track(b).unwrap().mixer.writing, vec![AutoParam::Volume], "undo keeps the named lanes");
    let same = e.session_arc();
    e.set_writing(8, &[(b, vec![AutoParam::Volume])]);
    assert!(Arc::ptr_eq(&same, &e.session_arc()), "no change, no copy");
    let saved = serde_json::to_value(e.session()).unwrap().to_string();
    assert!(!saved.contains("write_serial") && !saved.contains("\"writing\""), "never saved");
}

/// A relative grab (`Mixer::grab`) and a write pass's floor (`Session::write_floor`) are
/// runtime state like the named lanes (review of the A1/H2 integration, B2): undo and redo keep
/// the current ones. A grab begun before a drag's first edit is in that edit's stored
/// document; undoing the drag after the grab ended must not bring the grab back (a later
/// absolute move would take its displacement), and undoing during a pass must not bring back
/// another pass's floor (the mix would flag every report).
/// Negative control: `keep_runtime_state` not carrying them (undo restores the stored grab and
/// floor).
#[test]
fn undo_and_redo_keep_the_current_grab_and_write_floor() {
    let mut e = crate::demo::demo_engine();
    let a = e.session().tracks[0].id;
    e.set_write_floor(0);
    e.set_grab(a, Some(transit_model::Grab { id: 3, shown_db: -10.0 }));
    e.execute_merged("mix.volume", &json!({"tracks": [a.0], "db": -9.0}), "fader").unwrap();
    e.end_merge();
    e.set_grab(a, None);
    e.set_write_floor(7_000);
    e.undo();
    assert_eq!(e.session().track(a).unwrap().mixer.grab, None, "undo keeps the grab ended");
    assert_eq!(e.session().write_floor, 7_000, "undo keeps the pass's floor");
    e.set_grab(a, Some(transit_model::Grab { id: 4, shown_db: -2.0 }));
    e.set_write_floor(9_000);
    e.redo();
    assert_eq!(e.session().track(a).unwrap().mixer.grab, Some(transit_model::Grab { id: 4, shown_db: -2.0 }), "redo keeps the current grab");
    assert_eq!(e.session().write_floor, 9_000, "redo keeps the current floor");
}
