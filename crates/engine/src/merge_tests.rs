//! The engine's merged-gesture tests (moved from lib.rs).
use super::*;

#[test]
fn merged_gesture_is_one_undo_step() {
    let mut e = Engine::default();
    let t = e.session_mut().add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, None);
    for db in [-1.0, -2.0, -3.0, -4.0] {
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": db}), "fader").unwrap();
    }
    e.end_merge();
    assert_eq!(e.undo_history().len(), 1);
    e.undo();
    assert_eq!(e.session().track(t).unwrap().mixer.volume_db, 0.0);
}

#[test]
fn squash_undo_folds_the_last_steps_into_one_labeled_step() {
    let mut e = Engine::default();
    let t = e.session_mut().add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, None);
    e.execute("mix.pan", &json!({"track": t.0, "pan": 0.5})).unwrap();
    for db in [-1.0, -2.0, -3.0] {
        e.execute("mix.volume", &json!({"track": t.0, "db": db})).unwrap();
    }
    assert_eq!(e.undo_history().len(), 4);
    e.execute("edit.squash_undo", &json!({"n": 3, "label": "Take"})).unwrap();
    assert_eq!((e.undo_history().len(), e.undo_label()), (2, Some("Take")));
    assert_eq!(e.journal.last().map(|j| j.0.as_str()), Some("edit.squash_undo"));
    e.undo();
    let m = &e.session().track(t).unwrap().mixer;
    assert_eq!((m.volume_db, m.pan.clone()), (0.0, vec![0.5]));
    assert!(e.redo_label() == Some("Take"));
    e.redo();
    assert_eq!(e.session().track(t).unwrap().mixer.volume_db, -3.0);
    e.undo();
    e.execute("mix.pan", &json!({"track": t.0, "pan": 0.1})).unwrap();
    assert!(!e.can_redo(), "squashing or editing clears redo");
}

#[test]
fn squash_undo_clears_redo_and_rejects_bad_counts() {
    let mut e = Engine::default();
    let t = e.session_mut().add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, None);
    assert!(e.squash_undo(1, "x").is_err());
    e.execute("mix.volume", &json!({"track": t.0, "db": -1.0})).unwrap();
    e.execute("mix.volume", &json!({"track": t.0, "db": -2.0})).unwrap();
    e.undo();
    assert!(e.can_redo());
    assert!(e.squash_undo(0, "x").is_err());
    assert!(e.squash_undo(2, "x").is_err());
    assert!(e.execute("edit.squash_undo", &json!({"n": 9, "label": "x"})).is_err());
    assert!(e.can_redo(), "a rejected squash changes nothing");
    e.squash_undo(1, "Solo").unwrap();
    assert_eq!((e.undo_label(), e.can_redo()), (Some("Solo"), false));
}

#[test]
fn a_held_merge_joins_other_gestures_into_its_step() {
    let mut e = Engine::default();
    let t = e.session_mut().add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, None);
    e.hold_merge(Some("pass"));
    for db in [-1.0, -2.0, -3.0] {
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": db}), "fader").unwrap();
        e.execute_merged("mix.pan", &json!({"track": t.0, "pan": db / 4.0}), "pan").unwrap();
    }
    assert_eq!(e.undo_history().len(), 1);
    e.hold_merge(None);
    e.execute_merged("mix.volume", &json!({"track": t.0, "db": -6.0}), "fader").unwrap();
    assert_eq!(e.undo_history().len(), 2);
}

#[test]
fn only_a_change_to_the_document_ends_a_gesture() {
    let mut e = Engine::default();
    let t = e.session_mut().add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, None);
    e.execute_merged("mix.volume", &json!({"track": t.0, "db": -1.0}), "fader").unwrap();
    e.execute("transport.stop", &json!({})).unwrap();
    e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "fader").unwrap();
    assert_eq!(e.undo_history().len(), 1);
    e.execute("mix.mute", &json!({"track": t.0})).unwrap();
    e.execute_merged("mix.volume", &json!({"track": t.0, "db": -3.0}), "fader").unwrap();
    assert_eq!(e.undo_history().len(), 3);
}
