#![allow(clippy::unwrap_used)]
use super::*;
use transit_model::{ChannelFormat, Rack, TrackKind};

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
