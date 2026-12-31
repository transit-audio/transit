#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The commands that write automation or map a controller refuse the Master's mute (#944).
use super::*;
use transit_model::{AutomationLane, ChannelFormat, Control, ControlTarget, Mapping, MidiSource, Session, SourceKind, Strip, TrackKind};

/// Kick and Snare (audio) and a Master, in an engine.
fn rig() -> (Engine, [TrackId; 3]) {
    let mut s = Session::default();
    let kick = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Kick"));
    let snare = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Snare"));
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Mix Bus"));
    (Engine::new(s), [kick, snare, master])
}

fn lane(e: &Engine, t: TrackId, param: &AutoParam) -> Option<AutomationLane> {
    e.session().track(t).unwrap().lane(param).cloned()
}

fn points(e: &Engine, t: TrackId, param: &AutoParam) -> usize {
    lane(e, t, param).map_or(0, |l| l.points.len())
}

/// Stores on the Master what an earlier build could: a Mute lane with one point.
fn store_lane(e: &mut Engine, master: TrackId) -> AutomationLane {
    let mut stored = AutomationLane::new(AutoParam::Mute);
    stored.set_point(40, 1.0);
    let mut s = e.session().clone();
    s.track_mut(master).unwrap().automation.push(stored.clone());
    e.replace_session(s);
    stored
}

/// `p` names only the Master's mute: the command changes nothing, is no undo step, and its reply
/// is the notice.
fn refused_alone(e: &mut Engine, command: &str, p: &Value) {
    let (undo, before) = (e.undo_pushes(), e.session().clone());
    let r = e.execute(command, p).unwrap();
    assert_eq!(r["notice"].as_str(), Some(NO_MASTER_MUTE), "{command} {p}: {r}");
    assert_eq!(*e.session(), before, "{command} {p}");
    assert_eq!(e.undo_pushes(), undo, "{command} {p}");
}

#[test]
fn a_breakpoint_on_the_masters_mute_is_refused_and_the_other_tracks_get_theirs() {
    let (mut e, [kick, snare, master]) = rig();
    refused_alone(&mut e, "automation.set_point", &json!({"track": master.0, "param": "mute", "at": 100, "value": 1.0}));
    let r = e.execute("automation.set_point", &json!({"tracks": [kick.0, master.0, snare.0], "param": "mute", "at": 100, "value": 1.0})).unwrap();
    assert_eq!(r, json!({"at": 100, "value": 1.0, "notice": NO_MASTER_MUTE}));
    assert_eq!([kick, snare, master].map(|t| points(&e, t, &AutoParam::Mute)), [1, 1, 0]);
    assert!(lane(&e, master, &AutoParam::Mute).is_none(), "no lane was made");
    // A lane an earlier build stored is not written either.
    let stored = store_lane(&mut e, master);
    refused_alone(&mut e, "automation.set_point", &json!({"track": master.0, "param": "mute", "at": 100, "value": 0.0, "from": 0}));
    assert_eq!(lane(&e, master, &AutoParam::Mute), Some(stored));
    // Control: the Master's other lanes are written as before, with no notice.
    let r = e.execute("automation.set_point", &json!({"track": master.0, "param": "volume", "at": 100, "value": -6.0})).unwrap();
    assert_eq!(r, json!({"at": 100, "value": -6.0}));
    assert_eq!(points(&e, master, &AutoParam::Volume), 1);
}

#[test]
fn a_written_range_of_the_masters_mute_is_refused_and_the_other_tracks_get_theirs() {
    let (mut e, [kick, snare, master]) = rig();
    refused_alone(&mut e, "automation.write_range", &json!({"track": master.0, "param": "mute", "start": 0, "end": 500, "value": 1.0}));
    let stored = store_lane(&mut e, master);
    refused_alone(&mut e, "automation.write_range", &json!({"track": master.0, "param": "mute", "start": 0, "end": 500, "value": 0.0}));
    let r = e
        .execute("automation.write_range", &json!({"tracks": [kick.0, master.0, snare.0], "param": "mute", "start": 0, "end": 500, "value": 1.0}))
        .unwrap();
    assert_eq!(r, json!({"notice": NO_MASTER_MUTE}));
    assert!(points(&e, kick, &AutoParam::Mute) > 0 && points(&e, snare, &AutoParam::Mute) > 0);
    assert_eq!(lane(&e, master, &AutoParam::Mute), Some(stored), "the stored lane is as it was");
    // Control: the Master's volume is written, with no notice.
    let r = e.execute("automation.write_range", &json!({"track": master.0, "param": "volume", "start": 0, "end": 500, "value": -6.0})).unwrap();
    assert_eq!(r, json!({}));
    assert!(points(&e, master, &AutoParam::Volume) > 0);
}

#[test]
fn write_to_all_enabled_gives_the_master_no_mute_lane_and_leaves_a_stored_one() {
    for with_stored in [false, true] {
        let (mut e, [kick, _, master]) = rig();
        let stored = with_stored.then(|| store_lane(&mut e, master));
        let r = e.execute("automation.write_to_all", &json!({"tracks": [kick.0, master.0], "start": 0, "end": 500})).unwrap();
        assert_eq!(r, json!({"notice": NO_MASTER_MUTE}), "stored {with_stored}");
        assert_eq!(lane(&e, master, &AutoParam::Mute), stored, "stored {with_stored}");
        // The Master's volume and pan are written, and the track gets all three.
        assert!(points(&e, master, &AutoParam::Volume) > 0 && points(&e, master, &AutoParam::Pan(0)) > 0, "stored {with_stored}");
        assert!(points(&e, kick, &AutoParam::Mute) > 0 && points(&e, kick, &AutoParam::Volume) > 0, "stored {with_stored}");
    }
    // Without a Master among the tracks the reply is as it always was.
    let (mut e, [kick, ..]) = rig();
    assert_eq!(e.execute("automation.write_to_all", &json!({"tracks": [kick.0], "start": 0, "end": 500})).unwrap(), json!({}));
}

/// The Master's view names its Mute lane, as an earlier build could leave it.
fn view_mute(e: &mut Engine, master: TrackId) {
    let mut s = e.session().clone();
    s.track_mut(master).unwrap().view = "mute".into();
    e.replace_session(s);
}

#[test]
fn write_to_current_with_the_master_on_its_mute_view_is_refused() {
    let (mut e, [kick, _, master]) = rig();
    view_mute(&mut e, master);
    refused_alone(&mut e, "automation.write_to_current", &json!({"tracks": [master.0], "start": 0, "end": 500}));
    e.execute("track.view", &json!({"tracks": [kick.0], "view": "mute"})).unwrap();
    let r = e.execute("automation.write_to_current", &json!({"tracks": [kick.0, master.0], "start": 0, "end": 500})).unwrap();
    assert_eq!(r, json!({"notice": NO_MASTER_MUTE}));
    assert!(points(&e, kick, &AutoParam::Mute) > 0, "the track's Mute lane is written");
    assert!(lane(&e, master, &AutoParam::Mute).is_none());
}

#[test]
fn the_mute_view_is_refused_on_the_master_and_a_stored_one_stays() {
    let (mut e, [kick, snare, master]) = rig();
    let view = |e: &Engine, t: TrackId| e.session().track(t).unwrap().view.clone();
    let before = view(&e, master);
    refused_alone(&mut e, "track.view", &json!({"tracks": [master.0], "view": "mute"}));
    let r = e.execute("track.view", &json!({"tracks": [kick.0, master.0, snare.0], "view": "mute"})).unwrap();
    assert_eq!(r, json!({"view": "mute", "notice": NO_MASTER_MUTE}));
    assert_eq!([kick, snare, master].map(|t| view(&e, t)), ["mute".to_string(), "mute".to_string(), before]);
    // Control: the Master takes its other views, with no notice.
    assert_eq!(e.execute("track.view", &json!({"tracks": [master.0], "view": "volume"})).unwrap(), json!({"view": "volume"}));
    assert_eq!(view(&e, master), "volume");
    // A Mute view an earlier build stored stays through the refusal and through open and save.
    view_mute(&mut e, master);
    refused_alone(&mut e, "track.view", &json!({"tracks": [master.0], "view": "mute"}));
    assert_eq!(view(&e, master), "mute");
    let dir = transit_test_support::TestDir::created("master-mute-view");
    let (first, second) = (dir.join("A.transit"), dir.join("B.transit"));
    std::fs::write(&first, e.session().to_json().unwrap()).unwrap();
    let mut e = Engine::new(Session::default());
    e.execute("session.open", &json!({"path": first.to_string_lossy()})).unwrap();
    assert_eq!(view(&e, master), "mute");
    e.execute("session.save_as", &json!({"path": second.to_string_lossy()})).unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&second).unwrap()).unwrap();
    let stored = saved["tracks"].as_array().unwrap().iter().find(|t| t["id"] == json!(master.0)).unwrap()["view"].clone();
    assert_eq!(stored, json!("mute"));
}

/// Copies a Mute lane's points off Kick (Automation Follows Edit on), for a paste.
fn copy_kicks_mute(e: &mut Engine, kick: TrackId) {
    e.session_mut().edit.automation_follows_edit = true;
    for at in [100, 200] {
        e.execute("automation.set_point", &json!({"track": kick.0, "param": "mute", "at": at, "value": 1.0})).unwrap();
    }
    e.execute("edit.copy", &json!({"tracks": [kick.0], "start": 50, "end": 250})).unwrap();
    assert!(e.clipboard.automation.iter().flatten().any(|l| l.param == AutoParam::Mute && l.points.len() == 2), "the copy holds the lane");
}

#[test]
fn a_paste_into_the_masters_mute_lane_is_refused() {
    let (mut e, [kick, snare, master]) = rig();
    copy_kicks_mute(&mut e, kick);
    // By name, and by the view the Master was left on.
    refused_alone(&mut e, "edit.paste_to_current_automation", &json!({"tracks": [master.0], "param": "mute", "at": 1000}));
    view_mute(&mut e, master);
    refused_alone(&mut e, "edit.paste_to_current_automation", &json!({"tracks": [master.0], "at": 1000}));
    let r = e.execute("edit.paste_to_current_automation", &json!({"tracks": [snare.0, master.0], "param": "mute", "at": 1000})).unwrap();
    assert_eq!(r, json!({"points": 2, "notice": NO_MASTER_MUTE}));
    assert_eq!([snare, master].map(|t| points(&e, t, &AutoParam::Mute)), [2, 0]);
}

#[test]
fn a_paste_with_automation_does_not_bring_a_mute_lane_to_the_master() {
    let (mut e, [kick, snare, master]) = rig();
    copy_kicks_mute(&mut e, kick);
    e.execute("edit.paste", &json!({"tracks": [master.0], "at": 1000})).unwrap();
    assert!(lane(&e, master, &AutoParam::Mute).is_none());
    // Control: the same paste onto a track brings the lane.
    e.execute("edit.paste", &json!({"tracks": [snare.0], "at": 1000})).unwrap();
    assert_eq!(points(&e, snare, &AutoParam::Mute), 2);
}

fn pad(number: u8) -> Value {
    json!({"port": "Pads", "channel": 1, "kind": "note", "number": number})
}

fn refusal(e: &mut Engine, command: &str, p: &Value) -> String {
    e.execute(command, p).expect_err(&format!("{command} {p}")).to_string()
}

#[test]
fn the_masters_mute_is_no_target_for_a_mapping_or_a_learn() {
    let (mut e, [kick, _, master]) = rig();
    let (undo, before, profile) = (e.undo_pushes(), e.session().clone(), e.midi_profile().clone());
    // By id in the session, and by id or by the position the Master holds in the profile.
    let targets = [
        json!({"target": format!("track:{}:mute", master.0)}),
        json!({"target": format!("track:{}:mute", master.0), "scope": "profile"}),
        json!({
            "target": "strip:3:mute", "scope": "profile"
        }),
    ];
    for t in &targets {
        let mut map = t.clone();
        map["source"] = pad(36);
        for (command, p) in [("midi.map", &map), ("midi.learn", t)] {
            let why = refusal(&mut e, command, p);
            assert!(why.ends_with(NO_MASTER_MUTE), "{command} {p}: {why}");
        }
    }
    assert_eq!((*e.session() == before, e.midi_profile() == &profile, e.learn().is_none(), e.undo_pushes()), (true, true, true, undo));
    // Control: a track's mute and the Master's volume are targets as before.
    e.execute("midi.map", &json!({"source": pad(37), "target": format!("track:{}:mute", kick.0)})).unwrap();
    e.execute("midi.map", &json!({"source": pad(38), "target": format!("track:{}:volume", master.0)})).unwrap();
    e.execute("midi.learn", &json!({"target": "strip:1:mute", "scope": "profile"})).unwrap();
    assert_eq!(e.session().midi_mappings.len(), 2);
}

#[test]
fn a_move_onto_the_masters_mute_is_refused_and_the_mapping_stays_where_it_was() {
    let (mut e, [kick, _, master]) = rig();
    let from = format!("track:{}:mute", kick.0);
    e.execute("midi.map", &json!({"source": pad(37), "target": from})).unwrap();
    let before = e.session().midi_mappings.clone();
    let why = refusal(&mut e, "midi.map", &json!({"source": pad(37), "target": format!("track:{}:mute", master.0), "from": {"target": from}}));
    assert!(why.ends_with(NO_MASTER_MUTE), "{why}");
    assert_eq!(e.session().midi_mappings, before);
}

#[test]
fn a_mapping_to_the_masters_mute_stored_by_an_earlier_build_is_kept_until_it_is_forgotten() {
    let (mut e, [kick, _, master]) = rig();
    let target = ControlTarget { strip: Strip::Track(master), control: Control::Mute };
    let stored = Mapping::new(MidiSource { port: "Pads".into(), channel: Some(0), kind: SourceKind::Note, number: 36 }, target.clone());
    let mut s = e.session().clone();
    s.midi_mappings.set(stored.clone()).unwrap();
    e.replace_session(s);
    // Other mappings come and go beside it, and the list shows it.
    e.execute("midi.map", &json!({"source": pad(37), "target": format!("track:{}:mute", kick.0)})).unwrap();
    e.execute("midi.unmap", &json!({"target": format!("track:{}:mute", kick.0)})).unwrap();
    assert_eq!(e.session().midi_mappings.for_target(&target), Some(&stored));
    let listed = e.execute("midi.mappings", &json!({})).unwrap().to_string();
    assert!(listed.contains(&target.to_string()), "{listed}");
    // It can be forgotten, as any mapping.
    e.execute("midi.unmap", &json!({"target": target.to_string()})).unwrap();
    assert!(e.session().midi_mappings.for_target(&target).is_none());
}
