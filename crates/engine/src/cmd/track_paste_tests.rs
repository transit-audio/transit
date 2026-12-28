use super::super::track_copy::tests::{assert_same_content, clip_of, id_of, names, song, track};
use super::*;
use transit_model::{ChannelFormat, KeySource, Tap};

fn copy_track(e: &mut Engine, names: &[&str]) {
    e.execute("track.copy", &json!({"tracks": names})).unwrap();
}

fn paste_below(e: &mut Engine, below: &str) -> TrackId {
    TrackId(e.execute("track.paste", &json!({"below": below})).unwrap()["tracks"][0].as_u64().unwrap())
}

#[test]
fn a_pasted_track_holds_everything_the_copied_one_held_below_the_target_in_one_undo_step() {
    let mut e = song();
    let pushes = e.undo_pushes();
    copy_track(&mut e, &["Keys"]);
    assert_eq!(e.undo_pushes(), pushes, "a copy is not an undo step");
    let pasted = paste_below(&mut e, "Last");
    assert_eq!(e.undo_pushes(), pushes + 1);
    assert_eq!(names(&e), ["Verb", "Keys", "Last", "Keys 1"]);
    assert_same_content(track(&e, "Keys"), e.session().track(pasted).unwrap());
    assert_eq!(e.session().edit.selected_tracks, [pasted]);
    assert_ne!(clip_of(&e, "Keys").id, clip_of(&e, "Keys 1").id);
    assert!(e.undo());
    assert_eq!(names(&e), ["Verb", "Keys", "Last"]);
}

#[test]
fn a_paste_has_the_tracks_as_they_were_copied_also_after_they_were_changed_or_deleted() {
    let mut e = song();
    let clip = clip_of(&e, "Keys").id;
    e.session_mut().edit.values.insert(format!("clip_fx.{}.gain", clip.0), -6.0);
    let was = track(&e, "Keys").clone();
    copy_track(&mut e, &["Keys"]);
    e.execute("mix.volume", &json!({"track": "Keys", "db": 3.0})).unwrap();
    e.execute("track.delete", &json!({"tracks": ["Keys", "Verb"]})).unwrap();
    let pasted = paste_below(&mut e, "Last");
    assert_eq!(names(&e), ["Last", "Keys"], "its name is free again");
    assert_same_content(&was, e.session().track(pasted).unwrap());
    let id = clip_of(&e, "Keys").id;
    assert_eq!(e.session().edit.values.get(&format!("clip_fx.{}.gain", id.0)), Some(&-6.0));
}

#[test]
fn a_paste_without_a_target_goes_below_the_last_selected_track_and_never_below_the_master() {
    let mut e = song();
    copy_track(&mut e, &["Last"]);
    let (verb, keys) = (id_of(&e, "Verb"), id_of(&e, "Keys"));
    e.execute("edit.select", &json!({"tracks": [keys.0, verb.0]})).unwrap();
    e.execute("track.paste", &json!({})).unwrap();
    assert_eq!(names(&e), ["Verb", "Keys", "Last 1", "Last"]);
    let master = e.session_mut().add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    e.execute("track.paste", &json!({"below": master.0})).unwrap();
    assert_eq!(e.session().tracks.last().unwrap().id, master);
}

#[test]
fn several_copied_tracks_are_pasted_together_in_session_order_and_name_each_other() {
    let mut e = song();
    let last = id_of(&e, "Last");
    let keys = id_of(&e, "Keys");
    let key = KeySource { from: KeyFrom::Track(last), tap: Tap::Pre };
    e.session_mut().track_mut(keys).unwrap().mixer.inserts[0].as_mut().unwrap().key = Some(key);
    copy_track(&mut e, &["Last", "Keys"]);
    let first = paste_below(&mut e, "Verb");
    assert_eq!(first, id_of(&e, "Keys 1"), "the reply names the top one first, whatever order was asked for");
    assert_eq!(names(&e), ["Verb", "Keys 1", "Last 1", "Keys", "Last"]);
    let key = track(&e, "Keys 1").mixer.inserts[0].as_ref().unwrap().key.unwrap();
    assert_eq!(key.from, KeyFrom::Track(id_of(&e, "Last 1")));
}

#[test]
fn a_paste_into_a_group_goes_through_its_bus_and_a_paste_out_of_it_goes_to_main() {
    let mut e = song();
    e.execute("track.move_to_new_folder", &json!({"tracks": ["Keys"], "name": "Band"})).unwrap();
    let band = id_of(&e, "Band");
    let bus = track(&e, "Band").mixer.input.clone();
    copy_track(&mut e, &["Last"]);
    paste_below(&mut e, "Keys");
    let t = track(&e, "Last 1");
    assert_eq!((t.folder, &t.mixer.output), (Some(band), &bus));
    copy_track(&mut e, &["Keys"]);
    paste_below(&mut e, "Last");
    let t = track(&e, "Keys 1");
    assert_eq!((t.folder, &t.mixer.output), (None, &Route::Main));
    // A group is never pasted into a group.
    copy_track(&mut e, &["Band"]);
    let copy = paste_below(&mut e, "Keys");
    let copy = e.session().track(copy).unwrap();
    assert_eq!(copy.folder, None);
    assert_ne!(copy.mixer.input, bus, "on a bus of its own");
}

/// An undo gives numbers back, so a later bus or track can have the number the copy names.
#[test]
fn a_reference_whose_number_was_given_out_again_does_not_name_the_new_thing() {
    let mut e = song();
    let r = e.execute("track.new", &json!({"kind": "audio", "name": "Kick"})).unwrap();
    let kick = TrackId(r["tracks"][0].as_u64().unwrap());
    let keys = id_of(&e, "Keys");
    e.session_mut().track_mut(keys).unwrap().mixer.inserts[0].as_mut().unwrap().key = Some(KeySource { from: KeyFrom::Track(kick), tap: Tap::Pre });
    copy_track(&mut e, &["Keys"]);
    while e.session().track(kick).is_some() {
        assert!(e.undo());
    }
    // The same kind and name: only the number's history tells the two apart.
    let r = e.execute("track.new", &json!({"kind": "audio", "name": "Kick"})).unwrap();
    assert_eq!(r["tracks"][0].as_u64(), Some(kick.0), "the number is used again");
    paste_below(&mut e, "Last");
    let key = track(&e, "Keys 1").mixer.inserts[0].as_ref().unwrap().key.unwrap();
    let KeyFrom::Track(from) = key.from else { panic!("{key:?}") };
    assert!(e.session().track(from).is_none(), "not the new Kick: {from:?}");
}

/// Undone and redone, a thing has its number back: the copy still names it.
#[test]
fn a_reference_survives_an_undo_and_a_redo() {
    let mut e = song();
    let r = e.execute("track.new", &json!({"kind": "audio", "name": "Kick"})).unwrap();
    let kick = TrackId(r["tracks"][0].as_u64().unwrap());
    let keys = id_of(&e, "Keys");
    e.session_mut().track_mut(keys).unwrap().mixer.inserts[0].as_mut().unwrap().key = Some(KeySource { from: KeyFrom::Track(kick), tap: Tap::Pre });
    copy_track(&mut e, &["Keys"]);
    assert!(e.undo());
    assert!(e.session().track(kick).is_none());
    assert!(e.redo());
    paste_below(&mut e, "Last");
    let key = track(&e, "Keys 1").mixer.inserts[0].as_ref().unwrap().key.unwrap();
    assert_eq!(key.from, KeyFrom::Track(kick));
}

/// A rack that has the number of the folder the track was in is another folder.
#[test]
fn a_paste_into_a_rack_with_the_old_folders_number_joins_it() {
    let mut e = song();
    let pushes = e.undo_pushes();
    let r = e.execute("track.move_to_new_folder", &json!({"tracks": ["Keys"], "name": "Band"})).unwrap();
    assert_eq!(e.undo_pushes(), pushes + 1);
    let band = id_of(&e, "Band");
    copy_track(&mut e, &["Keys"]);
    assert!(e.undo());
    let rack = TrackId(e.execute("rack.new", &json!({"tracks": ["Keys"], "name": "Rack"})).unwrap()["rack"].as_u64().unwrap());
    assert_eq!(rack, band, "the number is used again: {r}");
    let pasted = paste_below(&mut e, "Keys");
    let rack = track(&e, "Rack");
    assert!(rack.rack.as_ref().unwrap().member(pasted).is_some(), "a member, so it plays");
    assert_eq!(e.session().track(pasted).unwrap().mixer.output, rack.mixer.input);
}

/// Only the copied tracks are moved to the new tempo: another one that was in the session then
/// cannot refuse the paste.
#[test]
fn a_deleted_tracks_short_loop_does_not_refuse_a_paste_after_a_tempo_change() {
    let mut e = song();
    copy_track(&mut e, &["Last"]);
    let held = e.clipboard.whole_tracks.as_mut().unwrap();
    let doc = std::sync::Arc::make_mut(&mut held.doc);
    let keys = doc.track_by_name("Keys").unwrap().id;
    doc.track_mut(keys).unwrap().playlists[0].clips[0].looping = Some(transit_model::ClipLoop { start: 0, end: transit_model::MIN_CYCLE });
    e.execute("track.delete", &json!({"tracks": ["Keys"]})).unwrap();
    e.execute("event.tempo", &json!({"bpm": 240.0})).unwrap();
    paste_below(&mut e, "Last");
    assert_eq!(names(&e), ["Verb", "Last", "Last 1"]);
}

#[test]
fn a_paste_after_a_tempo_change_keeps_its_clips_on_their_bars() {
    let mut e = song();
    let r = e.execute("track.duplicate", &json!({"tracks": ["Keys"]})).unwrap();
    let dup = TrackId(r["tracks"][0].as_u64().unwrap());
    let t = e.session_mut().track_mut(dup).unwrap();
    t.playlists[0].clips[0].start = 96_000;
    copy_track(&mut e, &["Keys.dup"]);
    e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
    let pasted = paste_below(&mut e, "Last");
    let clip = |t: &Track| (t.clips()[0].start, t.clips()[0].length);
    assert_ne!(clip(track(&e, "Keys.dup")).0, 96_000, "the tempo change moved the clip");
    assert_eq!(clip(e.session().track(pasted).unwrap()), clip(track(&e, "Keys.dup")));
}

#[test]
fn a_pasted_hardware_insert_is_on_only_when_its_send_path_is_free() {
    let mut e = song();
    let last = id_of(&e, "Last");
    e.session_mut().track_mut(last).unwrap().mixer.inserts[0] = Some(transit_model::Insert::hardware("Out 3-4", "In 3-4"));
    let disabled = |e: &Engine, name: &str| track(e, name).mixer.inserts[0].as_ref().unwrap().hardware.as_ref().unwrap().disabled.clone();
    copy_track(&mut e, &["Last"]);
    paste_below(&mut e, "Verb");
    assert_eq!(disabled(&e, "Last 1").as_deref(), Some("send path in use by Last"));
    assert_eq!(disabled(&e, "Last"), None, "the original keeps it, though it is below the copy");
    e.execute("track.delete", &json!({"tracks": ["Last", "Last 1"]})).unwrap();
    paste_below(&mut e, "Verb");
    assert_eq!(disabled(&e, "Last"), None, "the path is free");
}

#[test]
fn a_copied_track_and_copied_clips_replace_each_other_and_a_new_session_drops_the_track() {
    let mut e = song();
    assert!(e.execute("track.paste", &json!({})).unwrap_err().to_string().contains("no track has been copied"));
    copy_track(&mut e, &["Keys"]);
    let clip = clip_of(&e, "Keys");
    e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": clip.start, "end": clip.start + clip.length})).unwrap();
    assert!(e.clipboard.whole_tracks.is_none(), "the last copy is the one that pastes");
    copy_track(&mut e, &["Keys"]);
    assert!(e.execute("edit.paste", &json!({"tracks": ["Last"], "at": 0})).is_err());
    e.replace_session(Session::default());
    assert!(e.execute("track.paste", &json!({})).is_err());
}

#[test]
fn audio_deleted_from_the_session_comes_back_with_the_paste() {
    let mut e = song();
    let last = id_of(&e, "Last");
    let audio =
        std::sync::Arc::new(transit_model::SourceAudio::new(transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 100]] }));
    let s = e.session_mut();
    let id = SourceId(s.alloc());
    s.sources.push(transit_model::Source {
        id,
        name: "Take".into(),
        path: "Audio Files/Take.wav".into(),
        channels: 1,
        frames: 100,
        sample_rate: 48_000,
        format: transit_audio_io::FileFormat::Wav,
        time_reference: 0,
        unsaved: false,
        disk: false,
    });
    s.pool.insert(id, std::sync::Arc::clone(&audio));
    let clip = s.new_clip_id();
    assert!(crate::edit::place_clip(s, last, transit_model::Clip::audio(clip, "Take", id, 0, 0, 100)));
    copy_track(&mut e, &["Last"]);
    let source = |e: &Engine, t: TrackId| e.session().track(t).unwrap().clips()[0].source().unwrap();
    let pasted = paste_below(&mut e, "Last");
    assert_eq!(source(&e, pasted), id, "audio that is here is shared, not doubled");
    e.execute("track.delete", &json!({"tracks": [last.0, pasted.0]})).unwrap();
    let s = e.session_mut();
    s.sources.retain(|x| x.id != id);
    s.pool.remove(id);
    let pasted = paste_below(&mut e, "Keys");
    let here = source(&e, pasted);
    assert!(std::sync::Arc::ptr_eq(e.session().pool.get(here).unwrap(), &audio));
    assert!(e.session().source(here).unwrap().unsaved, "written again on save");
}
