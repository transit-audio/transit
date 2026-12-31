#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Track presets and the Master's mute (#944): a preset neither sets nor clears what a Master
//! stores, and a preset saved from a Master carries no mute to a track.
use super::*;
use transit_model::{ChannelFormat, Session, TrackKind};

/// Kick and Snare (audio) and a Master, in an engine, and a scratch folder for preset files.
fn rig() -> (Engine, [TrackId; 3], transit_test_support::TestDir) {
    let mut s = Session::default();
    let kick = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Kick"));
    let snare = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Snare"));
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Mix Bus"));
    (Engine::new(s), [kick, snare, master], transit_test_support::TestDir::created("master-mute-preset"))
}

fn stored_mute(e: &Engine, t: TrackId) -> bool {
    e.session().track(t).unwrap().mixer.mute
}

/// Stores a mute on the Master as an earlier build could.
fn store_mute(e: &mut Engine, master: TrackId, mute: bool) {
    let mut s = e.session().clone();
    s.track_mut(master).unwrap().mixer.mute = mute;
    e.replace_session(s);
}

/// Saves `from` as a preset at -6 dB and returns the file.
fn saved(e: &mut Engine, dir: &transit_test_support::TestDir, from: TrackId) -> Value {
    e.execute("mix.volume", &json!({"tracks": [from.0], "db": -6.0})).unwrap();
    e.execute("track.save_preset", &json!({"track": from.0, "path": dir.join("Preset").to_string_lossy()})).unwrap()["path"].clone()
}

#[test]
fn a_muted_tracks_preset_on_the_master_leaves_its_stored_mute_and_says_why() {
    for stored in [false, true] {
        let (mut e, [kick, snare, master], dir) = rig();
        e.execute("mix.mute", &json!({"tracks": [kick.0], "value": true})).unwrap();
        let path = saved(&mut e, &dir, kick);
        store_mute(&mut e, master, stored);
        let r = e.execute("track.load_preset", &json!({"tracks": [snare.0, master.0], "path": path})).unwrap();
        assert_eq!(stored_mute(&e, master), stored, "stored {stored}: {r}");
        assert_eq!(r["notice"].as_str(), Some(NO_MASTER_MUTE), "stored {stored}: {r}");
        // The rest of the preset is on the Master, and the track beside it takes the mute.
        assert_eq!(e.session().track(master).unwrap().mixer.volume_db, -6.0, "stored {stored}");
        assert!(stored_mute(&e, snare), "stored {stored}");
    }
}

#[test]
fn an_unmuted_tracks_preset_on_the_master_leaves_its_stored_mute_and_gives_no_notice() {
    for stored in [false, true] {
        let (mut e, [kick, _, master], dir) = rig();
        let path = saved(&mut e, &dir, kick);
        store_mute(&mut e, master, stored);
        let r = e.execute("track.load_preset", &json!({"tracks": [master.0], "path": path})).unwrap();
        assert_eq!(stored_mute(&e, master), stored, "stored {stored}: {r}");
        assert!(r.get("notice").is_none(), "stored {stored}: {r}");
        assert_eq!(e.session().track(master).unwrap().mixer.volume_db, -6.0, "stored {stored}");
    }
}

#[test]
fn a_preset_saved_from_a_master_with_a_stored_mute_does_not_mute_a_track() {
    let (mut e, [kick, _, master], dir) = rig();
    store_mute(&mut e, master, true);
    let path = saved(&mut e, &dir, master);
    assert!(stored_mute(&e, master), "the save leaves the Master as it was");
    let text = std::fs::read_to_string(path.as_str().unwrap()).unwrap();
    let file: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(file["mixer"]["mute"], json!(false), "the file says not muted");
    let r = e.execute("track.load_preset", &json!({"tracks": [kick.0], "path": path})).unwrap();
    assert!(!stored_mute(&e, kick), "{r}");
    assert!(r.get("notice").is_none(), "{r}");
    assert_eq!(e.session().track(kick).unwrap().mixer.volume_db, -6.0, "the rest of the preset is on the track");
}

#[test]
fn a_muted_tracks_preset_still_mutes_a_track() {
    let (mut e, [kick, snare, _], dir) = rig();
    e.execute("mix.mute", &json!({"tracks": [kick.0], "value": true})).unwrap();
    let path = saved(&mut e, &dir, kick);
    let r = e.execute("track.load_preset", &json!({"tracks": [snare.0], "path": path})).unwrap();
    assert!(stored_mute(&e, snare));
    assert!(r.get("notice").is_none(), "{r}");
}
