//! `track.duplicate` copies a whole track: what the clips and the track keep under their ids, what
//! copied tracks name of one another, and a group with its members.

use super::*;
use transit_midi::{Note, Sequence};
use transit_model::{ChannelFormat, Clip, ClipId, Insert, KeySource, SendSlot, Tap};

pub(in crate::cmd) fn id_of(e: &Engine, name: &str) -> TrackId {
    e.session().track_by_name(name).unwrap_or_else(|| panic!("no track {name}")).id
}

pub(in crate::cmd) fn track<'a>(e: &'a Engine, name: &str) -> &'a Track {
    e.session().track_by_name(name).unwrap_or_else(|| panic!("no track {name}"))
}

pub(in crate::cmd) fn names(e: &Engine) -> Vec<&str> {
    e.session().tracks.iter().filter(|t| t.kind != TrackKind::Master).map(|t| t.name.as_str()).collect()
}

fn note(start: i64) -> Note {
    Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start, length: 480 }
}

/// The issue's track (#956): an instrument track with a MIDI clip, a compressor with a changed
/// setting, a send, a changed volume and a pan automation point, below an FX channel.
pub(in crate::cmd) fn song() -> Engine {
    let mut s = Session::default();
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let verb = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    s.track_mut(verb).unwrap().mixer.input = Route::Bus(bus);
    let keys = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Last"));
    let clip = s.new_clip_id();
    let mut seq = Sequence::default();
    // The first note is hidden by the clip's left edge (ADR 0052 decision 17.10).
    seq.notes.extend([note(-240), note(0)]);
    assert!(crate::edit::place_clip(&mut s, keys, Clip::midi(clip, "Riff", 0, 48_000, seq)));
    let t = s.track_mut(keys).unwrap();
    t.instrument = Some(super::super::track::new_instrument(None));
    t.mixer.sends[0] = Some(SendSlot { level_db: -7.0, ..SendSlot::new(Route::Bus(bus)) });
    let mut e = Engine::new(s);
    e.execute("mix.insert", &json!({"track": "Keys", "slot": 0, "plugin": "compressor"})).unwrap();
    e.execute("mix.volume", &json!({"track": "Keys", "db": -4.5})).unwrap();
    e.execute("automation.set_point", &json!({"track": "Keys", "param": "pan", "at": 24_000, "value": 0.5})).unwrap();
    e
}

pub(in crate::cmd) fn clip_of(e: &Engine, name: &str) -> Clip {
    track(e, name).clips()[0].clone()
}

/// `a` and `b` hold the same thing, their names and the ids of the tracks and clips apart.
pub(in crate::cmd) fn assert_same_content(a: &Track, b: &Track) {
    let mut b = b.clone();
    (b.id, b.name) = (a.id, a.name.clone());
    for (x, y) in b.playlists.iter_mut().flat_map(|p| &mut p.clips).zip(a.playlists.iter().flat_map(|p| &p.clips)) {
        x.id = y.id;
    }
    assert_eq!(*a, b);
}

#[test]
fn a_duplicate_holds_everything_the_track_holds_below_it_in_one_undo_step() {
    let mut e = song();
    let pushes = e.undo_pushes();
    e.execute("track.duplicate", &json!({"tracks": ["Keys"]})).unwrap();
    assert_eq!(names(&e), ["Verb", "Keys", "Keys.dup", "Last"]);
    let copy = track(&e, "Keys.dup");
    assert_same_content(track(&e, "Keys"), copy);
    assert!(copy.instrument.is_some() && copy.mixer.inserts[0].is_some() && copy.mixer.sends[0].is_some());
    assert_eq!((copy.mixer.volume_db, copy.automation.len(), copy.clips().len()), (-4.5, track(&e, "Keys").automation.len(), 1));
    assert_ne!(clip_of(&e, "Keys.dup").id, clip_of(&e, "Keys").id);
    assert_eq!(e.undo_pushes(), pushes + 1);
    assert!(e.undo());
    assert_eq!(names(&e), ["Verb", "Keys", "Last"]);
}

/// #583: what a clip owns outside itself, by its id, follows a track duplicate.
#[test]
fn a_duplicate_keeps_the_settings_stored_under_its_clips_ids() {
    let mut e = song();
    let clip = clip_of(&e, "Keys").id;
    let s = e.session_mut();
    for key in [format!("clip_fx.{}.gain", clip.0), format!("elastic.{}.ratio", clip.0), format!("clip.pitch.{}", clip.0)] {
        s.edit.values.insert(key, -6.0);
    }
    s.edit.set_flag(&format!("clip_fx.bypass.{}", clip.0), true);
    let performance = Sequence { notes: vec![note(120)].into(), ..Sequence::default() };
    s.midi_originals.insert(clip.0, performance.clone());
    e.execute("track.duplicate", &json!({"tracks": ["Keys"]})).unwrap();
    let copy = clip_of(&e, "Keys.dup").id;
    let s = e.session();
    let owned = |c: ClipId| {
        let v = |k: String| s.edit.values.get(&k).copied();
        (v(format!("clip_fx.{}.gain", c.0)), v(format!("elastic.{}.ratio", c.0)), v(format!("clip.pitch.{}", c.0)))
    };
    assert_eq!(owned(copy), (Some(-6.0), Some(-6.0), Some(-6.0)));
    assert_eq!(owned(copy), owned(clip));
    assert!(s.edit.flag(&format!("clip_fx.bypass.{}", copy.0)));
    assert_eq!(s.midi_originals.get(&copy.0), Some(&performance));
}

/// #583: so does what the track owns by its own id. Real-Time Properties transpose what it plays.
#[test]
fn a_duplicate_keeps_the_settings_stored_under_the_tracks_id() {
    let mut e = song();
    e.execute("event.midi_rtp", &json!({"track": "Keys", "transpose": 7, "velocity": -10})).unwrap();
    let keys = id_of(&e, "Keys");
    e.session_mut().edit.values.insert(format!("midi.offset.{}", keys.0), 96.0);
    e.execute("track.duplicate", &json!({"tracks": ["Keys"]})).unwrap();
    let copy = id_of(&e, "Keys.dup").0;
    let value = |k: String| e.session().edit.values.get(&k).copied();
    assert_eq!(value(format!("rtp.{copy}.transpose")), Some(7.0));
    assert_eq!(value(format!("rtp.{copy}.velocity")), Some(-10.0));
    assert_eq!(value(format!("midi.offset.{copy}")), Some(96.0));
}

/// Clips grouped (or looped) in the original are grouped among the copies, not with the originals.
#[test]
fn the_copies_clips_group_among_themselves() {
    let mut e = song();
    let first = clip_of(&e, "Keys").id;
    let (keys, last) = (id_of(&e, "Keys"), id_of(&e, "Last"));
    let s = e.session_mut();
    let g = s.alloc();
    let second = s.new_clip_id();
    assert!(crate::edit::place_clip(s, keys, Clip::midi(second, "Riff 2", 96_000, 48_000, Sequence::default())));
    for c in [first, second] {
        let c = s.find_clip_mut(c).unwrap();
        (c.group, c.loop_id) = (Some(g), Some(g));
    }
    e.execute("track.duplicate", &json!({"tracks": [keys.0, last.0]})).unwrap();
    let copies: Vec<_> = track(&e, "Keys.dup").clips().iter().map(|c| (c.group.unwrap(), c.loop_id.unwrap())).collect();
    assert_eq!(copies[0], copies[1], "the copies stay one group and one loop");
    assert!(copies[0].0 != g && copies[0].1 != g, "of their own");
}

#[test]
fn several_tracks_each_get_a_copy_below_them_and_the_copies_are_selected() {
    let mut e = song();
    let r = e.execute("track.duplicate", &json!({"tracks": ["Verb", "Last"]})).unwrap();
    assert_eq!(names(&e), ["Verb", "Verb.dup", "Keys", "Last", "Last.dup"]);
    let made = [id_of(&e, "Verb.dup"), id_of(&e, "Last.dup")];
    assert_eq!(e.session().edit.selected_tracks, made);
    assert_eq!(r["tracks"], json!(made));
    assert!(e.undo());
    assert_eq!(names(&e), ["Verb", "Keys", "Last"], "one undo step takes both back");
}

/// Tracks copied together name one another: a sidechain key and a VCA follow the copied track, and
/// stay on the original when it was not copied.
#[test]
fn references_between_copied_tracks_follow_the_copies() {
    let mut e = song();
    e.execute("track.new", &json!({"kind": "vca", "name": "Fader"})).unwrap();
    let (keys, last, vca) = (id_of(&e, "Keys"), id_of(&e, "Last"), id_of(&e, "Fader"));
    let t = e.session_mut().track_mut(last).unwrap();
    t.mixer.vca = Some(vca.0);
    t.mixer.inserts[0] = Some(Insert { key: Some(KeySource { from: KeyFrom::Track(keys), tap: Tap::Pre }), ..Insert::new("compressor") });
    let names_of = |e: &Engine, t: &Value| {
        let t = e.session().track(TrackId(t.as_u64().unwrap())).unwrap();
        (t.mixer.inserts[0].as_ref().unwrap().key.unwrap().from, t.mixer.vca)
    };
    let alone = e.execute("track.duplicate", &json!({"tracks": [last.0]})).unwrap();
    assert_eq!(names_of(&e, &alone["tracks"][0]), (KeyFrom::Track(keys), Some(vca.0)));
    assert!(e.undo());
    let all = e.execute("track.duplicate", &json!({"tracks": [keys.0, last.0, vca.0]})).unwrap();
    let ids: Vec<u64> = all["tracks"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
    assert_eq!(names_of(&e, &all["tracks"][1]), (KeyFrom::Track(TrackId(ids[0])), Some(ids[2])));
}

/// A group is its header and its members: the copy has copies of the members, summed on a bus of its
/// own. On the original's bus it would play every member a second time.
#[test]
fn a_duplicated_group_brings_its_members_on_a_bus_of_its_own() {
    let mut e = song();
    e.execute("track.move_to_new_folder", &json!({"tracks": ["Keys", "Last"], "name": "Band"})).unwrap();
    let r = e.execute("track.duplicate", &json!({"tracks": ["Band"]})).unwrap();
    assert_eq!(names(&e), ["Verb", "Band", "Keys", "Last", "Band.dup", "Keys.dup", "Last.dup"]);
    let (band, copy) = (track(&e, "Band"), track(&e, "Band.dup"));
    assert_eq!(r["tracks"], json!([copy.id]));
    assert!(matches!(copy.mixer.input, Route::Bus(_)));
    assert_ne!(copy.mixer.input, band.mixer.input);
    for member in ["Keys", "Last"] {
        assert_eq!(track(&e, member).mixer.output, band.mixer.input);
        let member = track(&e, &format!("{member}.dup"));
        assert_eq!((member.folder, &member.mixer.output), (Some(copy.id), &copy.mixer.input));
    }
    assert_eq!(track(&e, "Keys.dup").mixer.sends[0], track(&e, "Keys").mixer.sends[0], "a send elsewhere stays");
    // Naming a member beside its group changes nothing: it is copied once.
    assert!(e.undo());
    e.execute("track.duplicate", &json!({"tracks": ["Band", "Keys"]})).unwrap();
    assert_eq!(names(&e).len(), 7);
}

/// ADR 0034: only a rack's members play, so a copied member is one, with its zones; a copied rack
/// plays its own members.
#[test]
fn a_copied_rack_member_plays_and_a_copied_rack_plays_its_own_members() {
    let mut e = song();
    let rack = TrackId(e.execute("rack.new", &json!({"tracks": ["Keys"], "name": "Rack"})).unwrap()["rack"].as_u64().unwrap());
    e.execute("rack.zone", &json!({"track": rack.0, "member": "Keys", "key": {"low": 40, "high": 70}})).unwrap();
    e.execute("track.duplicate", &json!({"tracks": ["Keys"]})).unwrap();
    let s = e.session();
    let (_, original) = s.rack_of(track(&e, "Keys")).unwrap();
    let (of, member) = s.rack_of(track(&e, "Keys.dup")).expect("the copy is a member");
    assert_eq!((of.id, &member.key_zone), (rack, &original.key_zone));
    e.execute("track.duplicate", &json!({"tracks": ["Rack"]})).unwrap();
    let s = e.session();
    let copy = track(&e, "Rack.dup");
    let members: Vec<TrackId> = s.rack_members(copy).map(|(t, _)| t.id).collect();
    assert_eq!(members.len(), 2);
    assert!(members.iter().all(|m| s.track(*m).unwrap().folder == Some(copy.id)));
}

/// The rack's macros move the member they are mapped to; its copy sounds alike only when they move it
/// too. A learned controller stays with the original rack: it drives one knob.
#[test]
fn a_racks_macros_move_a_members_copy_and_a_copied_rack_leaves_the_controller() {
    let mut e = song();
    let rack = TrackId(e.execute("rack.new", &json!({"tracks": ["Keys"], "name": "Rack"})).unwrap()["rack"].as_u64().unwrap());
    let keys = id_of(&e, "Keys");
    let source = transit_model::MidiSource { port: "Keys".into(), channel: None, kind: transit_model::SourceKind::Cc, number: 20 };
    let knob = &mut e.session_mut().track_mut(rack).unwrap().rack.as_mut().unwrap().macros[2];
    knob.mappings.push(MacroMapping { track: keys, slot: 0, param: "threshold".into(), max: 0.5, ..MacroMapping::default() });
    knob.midi = Some(source.clone());
    e.execute("track.duplicate", &json!({"tracks": ["Keys"]})).unwrap();
    let mapped = |e: &Engine, rack: &str| {
        let m = &track(e, rack).rack.as_ref().unwrap().macros[2];
        (m.mappings.iter().map(|x| (x.track, x.param.clone(), x.max)).collect::<Vec<_>>(), m.midi.clone())
    };
    let own = |t: TrackId| (t, "threshold".to_string(), 0.5);
    assert_eq!(mapped(&e, "Rack"), (vec![own(keys), own(id_of(&e, "Keys.dup"))], Some(source.clone())));
    e.execute("track.duplicate", &json!({"tracks": ["Rack"]})).unwrap();
    let (mappings, midi) = mapped(&e, "Rack.dup");
    assert_eq!((mappings.len(), midi), (2, None));
    assert!(mappings.iter().all(|m| e.session().track(m.0).unwrap().folder == Some(id_of(&e, "Rack.dup"))));
    assert_eq!(mapped(&e, "Rack").1, Some(source));
}

#[test]
fn a_full_rack_refuses_a_copy_of_a_member_and_nothing_changes() {
    let mut e = song();
    e.execute("rack.new", &json!({"tracks": ["Keys"], "name": "Rack"})).unwrap();
    for _ in 1..transit_model::MAX_RACK_MEMBERS {
        e.execute("track.duplicate", &json!({"tracks": ["Keys"]})).unwrap();
    }
    let (before, pushes) = (e.session().clone(), e.undo_pushes());
    let refused = e.execute("track.duplicate", &json!({"tracks": ["Keys"]})).unwrap_err().to_string();
    assert!(refused.contains("a rack plays at most 16 instruments"), "{refused}");
    assert_eq!(e.session().tracks, before.tracks);
    assert_eq!(e.undo_pushes(), pushes);
}

/// What is looked up by a device's identity (a plug-in's live state) must not find the original's.
#[test]
fn a_copys_devices_have_an_identity_of_their_own() {
    let mut e = song();
    let keys = id_of(&e, "Keys");
    e.session_mut().track_mut(keys).unwrap().midi_effects.push(transit_model::MidiEffectSlot::new("arpeggiator"));
    e.execute("track.duplicate", &json!({"tracks": [keys.0]})).unwrap();
    let uids = |name: &str| {
        let t = track(&e, name);
        let devices = t.mixer.inserts.iter().flatten().chain(&t.instrument).map(|i| i.uid.get());
        devices.chain(t.midi_effects.iter().map(|fx| fx.uid.get())).collect::<Vec<u64>>()
    };
    let (original, copy) = (uids("Keys"), uids("Keys.dup"));
    assert_eq!((original.len(), copy.len()), (3, 3));
    assert!(copy.iter().all(|u| !original.contains(u)), "{original:?} {copy:?}");
}

#[test]
fn a_copy_is_not_armed_or_monitored() {
    let mut e = song();
    let last = id_of(&e, "Last");
    let m = &mut e.session_mut().track_mut(last).unwrap().mixer;
    (m.record_arm, m.input_monitor) = (true, true);
    e.execute("track.duplicate", &json!({"tracks": [last.0]})).unwrap();
    let copy = track(&e, "Last.dup");
    assert!(!copy.mixer.record_arm && !copy.mixer.input_monitor);
    assert!(track(&e, "Last").mixer.record_arm, "the original stays armed");
}

#[test]
fn the_master_is_not_duplicated() {
    let mut e = song();
    let master = match e.session().master() {
        Some(m) => m.id,
        None => e.session_mut().add_track(TrackKind::Master, ChannelFormat::Stereo, None),
    };
    let pushes = e.undo_pushes();
    let err = e.execute("track.duplicate", &json!({"tracks": [master.0]})).unwrap_err().to_string();
    assert!(err.contains("the master track can't be duplicated"), "{err}");
    assert_eq!(e.undo_pushes(), pushes);
    e.execute("track.duplicate", &json!({"tracks": [master.0, id_of(&e, "Last").0]})).unwrap();
    assert_eq!(e.session().tracks.iter().filter(|t| t.kind == TrackKind::Master).count(), 1);
    assert_eq!(names(&e), ["Verb", "Keys", "Last", "Last.dup"]);
}
