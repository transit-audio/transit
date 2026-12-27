#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;
use transit_audio_io::{AudioBuffer, FileFormat};
use transit_model::{AutoParam, AutomationLane, ChannelFormat, Clip, Group, GroupId, Session, TrackKind};
use transit_time::Range;

/// Kick and Snare (audio) and a Master, in an engine.
fn rig() -> (Engine, [TrackId; 3]) {
    let mut s = Session::default();
    let kick = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Kick"));
    let snare = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Snare"));
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Mix Bus"));
    (Engine::new(s), [kick, snare, master])
}

fn mute_of(e: &Engine, t: TrackId) -> bool {
    e.session().track(t).unwrap().mixer.mute
}

/// A Mute lane that holds the mute on from the session start.
fn mute_lane() -> AutomationLane {
    let mut lane = AutomationLane::new(AutoParam::Mute);
    lane.set_point(0, 1.0);
    lane
}

/// Stores on `t` what an earlier build could: the mute on, and a Mute lane holding it on.
fn store_mute(s: &mut Session, t: TrackId) {
    let tr = s.track_mut(t).unwrap();
    tr.mixer.mute = true;
    tr.automation.push(mute_lane());
}

#[test]
fn mute_over_a_selection_of_the_master_and_two_tracks_mutes_the_two_and_skips_the_master() {
    let (mut e, [kick, snare, master]) = rig();
    e.session_mut().edit.selected_tracks = vec![kick, snare, master];
    // With no tracks named the command acts on the selection.
    let r = e.execute("mix.mute", &json!({})).unwrap();
    assert_eq!((mute_of(&e, kick), mute_of(&e, snare), mute_of(&e, master)), (true, true, false), "{r}");
    assert_eq!((r["value"].as_bool(), r["notice"].as_str()), (Some(true), Some(NO_MASTER_MUTE)));
    // The second press: the two tracks are all muted, so it unmutes them. The Master, which is
    // not muted, does not make the press a mute again.
    let r = e.execute("mix.mute", &json!({})).unwrap();
    assert_eq!((mute_of(&e, kick), mute_of(&e, snare), mute_of(&e, master)), (false, false, false), "{r}");
    assert_eq!(r["value"].as_bool(), Some(false));
    // A press without a Master among the tracks replies as it always did.
    let r = e.execute("mix.mute", &json!({"tracks": [kick.0, snare.0]})).unwrap();
    assert_eq!(r, json!({"value": true}));
}

#[test]
fn a_press_on_the_master_alone_changes_nothing_and_is_no_undo_step() {
    let (mut e, [kick, _, master]) = rig();
    let undo = e.undo_pushes();
    let before = e.session().clone();
    for p in [json!({"tracks": [master.0]}), json!({"tracks": [master.0], "value": true}), json!({"track": master.0, "value": false})] {
        let r = e.execute("mix.mute", &p).unwrap();
        assert_eq!(r, json!({"value": null, "notice": NO_MASTER_MUTE}), "{p}");
    }
    assert_eq!(*e.session(), before, "the session is as it was");
    assert_eq!(e.undo_pushes(), undo, "no undo step");
    // Control: the same press on a track is a change and an undo step.
    e.execute("mix.mute", &json!({"tracks": [kick.0], "value": true})).unwrap();
    assert!(mute_of(&e, kick));
    assert_eq!(e.undo_pushes(), undo + 1);
}

#[test]
fn a_mute_stored_on_the_master_is_not_read_or_written_by_a_press_or_by_clear_all_mutes() {
    let (mut e, [kick, snare, master]) = rig();
    store_mute(e.session_mut(), master);
    let stored = e.session().track(master).unwrap().clone();
    e.session_mut().edit.selected_tracks = vec![kick, snare, master];
    // The stored mute does not decide the press: the two tracks are not muted, so it mutes them.
    e.execute("mix.mute", &json!({})).unwrap();
    assert_eq!((mute_of(&e, kick), mute_of(&e, snare)), (true, true));
    // All of the tracks that have a mute are muted: the press unmutes them.
    let r = e.execute("mix.mute", &json!({})).unwrap();
    assert_eq!((r["value"].as_bool(), mute_of(&e, kick), mute_of(&e, snare)), (Some(false), false, false));
    e.execute("mix.mute", &json!({"tracks": [master.0], "value": false})).unwrap();
    e.execute("mix.mute", &json!({"tracks": [kick.0], "value": true})).unwrap();
    e.execute("mix.clear_mutes", &json!({})).unwrap();
    assert!(!mute_of(&e, kick), "Clear All Mutes clears a track's mute as before");
    assert_eq!(*e.session().track(master).unwrap(), stored, "the Master is as the file had it");
}

#[test]
fn an_edit_group_that_shares_mute_does_not_carry_the_press_to_the_master() {
    let (mut e, [kick, snare, master]) = rig();
    let s = e.session_mut();
    let id = GroupId(s.alloc());
    s.groups.push(Group {
        id,
        name: "All".into(),
        letter: 'a',
        members: vec![kick, snare, master],
        edit: true,
        mix: true,
        active: true,
        color: [0, 0, 0],
        attributes: vec!["mute".into()],
    });
    e.execute("mix.mute", &json!({"tracks": [kick.0], "value": true})).unwrap();
    assert_eq!((mute_of(&e, kick), mute_of(&e, snare), mute_of(&e, master)), (true, true, false));
}

/// A stereo audio track playing `level` for `len` samples into the main mix.
fn dc(s: &mut Session, name: &str, level: f32, len: usize) -> TrackId {
    let src = crate::io::add_source(s, name, AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; len]; 2] }, None, FileFormat::Wav);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some(name));
    let clip = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, name, src, 0, 0, len as i64));
    t
}

/// Nothing audible depends on what a session stores as its Master's mute: the render with the
/// mute on and a Mute lane holding it on is the render without them, bit for bit.
#[test]
fn a_session_with_a_stored_master_mute_renders_as_one_without_it() {
    const LEN: usize = 4800;
    let mut plain = Session::default();
    let tone = dc(&mut plain, "Tone", 0.5, LEN);
    let master = plain.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Mix Bus"));
    plain.track_mut(master).unwrap().mixer.volume_db = -6.0;
    let render = |s: &Session| transit_mix::render_range(s, Range::new(0, LEN as i64), 512);
    let want = render(&plain);
    assert!(want[0][2000].abs() > 0.1, "the session is audible: {}", want[0][2000]);
    let mut stored = plain.clone();
    store_mute(&mut stored, master);
    let got = render(&stored);
    assert_eq!(got.len(), want.len());
    for (c, (g, w)) in got.iter().zip(&want).enumerate() {
        let differs = g.iter().zip(w).position(|(p, q)| p.to_bits() != q.to_bits());
        assert_eq!(differs, None, "channel {c}: got {:?}, want {:?}", differs.map(|n| g[n]), differs.map(|n| w[n]));
    }
    // Control: the same stored state on the track silences it, so the comparison can tell.
    let mut muted = plain.clone();
    store_mute(&mut muted, tone);
    assert_eq!(render(&muted)[0][2000], 0.0, "a track's mute is heard");
}

/// The master track of a saved session, as the file holds it.
fn master_in(file: &std::path::Path) -> Value {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let tracks = v["tracks"].as_array().expect("the session's tracks");
    tracks.iter().find(|t| t["name"] == json!("Mix Bus")).expect("a master track").clone()
}

/// A session file whose Master holds a mute and a Mute lane loads with both kept, and saving it
/// writes the Master back field for field, also after the commands that set and clear mutes ran.
#[test]
fn a_stored_master_mute_and_mute_lane_survive_open_and_save_unchanged() {
    let dir = transit_test_support::TestDir::created("master-mute-944");
    let mut s = Session::default();
    let kick = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Kick"));
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Mix Bus"));
    store_mute(&mut s, master);
    let first = dir.join("Stored.transit");
    std::fs::write(&first, s.to_json().unwrap()).unwrap();
    let stored = master_in(&first);
    assert_eq!(stored["mixer"]["mute"], json!(true), "the file holds the mute: {stored}");
    assert_eq!(stored["automation"].as_array().map(Vec::len), Some(1), "and the lane: {stored}");

    let mut e = Engine::new(Session::default());
    e.execute("session.open", &json!({"path": first.to_string_lossy()})).unwrap();
    let t = e.session().track(master).unwrap();
    assert!(t.mixer.mute && t.automation == [mute_lane()], "loading keeps both");
    assert!(!t.muted(), "and the Master does not count as muted");
    let second = dir.join("Saved.transit");
    e.execute("session.save_as", &json!({"path": second.to_string_lossy()})).unwrap();
    assert_eq!(master_in(&second), stored, "saved as it was read");

    e.session_mut().edit.selected_tracks = vec![kick, master];
    e.execute("mix.mute", &json!({})).unwrap();
    e.execute("mix.mute", &json!({"tracks": [master.0], "value": false})).unwrap();
    e.execute("mix.clear_mutes", &json!({})).unwrap();
    let third = dir.join("Edited.transit");
    e.execute("session.save_as", &json!({"path": third.to_string_lossy()})).unwrap();
    assert_eq!(master_in(&third), stored, "the commands leave the stored fields alone");
}

/// What a track's line of the session text says of its state.
fn state_line(text: &str, name: &str) -> String {
    let block = text.split("TRACK NAME:\t").find(|b| b.lines().next() == Some(name)).unwrap_or_else(|| panic!("{name} is listed: {text}"));
    block.lines().find(|l| l.starts_with("STATE:")).expect("a state line").to_string()
}

#[test]
fn inspect_and_the_session_text_report_no_mute_for_the_master() {
    let (mut e, [kick, _, master]) = rig();
    store_mute(e.session_mut(), master);
    e.session_mut().track_mut(kick).unwrap().mixer.mute = true;
    assert_eq!(crate::inspect::track(&e, master).unwrap()["mute"], json!(false));
    assert_eq!(crate::inspect::track(&e, kick).unwrap()["mute"], json!(true), "a track's mute is reported");
    let text = crate::inspect::session_text(&e);
    assert!(!state_line(&text, "Mix Bus").contains("Muted"), "{text}");
    assert!(state_line(&text, "Kick").contains("Muted"), "{text}");
}
