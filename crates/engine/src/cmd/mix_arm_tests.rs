#![allow(clippy::unwrap_used)]
use super::*;
use transit_model::{ChannelFormat, Frozen, Group, GroupId, Rack, SourceId, TrackKind};

/// "Band": Kick and Snare (audio), Keys (MIDI), Verb (aux), and the nested group "Guitars"
/// holding Gtr (audio) and Synth Rack (a rack, with its instrument chain). Click (audio) is outside.
struct Band {
    e: Engine,
    band: TrackId,
    guitars: TrackId,
    kick: TrackId,
    snare: TrackId,
    keys: TrackId,
    gtr: TrackId,
    rack: TrackId,
    chain: TrackId,
    click: TrackId,
}

fn band() -> Band {
    let mut s = Session::default();
    let band = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Band"));
    let kick = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Kick"));
    let snare = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Snare"));
    let keys = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Keys"));
    let verb = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    let guitars = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Guitars"));
    let gtr = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
    let rack = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Synth Rack"));
    let chain = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Chain"));
    let click = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Click"));
    for (t, f) in [(kick, band), (snare, band), (keys, band), (verb, band), (guitars, band), (gtr, guitars), (rack, guitars), (chain, rack)] {
        s.track_mut(t).unwrap().folder = Some(f);
    }
    s.track_mut(rack).unwrap().rack = Some(Rack::default());
    Band { e: Engine::new(s), band, guitars, kick, snare, keys, gtr, rack, chain, click }
}

impl Band {
    fn armed(&self, t: TrackId) -> bool {
        self.e.session().track(t).unwrap().mixer.record_arm
    }
    fn monitored(&self, t: TrackId) -> bool {
        self.e.session().track(t).unwrap().mixer.input_monitor
    }
    fn run(&mut self, id: &str, p: Value) -> Value {
        self.e.execute(id, &p).unwrap()
    }
}

#[test]
fn a_group_press_arms_none_or_some_members_all_and_all_of_them_none() {
    let mut b = band();
    let members = [b.kick, b.snare, b.keys, b.gtr];
    // None armed: a press arms every member that records (audio and MIDI, nested ones too).
    let r = b.run("mix.record_arm", json!({"tracks": [b.band.0]}));
    assert_eq!((r["value"].as_bool(), r["tracks"].as_u64()), (Some(true), Some(4)));
    assert!(members.iter().all(|t| b.armed(*t)), "{r}");
    assert!(!b.armed(b.band) && !b.armed(b.guitars) && !b.armed(b.rack), "groups and racks get no arm state");
    assert!(!b.armed(b.chain), "a rack's chains are not reached");
    assert!(!b.armed(b.click), "a track outside the group");
    // All armed: a press disarms them all.
    let r = b.run("mix.record_arm", json!({"tracks": [b.band.0]}));
    assert_eq!(r["value"].as_bool(), Some(false));
    assert!(members.iter().all(|t| !b.armed(*t)));
    // Some armed (one member pressed on its own): a press arms the rest.
    b.run("mix.record_arm", json!({"tracks": [b.snare.0], "value": true}));
    let r = b.run("mix.record_arm", json!({"tracks": [b.band.0]}));
    assert_eq!(r["value"].as_bool(), Some(true));
    assert!(members.iter().all(|t| b.armed(*t)));
}

#[test]
fn a_group_press_monitors_audio_members_and_a_nested_rack_and_names_the_rest() {
    let mut b = band();
    let r = b.run("mix.input_monitor", json!({"tracks": [b.band.0]}));
    assert_eq!((r["value"].as_bool(), r["tracks"].as_u64()), (Some(true), Some(4)), "{r}");
    for t in [b.kick, b.snare, b.gtr, b.rack] {
        assert!(b.monitored(t));
    }
    assert!(!b.monitored(b.keys) && !b.monitored(b.chain) && !b.monitored(b.band) && !b.monitored(b.guitars));
    assert_eq!(r["notice"], "Skipped 2 tracks in Band without input monitoring: Keys and Verb.");
    // Partial (one member off): the press turns the rest on, then all off.
    b.run("mix.input_monitor", json!({"tracks": [b.gtr.0], "value": false}));
    assert_eq!(b.run("mix.input_monitor", json!({"tracks": [b.band.0]}))["value"], true);
    assert!(b.monitored(b.gtr));
    assert_eq!(b.run("mix.input_monitor", json!({"tracks": [b.band.0]}))["value"], false);
    assert!([b.kick, b.snare, b.gtr, b.rack].iter().all(|t| !b.monitored(*t)));
}

#[test]
fn a_skipped_member_is_named_and_a_group_with_nothing_to_arm_changes_nothing() {
    let mut b = band();
    let r = b.run("mix.record_arm", json!({"tracks": [b.band.0]}));
    assert_eq!(r["notice"], "Skipped 2 tracks in Band that cannot record: Verb and Synth Rack.");
    // The nested group alone: Gtr arms, the rack is skipped.
    b.run("mix.record_arm", json!({"tracks": [b.band.0], "value": false}));
    let r = b.run("mix.record_arm", json!({"tracks": [b.guitars.0]}));
    assert!(b.armed(b.gtr) && !b.armed(b.kick));
    assert_eq!(r["notice"], "Skipped 1 track in Guitars that cannot record: Synth Rack.");
    // A group holding only an aux: nothing changes, and the reply says why.
    let mut s = b.e.session().clone();
    let fx = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("FX"));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Delay"));
    s.track_mut(aux).unwrap().folder = Some(fx);
    b.e.replace_session(s);
    let before = b.e.session().clone();
    let r = b.run("mix.record_arm", json!({"tracks": [fx.0]}));
    assert_eq!((r["tracks"].as_u64(), r["notice"].as_str()), (Some(0), Some("No track in FX can record.")));
    assert_eq!(b.e.session().tracks, before.tracks, "nothing changed");
    let r = b.run("mix.input_monitor", json!({"tracks": [fx.0]}));
    assert_eq!(r["notice"], "No track in FX has input monitoring.");
    // An empty group says the same.
    let mut s = b.e.session().clone();
    let empty = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Empty"));
    b.e.replace_session(s);
    assert_eq!(b.run("mix.record_arm", json!({"tracks": [empty.0]}))["notice"], "No track in Empty can record.");
}

/// A chain of 65 plain groups (`folders[0]` outermost) with an audio track in the innermost one:
/// the track sits 65 folders below `folders[0]` and 64 below `folders[1]`.
fn deep_chain() -> (Engine, Vec<TrackId>) {
    let mut s = Session::default();
    let mut folders: Vec<TrackId> = Vec::new();
    for i in 0..65 {
        let f = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some(&format!("G{i}")));
        if let Some(&above) = folders.last() {
            s.track_mut(f).unwrap().folder = Some(above);
        }
        folders.push(f);
    }
    let leaf = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Deep"));
    s.track_mut(leaf).unwrap().folder = folders.last().copied();
    folders.push(leaf);
    (Engine::new(s), folders)
}

#[test]
fn a_group_whose_only_member_is_beyond_the_folder_depth_limit_says_so() {
    let (mut e, ids) = deep_chain();
    let (outer, within, leaf) = (ids[0], ids[1], ids[65]);
    fn run(e: &mut Engine, cmd: &str, g: TrackId) -> Value {
        e.execute(cmd, &json!({"tracks": [g.0]})).unwrap()
    }
    let r = run(&mut e, "mix.record_arm", outer);
    assert_eq!(r["notice"], "No track in G0 can record: the folder depth limit was reached.");
    let r = run(&mut e, "mix.input_monitor", outer);
    assert_eq!(r["notice"], "No track in G0 has input monitoring: the folder depth limit was reached.");
    assert!(!e.session().track(leaf).unwrap().mixer.record_arm && !e.session().track(leaf).unwrap().mixer.input_monitor);
    // One folder lower the member is within the limit: it is set, with no notice.
    let r = run(&mut e, "mix.record_arm", within);
    assert_eq!(r["tracks"].as_u64(), Some(1));
    assert!(r.get("notice").is_none());
    assert!(e.session().track(leaf).unwrap().mixer.record_arm);
}

#[test]
fn a_group_with_no_deep_members_keeps_the_plain_notice() {
    // An empty group, and a group beside a deep chain that does not lead to it.
    let (mut e, ids) = deep_chain();
    let mut s = e.session().clone();
    let empty = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Empty"));
    e.replace_session(s);
    let r = e.execute("mix.record_arm", &json!({"tracks": [empty.0]})).unwrap();
    assert_eq!(r["notice"], "No track in Empty can record.");
    // A track that cannot record beyond the limit is not what the group lacks.
    let mut s = e.session().clone();
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    s.track_mut(aux).unwrap().folder = Some(ids[64]);
    s.track_mut(ids[65]).unwrap().kind = TrackKind::Aux;
    e.replace_session(s);
    let r = e.execute("mix.record_arm", &json!({"tracks": [ids[0].0]})).unwrap();
    assert_eq!(r["notice"], "No track in G0 can record.");
}

#[test]
fn a_selected_group_is_the_target_and_tracks_keep_their_own_behavior() {
    let mut b = band();
    b.e.session_mut().edit.selected_tracks = vec![b.guitars];
    b.run("mix.record_arm", json!({}));
    assert!(b.armed(b.gtr) && !b.armed(b.kick));
    // A track given directly, and a rack given directly, behave as their own buttons do.
    let r = b.run("mix.record_arm", json!({"tracks": [b.click.0]}));
    assert!(b.armed(b.click) && r.get("notice").is_none());
    b.run("mix.input_monitor", json!({"tracks": [b.rack.0]}));
    assert!(b.monitored(b.rack) && !b.monitored(b.chain));
    // A group and one of its members together: each member is set once, by the group's rule.
    b.run("mix.record_arm", json!({"tracks": [b.band.0, b.kick.0], "value": false}));
    assert!(!b.armed(b.kick) && !b.armed(b.gtr));
}

#[test]
fn a_group_press_is_no_undo_step_and_undo_keeps_what_it_armed() {
    let mut b = band();
    b.run("track.rename", json!({"track": b.click.0, "name": "Clock"}));
    let pushes = b.e.undo_pushes();
    b.run("mix.record_arm", json!({"tracks": [b.band.0]}));
    b.run("mix.input_monitor", json!({"tracks": [b.band.0]}));
    assert_eq!(b.e.undo_pushes(), pushes, "arm and monitor are runtime state");
    b.run("edit.undo", json!({}));
    assert_eq!(b.e.session().track(b.click).unwrap().name, "Click", "the rename was the step undone");
    assert!(b.armed(b.kick) && b.armed(b.gtr) && b.monitored(b.kick), "undo kept the arm and monitor state");
}

#[test]
fn an_inactive_member_is_armed_as_its_own_button_arms_it() {
    let mut b = band();
    b.e.session_mut().track_mut(b.snare).unwrap().inactive = true;
    let r = b.run("mix.record_arm", json!({"tracks": [b.band.0]}));
    assert!(b.armed(b.snare), "{r}");
}

#[test]
fn long_skip_lists_name_three_and_count_the_rest() {
    let list: Vec<String> = ["A", "B", "C", "D", "E"].iter().map(|s| s.to_string()).collect();
    assert_eq!(names(&list), "A, B, C and 2 more");
    assert_eq!(names(&list[..3]), "A, B and C");
    assert_eq!(names(&list[..1]), "A");
}

/// The replies of both commands without a group target, whole: exactly `{value}` as before groups
/// were accepted (no `tracks`, `skipped` or `notice`).
#[test]
fn without_a_group_target_both_commands_reply_exactly_as_before() {
    let mut s = Session::default();
    let kick = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Kick"));
    let keys = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Keys"));
    let verb = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    let rack = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Rack"));
    s.track_mut(rack).unwrap().rack = Some(Rack::default());
    let mut e = Engine::new(s);
    let mut run = |id: &str, p: Value| e.execute(id, &p).unwrap();
    assert_eq!(run("mix.record_arm", json!({"tracks": [kick.0]})), json!({"value": true}));
    assert_eq!(run("mix.record_arm", json!({"tracks": [kick.0]})), json!({"value": false}));
    assert_eq!(run("mix.record_arm", json!({"tracks": [kick.0, keys.0], "value": true})), json!({"value": true}));
    assert_eq!(run("mix.record_arm", json!({"tracks": [verb.0]})), json!({"value": true}));
    assert_eq!(run("mix.input_monitor", json!({"tracks": [keys.0]})), json!({"value": true}));
    assert_eq!(run("mix.input_monitor", json!({"tracks": [verb.0, kick.0], "value": false})), json!({"value": false}));
    assert_eq!(run("mix.input_monitor", json!({"tracks": [rack.0]})), json!({"value": true}));
    e.session_mut().edit.selected_tracks = vec![kick];
    assert_eq!(e.execute("mix.input_monitor", &json!({})).unwrap(), json!({"value": true}));
    assert_eq!(e.execute("mix.record_arm", &json!({})).unwrap(), json!({"value": false}));
}

#[test]
fn two_skipped_members_of_one_name_are_two_tracks() {
    let mut b = band();
    let mut s = b.e.session().clone();
    let verb2 = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    // add_track makes names unique; a file or a rename can still repeat one.
    s.track_mut(verb2).unwrap().name = "Verb".into();
    s.track_mut(verb2).unwrap().folder = Some(b.band);
    b.e.replace_session(s);
    let r = b.run("mix.record_arm", json!({"tracks": [b.band.0]}));
    assert_eq!(r["notice"], "Skipped 3 tracks in Band that cannot record: Verb, Synth Rack and Verb.");
    assert_eq!(r["skipped"], json!(["Verb", "Synth Rack", "Verb"]));
}

/// A group and a member it would skip, given together: the member is set by its own rule, and
/// the notice is about the group expansion only, so it does not name that member.
#[test]
fn a_directly_given_track_is_not_named_as_skipped_by_the_group() {
    let mut b = band();
    let r = b.run("mix.input_monitor", json!({"tracks": [b.band.0, b.keys.0]}));
    assert!(b.monitored(b.keys), "Keys given directly is monitored as its own command does: {r}");
    assert_eq!(r["notice"], "Skipped 1 track in Band without input monitoring: Verb.");
    assert_eq!(r["skipped"], json!(["Verb"]));
    assert_eq!((r["value"].as_bool(), r["tracks"].as_u64()), (Some(true), Some(5)));
}

/// A record edit group linking Kick (in the folder) to Click (outside it): Click follows every
/// press, but the folder's none/some/all decision counts only the folder's members. Every folder
/// member armed and Click disarmed: the group press disarms both.
#[test]
fn a_record_edit_group_reaches_outside_the_folder_without_joining_its_state() {
    let mut b = band();
    let mut s = b.e.session().clone();
    let id = GroupId(s.alloc());
    s.groups.push(Group {
        id,
        name: "Drums".into(),
        letter: 'a',
        members: vec![b.kick, b.click],
        edit: true,
        mix: true,
        active: true,
        color: [0, 0, 0],
        attributes: vec!["record".into()],
    });
    b.e.replace_session(s);
    let members = [b.kick, b.snare, b.keys, b.gtr];
    b.run("mix.record_arm", json!({"tracks": [b.band.0]}));
    assert!(members.iter().all(|t| b.armed(*t)) && b.armed(b.click), "Click follows Kick's arm");
    b.e.session_mut().track_mut(b.click).unwrap().mixer.record_arm = false;
    let r = b.run("mix.record_arm", json!({"tracks": [b.band.0]}));
    assert_eq!(r["value"], false, "all folder members were armed: the press disarms ({r})");
    assert!(members.iter().all(|t| !b.armed(*t)) && !b.armed(b.click), "Click follows the disarm");
}

/// Freeze `t` (what it renders is not read here).
fn freeze(b: &mut Band, t: TrackId) {
    b.e.session_mut().track_mut(t).unwrap().freeze = Some(Frozen { source: SourceId(999), start: 0, length: 10, hash: 0, revision: 0, latency: 0 });
}

/// A frozen track cannot be newly armed (#25; this replaces the test that a frozen member arms as
/// its own button did): a group press skips a frozen member and names it, the group's state counts
/// only the members a press can change, and a frozen track armed before its freeze still disarms.
#[test]
fn a_frozen_member_is_skipped_and_named_and_an_armed_one_still_disarms() {
    let mut b = band();
    let (kick, rest) = (b.kick, [b.snare, b.keys, b.gtr]);
    freeze(&mut b, kick);
    let r = b.run("mix.record_arm", json!({"tracks": [b.band.0]}));
    assert!(!b.armed(kick) && rest.iter().all(|t| b.armed(*t)), "{r}");
    assert_eq!((r["value"].as_bool(), r["tracks"].as_u64()), (Some(true), Some(3)));
    assert_eq!(
        r["notice"],
        "Skipped 2 tracks in Band that cannot record: Verb and Synth Rack. Skipped 1 track that is frozen: Kick. Unfreeze it to record."
    );
    assert_eq!(r["skipped"], json!(["Verb", "Synth Rack", "Kick"]));
    // Every member a press can arm is armed: the press disarms.
    let r = b.run("mix.record_arm", json!({"tracks": [b.band.0]}));
    assert_eq!(r["value"], false, "{r}");
    assert!(rest.iter().all(|t| !b.armed(*t)));
    // Armed before its freeze: it stays armed with the others, and a press disarms it too.
    b.e.session_mut().track_mut(kick).unwrap().mixer.record_arm = true;
    let r = b.run("mix.record_arm", json!({"tracks": [b.band.0]}));
    assert_eq!(r["value"], true, "some armed: the rest arm ({r})");
    assert!(b.armed(kick) && r.get("notice").is_some_and(|n| !n.as_str().unwrap_or_default().contains("Kick")), "{r}");
    let r = b.run("mix.record_arm", json!({"tracks": [b.band.0]}));
    assert_eq!(r["value"], false, "{r}");
    assert!(!b.armed(kick) && rest.iter().all(|t| !b.armed(*t)), "a frozen track disarms");
}

/// Its own button: arming a frozen track arms nothing and says why; disarming it works.
#[test]
fn a_frozen_track_is_not_armed_by_its_own_button_and_still_disarms() {
    let mut b = band();
    let (kick, snare) = (b.kick, b.snare);
    freeze(&mut b, kick);
    for value in [json!(true), Value::Null] {
        let r = b.run("mix.record_arm", json!({"tracks": [kick.0], "value": value}));
        assert!(!b.armed(kick), "{r}");
        assert_eq!(r["value"], Value::Null, "{r}");
        assert_eq!(r["notice"], "Skipped 1 track that is frozen: Kick. Unfreeze it to record.");
    }
    // With another track: that one arms, the frozen one is named.
    let r = b.run("mix.record_arm", json!({"tracks": [kick.0, snare.0], "value": true}));
    assert!(b.armed(snare) && !b.armed(kick), "{r}");
    assert_eq!(r["value"], true);
    assert_eq!(r["notice"], "Skipped 1 track that is frozen: Kick. Unfreeze it to record.");
    b.e.session_mut().track_mut(kick).unwrap().mixer.record_arm = true;
    let r = b.run("mix.record_arm", json!({"tracks": [kick.0], "value": false}));
    assert!(!b.armed(kick) && r.get("notice").is_none(), "{r}");
}

/// A frozen track that follows a record edit group is not armed with it, and is named.
#[test]
fn a_frozen_track_following_a_record_edit_group_is_not_armed_and_is_named() {
    let mut b = band();
    let mut s = b.e.session().clone();
    let id = GroupId(s.alloc());
    s.groups.push(Group {
        id,
        name: "Drums".into(),
        letter: 'a',
        members: vec![b.kick, b.click],
        edit: true,
        mix: true,
        active: true,
        color: [0, 0, 0],
        attributes: vec!["record".into()],
    });
    b.e.replace_session(s);
    let (kick, click) = (b.kick, b.click);
    freeze(&mut b, click);
    let r = b.run("mix.record_arm", json!({"tracks": [kick.0], "value": true}));
    assert!(b.armed(kick) && !b.armed(click), "{r}");
    assert_eq!(r["notice"], "Skipped 1 track that is frozen: Click. Unfreeze it to record.");
}

/// `mix.placement` (ADR 0073 rule 3.1): the track's recording timing, a document field and one undo
/// step each (unlike arm and monitor); `Auto` is the default and is never written; a bad value or no
/// track is refused and changes nothing.
#[test]
fn the_placement_setting_is_a_document_field_with_undo() {
    use transit_model::Placement;
    let mut b = band();
    let placement = |b: &Band| b.e.session().track(b.kick).unwrap().mixer.placement;
    assert_eq!(placement(&b), Placement::Auto, "the default");
    let pushes = b.e.undo_pushes();
    assert_eq!(b.run("mix.placement", json!({"track": b.kick.0, "value": "heard"})), json!({"value": "heard"}));
    assert_eq!(placement(&b), Placement::Heard);
    assert_eq!(b.e.undo_pushes(), pushes + 1, "one undo step");
    b.run("mix.placement", json!({"track": "Kick", "value": "monitored"}));
    assert_eq!(placement(&b), Placement::Monitored, "by name");
    b.run("edit.undo", json!({}));
    assert_eq!(placement(&b), Placement::Heard, "undone");
    b.run("edit.redo", json!({}));
    assert_eq!(placement(&b), Placement::Monitored, "redone");
    b.run("mix.placement", json!({"track": b.kick.0, "value": "auto"}));
    assert_eq!(placement(&b), Placement::Auto);
    for bad in
        [json!({"track": b.kick.0, "value": "sent"}), json!({"track": b.kick.0}), json!({"value": "heard"}), json!({"track": 9999, "value": "heard"})]
    {
        assert!(matches!(b.e.execute("mix.placement", &bad), Err(EngineError::BadParams(..))), "{bad}");
    }
    assert_eq!(placement(&b), Placement::Auto, "a refusal changes nothing");
}
