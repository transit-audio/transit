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

/// A gesture beside a held one (#847): its steps are one undo step below the held gesture's, with
/// the held gesture's steps between them; after `end_beside` the same key is a new step. One begun
/// before the held gesture's first step goes on below it.
#[test]
fn a_gesture_beside_a_held_one_is_one_step_below_it() {
    for before_the_first in [false, true] {
        let mut e = Engine::default();
        let mut add = || e.session_mut().add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, None);
        let (a, b) = (add(), add());
        let db = |e: &Engine, t: TrackId| e.session().track(t).unwrap().mixer.volume_db;
        // The held gesture's own change is A's volume.
        let revert = |now: &Session, _: &Session, before: &Session| {
            let mut s = now.clone();
            s.track_mut(a).unwrap().mixer.volume_db = before.track(a).unwrap().mixer.volume_db;
            s
        };
        e.hold_merge(Some("pass"));
        if before_the_first {
            let r = e.execute_merged_beside("mix.volume", &json!({"track": b.0, "db": -0.5}), "fader:b", revert).unwrap();
            assert!(!r.1, "no held step to go below yet");
        }
        for i in 1..=3 {
            e.execute_merged("mix.volume", &json!({"track": a.0, "db": -f64::from(i)}), "any").unwrap();
            let r = e.execute_merged_beside("mix.volume", &json!({"track": b.0, "db": -10.0 - f64::from(i)}), "fader:b", revert).unwrap();
            assert!(r.1);
        }
        assert_eq!(e.undo_history().len(), 2, "{before_the_first}: {:?}", e.undo_history());
        e.end_beside();
        e.execute_merged_beside("mix.volume", &json!({"track": b.0, "db": -20.0}), "fader:b", revert).unwrap();
        e.execute_merged("mix.volume", &json!({"track": a.0, "db": -4.0}), "any").unwrap();
        assert!(e.label_held("Pass"));
        assert_eq!((e.undo_history().len(), e.undo_label()), (3, Some("Pass")));
        for want in [(0.0, -20.0), (0.0, -13.0), (0.0, 0.0)] {
            assert!(e.undo());
            assert_eq!((db(&e, a), db(&e, b)), want, "{before_the_first}");
        }
        while e.redo() {}
        assert_eq!((db(&e, a), db(&e, b)), (-4.0, -20.0), "{before_the_first}");
    }
}
