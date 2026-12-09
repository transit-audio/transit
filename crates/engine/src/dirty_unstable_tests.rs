//! A hosted device marked unstable: its state bytes changing is no modification, anything else
//! about the session still is, and a new session forgets the mark.

use super::*;

/// A demo engine whose first track hosts a third-party insert with stored state, saved.
fn hosted() -> (Engine, TrackId, u64) {
    let mut e = crate::demo::demo_engine();
    let t = e.session().tracks[0].id;
    let mut ins = transit_model::Insert::new("vst3:0000000000000000000000000000ABCD");
    ins.state = Some(transit_model::b64::encode(b"read 1"));
    let uid = ins.uid.get();
    e.session_mut().track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    e.mark_clean();
    (e, t, uid)
}

fn store(e: &mut Engine, t: TrackId, bytes: &[u8]) {
    e.execute("mix.insert_state", &json!({"track": t.0, "slot": 0, "state": transit_model::b64::encode(bytes)})).unwrap();
}

#[test]
fn new_state_bytes_of_an_unstable_device_are_no_modification() {
    let (mut e, t, uid) = hosted();
    store(&mut e, t, b"read 2");
    assert!(e.is_dirty(), "a stable device's new state is a modification");
    e.mark_state_unstable(uid);
    assert!(e.state_unstable(uid));
    assert!(!e.is_dirty(), "the same revision asked again: an unstable device's bytes do not count");
    store(&mut e, t, b"read 3");
    assert!(!e.is_dirty(), "nor do its next bytes");
    let stored = e.session().track(t).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes();
    assert_eq!(stored.as_deref(), Some(&b"read 3"[..]), "the bytes are still stored");
}

#[test]
fn an_unstable_device_leaves_every_other_change_counted() {
    let (mut e, t, uid) = hosted();
    e.mark_state_unstable(uid);
    e.execute("mix.mute", &json!({"track": t.0})).unwrap();
    assert!(e.is_dirty(), "an edit is a modification");
    e.undo();
    assert!(!e.is_dirty());
    // What the host stores for a hosted parameter edit (`mix.insert_param` checks the plug-in).
    e.session_mut().track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().params.insert("gain".into(), -3.0);
    assert!(e.is_dirty(), "the device's parameter edit is a modification");
    e.mark_clean();
    e.mark_plugin_state_changed();
    assert!(e.is_dirty(), "its own notice is a modification");
}

#[test]
fn a_new_session_forgets_unstable_devices() {
    let (mut e, _, uid) = hosted();
    e.mark_state_unstable(uid);
    e.replace_session(transit_model::Session::default());
    assert!(!e.state_unstable(uid));
}
