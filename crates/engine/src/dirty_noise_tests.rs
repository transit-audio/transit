//! The position rule for hosted state noise (`dirty.rs`): bytes learned as varying from two
//! back-to-back reads are no modification; a byte elsewhere, a length change, or a device past the
//! bound is; every other change still counts; the learned positions belong to one device
//! instance and a new session forgets them.

use super::*;

/// State bytes of `len` bytes with fixed-position noise: `noise` at bytes 100, 101 and 500.
fn noisy(len: usize, noise: u8, body: u8) -> Vec<u8> {
    let mut b = vec![body; len];
    for (k, at) in [100, 101, 500].into_iter().enumerate() {
        b[at] = noise.wrapping_add(k as u8 * 85);
    }
    b
}

/// A demo engine whose first track hosts a third-party insert with stored `state`, saved.
fn hosted(state: &[u8]) -> (Engine, TrackId, u64) {
    let mut e = crate::demo::demo_engine();
    let t = e.session().tracks[0].id;
    let mut ins = transit_model::Insert::new("vst3:0000000000000000000000000000ABCD");
    ins.state = Some(transit_model::b64::encode(state));
    let uid = ins.uid.get();
    e.session_mut().track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    e.mark_clean();
    (e, t, uid)
}

fn store(e: &mut Engine, t: TrackId, bytes: &[u8]) {
    e.execute("mix.insert_state", &json!({"track": t.0, "slot": 0, "state": transit_model::b64::encode(bytes)})).unwrap();
}

/// The maintainer's case: a few fixed bytes differ on every read. Learned from one pair, later
/// reads that differ from the saved bytes only there are no modification.
#[test]
fn bytes_at_learned_positions_are_no_modification() {
    let (mut e, t, uid) = hosted(&noisy(1024, 1, 7));
    store(&mut e, t, &noisy(1024, 2, 7));
    assert!(e.is_dirty(), "nothing learned yet: new bytes are a modification");
    e.learn_state_noise(t, uid, &noisy(1024, 2, 7), &noisy(1024, 3, 7));
    assert_eq!(e.state_noise_positions(t, uid), Some(3));
    assert!(!e.is_dirty(), "the same revision asked again: only learned bytes differ");
    for n in 4..10 {
        store(&mut e, t, &noisy(1024, n, 7));
        assert!(!e.is_dirty(), "read {n}");
    }
    let stored = e.session().track(t).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes();
    assert_eq!(stored, Some(noisy(1024, 9, 7)), "the bytes are still stored");
}

/// A real edit in such a plug-in (one byte outside the learned positions) is a modification.
#[test]
fn a_byte_outside_the_learned_positions_is_a_modification() {
    let (mut e, t, uid) = hosted(&noisy(1024, 1, 7));
    e.learn_state_noise(t, uid, &noisy(1024, 2, 7), &noisy(1024, 3, 7));
    let mut edited = noisy(1024, 4, 7);
    edited[0] = 8;
    store(&mut e, t, &edited);
    assert!(e.is_dirty(), "a byte elsewhere changed");
}

/// Review r2 SF1: a real edit that changes the state's length (a preset switch) is a
/// modification; after it is saved, a pair of reads that agree on the new length learns afresh, so
/// the noise is masked again instead of the device staying unmaskable. Back at the old length
/// nothing is masked until it is learned there.
#[test]
fn a_saved_length_change_relearns_the_noise_at_the_new_length() {
    let (mut e, t, uid) = hosted(&noisy(1024, 1, 7));
    e.learn_state_noise(t, uid, &noisy(1024, 2, 7), &noisy(1024, 3, 7));
    store(&mut e, t, &noisy(1500, 4, 9));
    assert!(e.is_dirty(), "the length-changing edit is a modification");
    e.learn_state_noise(t, uid, &noisy(1500, 4, 9), &noisy(1500, 5, 9));
    assert_eq!(e.state_noise_positions(t, uid), Some(3), "learned afresh at the new length");
    e.mark_clean();
    store(&mut e, t, &noisy(1500, 6, 9));
    assert!(!e.is_dirty(), "after the save only learned bytes differ");
    store(&mut e, t, &noisy(1024, 7, 9));
    assert!(e.is_dirty(), "the old length is a change against the saved state");
    // Unmaskable stays unmaskable: a later pair that agrees on a length does not undo it.
    e.learn_state_noise(t, uid, &noisy(1024, 8, 9), &noisy(1023, 9, 9));
    assert!(e.state_noise_unmaskable(t, uid));
    e.learn_state_noise(t, uid, &noisy(1024, 8, 9), &noisy(1024, 9, 9));
    assert!(e.state_noise_unmaskable(t, uid), "relearning starts only from learned positions");
}

/// So is a length change.
#[test]
fn a_length_change_is_a_modification() {
    let (mut e, t, uid) = hosted(&noisy(1024, 1, 7));
    e.learn_state_noise(t, uid, &noisy(1024, 2, 7), &noisy(1024, 3, 7));
    store(&mut e, t, &noisy(1025, 1, 7));
    assert!(e.is_dirty(), "one byte longer");
}

/// The bound: up to one varying byte per hundred is maskable, one more is not, and an unmaskable
/// device's every change counts. So does one whose two reads differ in length.
#[test]
fn a_device_past_the_bound_or_with_a_length_change_is_unmaskable() {
    let pair = |len: usize, n: usize| -> (Vec<u8>, Vec<u8>) { (vec![0; len], (0..len).map(|i| u8::from(i < n)).collect()) };
    let (a, b) = pair(1000, 10);
    let (mut e, t, uid) = hosted(&a);
    e.learn_state_noise(t, uid, &a, &b);
    assert_eq!(e.state_noise_positions(t, uid), Some(10), "10 in 1000 bytes is within the bound");
    store(&mut e, t, &b);
    assert!(!e.is_dirty());
    let (a, b) = pair(1000, 11);
    let (mut e, t, uid) = hosted(&a);
    e.learn_state_noise(t, uid, &a, &b);
    assert!(e.state_noise_unmaskable(t, uid), "11 in 1000 bytes is past it");
    store(&mut e, t, &b);
    assert!(e.is_dirty(), "an unmaskable device's change counts");
    // The absolute bound, in a state large enough for the one-percent bound not to bite.
    let len = (STATE_NOISE_MAX_POSITIONS + 1) * STATE_NOISE_BYTES_PER_POSITION;
    let (a, b) = pair(len, STATE_NOISE_MAX_POSITIONS);
    let (mut e, t, uid) = hosted(&a);
    e.learn_state_noise(t, uid, &a, &b);
    assert_eq!(e.state_noise_positions(t, uid), Some(STATE_NOISE_MAX_POSITIONS), "4096 positions are within it");
    let (_, b) = pair(len, STATE_NOISE_MAX_POSITIONS + 1);
    e.learn_state_noise(t, uid, &a, &b);
    assert!(e.state_noise_unmaskable(t, uid), "4097 positions are past it");
    // Two reads of different lengths.
    let (mut e, t, uid) = hosted(&noisy(1024, 1, 7));
    e.learn_state_noise(t, uid, &noisy(1024, 2, 7), &noisy(1023, 3, 7));
    assert!(e.state_noise_unmaskable(t, uid), "reads of different lengths");
    store(&mut e, t, &noisy(1024, 4, 7));
    assert!(e.is_dirty());
}

/// Reads that agree teach nothing: an unreported change stays a modification (#574).
#[test]
fn reads_that_agree_teach_nothing() {
    let (mut e, t, uid) = hosted(&noisy(1024, 1, 7));
    e.learn_state_noise(t, uid, &noisy(1024, 2, 7), &noisy(1024, 2, 7));
    assert_eq!(e.state_noise_positions(t, uid), None);
    store(&mut e, t, &noisy(1024, 2, 7));
    assert!(e.is_dirty());
}

/// With learned noise, every other change of the session still counts.
#[test]
fn learned_noise_leaves_every_other_change_counted() {
    let (mut e, t, uid) = hosted(&noisy(1024, 1, 7));
    e.learn_state_noise(t, uid, &noisy(1024, 2, 7), &noisy(1024, 3, 7));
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

/// A new session forgets what was learned.
#[test]
fn a_new_session_forgets_learned_noise() {
    let (mut e, t, uid) = hosted(&noisy(1024, 1, 7));
    e.learn_state_noise(t, uid, &noisy(1024, 2, 7), &noisy(1024, 3, 7));
    e.replace_session(transit_model::Session::default());
    assert_eq!(e.state_noise_positions(t, uid), None);
}

/// A duplicated track's copy keeps the original's insert uid but not its learned noise: the
/// copy's noise is a modification until it is learned for the copy, and the original's state is
/// compared with its own saved state, not the copy's.
#[test]
fn a_duplicated_tracks_copy_does_not_share_learned_noise() {
    let (mut e, t, uid) = hosted(&noisy(1024, 1, 7));
    e.learn_state_noise(t, uid, &noisy(1024, 2, 7), &noisy(1024, 3, 7));
    let r = e.execute("track.duplicate", &json!({"track": t.0})).unwrap();
    let copy = TrackId(r["tracks"][0].as_u64().unwrap());
    let copy_uid = e.session().track(copy).unwrap().mixer.inserts[0].as_ref().unwrap().uid.get();
    assert_eq!(copy_uid, uid, "the copy's insert has the same uid (unique per track)");
    // The copy's saved state differs from the original's.
    store(&mut e, copy, &noisy(1024, 1, 9));
    e.mark_clean();
    assert_eq!(e.state_noise_positions(copy, uid), None, "nothing learned for the copy");
    store(&mut e, copy, &noisy(1024, 5, 9));
    assert!(e.is_dirty(), "the copy's noise is not masked by the original's learning");
    store(&mut e, copy, &noisy(1024, 1, 9));
    assert!(!e.is_dirty(), "back to the copy's saved bytes");
    store(&mut e, t, &noisy(1024, 6, 7));
    assert!(!e.is_dirty(), "the original's noise against its own saved bytes, not the copy's");
}
