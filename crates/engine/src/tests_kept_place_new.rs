//! The placement transaction of a kept pass on new tracks, its admission and freshness checks,
//! and what it reads (ADR 0039 amendment, A.4): new tracks get every default and the pass's
//! channels; a refusal leaves no track; placement reads its audio from validated sources and its
//! MIDI from the folder's own journal, never from the retained plan's paths or a file outside the
//! folder. Every file is written to a test folder; nothing opens a device.

use super::fixture::{Setup, note, refused, tree, write_journal};
use super::scene::{Cause, L, Timing, index, keep, picture, scene, state, stop, track, write_journal_at};
use super::*;
use crate::kept::{NOT_EXCLUSIVE, Refusal, Target, place};
use crate::kept_pass::check::{Damage, Standing, check_raw_records, standing, validate};
use transit_model::{ChannelFormat, Track, TrackKind};

/// A take of `channels` channels of the value `level`, `frames` long, at 48 kHz.
fn write_wav(path: &Path, channels: u16, frames: i64, level: f32) {
    let n = u64::try_from(frames).unwrap();
    let mut bytes = transit_audio_io::wav_float_header(usize::from(channels), 48_000, n).unwrap();
    for _ in 0..n * u64::from(channels) {
        bytes.extend(level.to_le_bytes());
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// A pass on audio tracks of the given names, formats and take channels, and on the MIDI track M,
/// refused because its last track, `Gone`, was deleted before Stop, and retained under `root`.
fn layout(dir: &Path, root: &Path, tracks: &[(&str, &str, u16)]) -> (super::fixture::Kept, Vec<TrackId>) {
    let mut e = Engine::default();
    let mut ids = Vec::new();
    let mut takes = Vec::new();
    for (name, format, channels) in tracks.iter().copied().chain([("Gone", "mono", 1)]) {
        let id = TrackId(e.execute("track.new", &json!({"name": name, "kind": "audio", "format": format})).unwrap()["tracks"][0].as_u64().unwrap());
        let path = dir.join(format!("Audio Files/{name}_01.wav"));
        write_wav(&path, channels, L, 0.5);
        ids.push(id);
        takes.push((id, path));
    }
    let m = track(&mut e, "M", "midi");
    let journal = dir.join("Audio Files/Song_1.midijournal");
    let plan = Recording {
        rate: 48_000,
        takes: takes
            .iter()
            .zip(tracks.iter().copied().chain([("Gone", "mono", 1)]))
            .map(|((t, p), (_, _, c))| crate::io::Take { track: *t, path: p.clone(), channels: usize::from(c) })
            .collect(),
        midi_journal: Some(journal.clone()),
        end: Some(L),
        count_in: Some(0),
        ..Recording::new(0)
    };
    write_journal(&journal, &plan, vec![m], &note(m));
    let gone = ids.pop().unwrap();
    e.execute("track.delete", &json!({"tracks": [gone.0]})).unwrap();
    let events = crate::midi_journal::read(&journal).unwrap().events();
    let sc = super::scene::Scene { e, a: ids[0], m, plan, takes, journal, events, stop: L };
    (keep(sc, root, P), ids)
}

/// The tracks of `s` by name.
fn named<'a>(s: &'a Session, name: &str) -> &'a Track {
    s.tracks
        .iter()
        .find(|t| t.name == name)
        .unwrap_or_else(|| panic!("a track named {name}: {:?}", s.tracks.iter().map(|t| &t.name).collect::<Vec<_>>()))
}

/// A pass whose track is still frozen places whole on new tracks: its audio and its MIDI move, the
/// original tracks are untouched, and the new tracks hold what Stop would have placed on empty
/// tracks.
#[test]
fn place_on_new_tracks_moves_the_whole_pass_with_its_audio() {
    let dir = transit_test_support::TestDir::created("kept-new-tracks");
    let mut k = keep(scene(&dir.join("Takes"), Cause::Frozen, Timing::Plain), &dir.join("Autosave"), P);
    let idx = index(&k.root);
    let (a, m) = (k.e.session().track(k.a).unwrap().clone(), k.e.session().track(k.m).unwrap().clone());
    let placed = place(&mut k.e, &k.root, &idx, P, Target::NewTracks).unwrap();
    let s = k.e.session();
    assert_eq!((s.track(k.a).unwrap(), s.track(k.m).unwrap()), (&a, &m), "the original tracks untouched");
    let (new_a, new_m) = (named(s, "A (kept)").id, named(s, "M (kept)").id);
    assert_eq!(placed.new_tracks, [new_a, new_m]);
    assert_eq!(placed.tracks, [new_a, new_m]);
    // Stop of the same pass on a session whose tracks hold nothing.
    let mut sc = scene(&dir.join("Stop"), Cause::Nothing, Timing::Plain);
    for t in [sc.a, sc.m] {
        sc.e.session_mut().track_mut(t).unwrap().playlists[0].clips.clear();
    }
    stop(&mut sc);
    let rename = |(active, lists): (usize, Vec<(String, Vec<super::scene::Seen>)>)| (active, lists.into_iter().map(|(_, c)| c).collect::<Vec<_>>());
    assert_eq!(rename(picture(s, new_a)), rename(picture(sc.e.session(), sc.a)), "the audio as Stop places it");
    let midi = |s: &Session, t| s.track(t).unwrap().clips().iter().map(|c| (c.start, c.length, format!("{:?}", c.content))).collect::<Vec<_>>();
    assert_eq!(midi(s, new_m), midi(sc.e.session(), sc.m), "the MIDI as Stop places it");
    assert_eq!(s.placed_passes, [P]);
}

/// A track deleted before Stop is no obstacle on new tracks: every member lands, on tracks named
/// after the tracks (a deleted track's name at the refusal is gone, so its take file's), in the
/// pass's order, together, before any master track.
#[test]
fn place_on_new_tracks_for_a_deleted_track() {
    let dir = transit_test_support::TestDir::created("kept-new-deleted");
    let mut k = refused(&dir.join("Takes"), &dir.join("Autosave"), Setup::new(P));
    k.e.execute("track.new", &json!({"name": "Master", "kind": "master", "format": "stereo"})).unwrap();
    let idx = index(&k.root);
    let placed = place(&mut k.e, &k.root, &idx, P, Target::NewTracks).unwrap();
    let names: Vec<&str> = k.e.session().tracks.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["A", "M", "A (kept)", "M (kept)", "B_01 (kept)", "Master 1"]);
    assert_eq!(placed.audio.len(), 2);
    let b = named(k.e.session(), "B_01 (kept)");
    let member = idx.get(P).unwrap().complete[0].1.members[1].outcome;
    let Outcome::Source { id, .. } = member else { panic!("{member:?}") };
    assert!(b.clips().iter().all(|c| matches!(c.content, transit_model::ClipContent::Audio { source, .. } if source == id)));
}

/// A pass refused because no take number was left on its track is refused again on that track,
/// and places on new tracks, where numbers are free.
#[test]
fn place_on_new_tracks_for_exhausted_numbers() {
    let dir = transit_test_support::TestDir::created("kept-new-exhausted");
    let mut k = keep(scene(&dir.join("Takes"), Cause::Exhausted, Timing::Plain), &dir.join("Autosave"), P);
    let idx = index(&k.root);
    let err = place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap_err();
    assert_eq!(err, Refusal::NotPlaced(crate::takes::pass::EXHAUSTED.into()));
    place(&mut k.e, &k.root, &idx, P, Target::NewTracks).unwrap();
    assert_eq!(k.e.session().placed_passes, [P]);
}

/// Place on New Tracks is one step: undo takes away the new tracks, their clips and the placed
/// mark and brings the pending membership back (offered again), with the sources and selection as
/// they were; redo puts the placement back whole; an edit after the undo leaves nothing to redo.
#[test]
fn place_on_new_tracks_undoes_and_redoes_whole() {
    let dir = transit_test_support::TestDir::created("kept-new-undo-redo");
    let mut k = keep(scene(&dir.join("Takes"), Cause::Frozen, Timing::Plain), &dir.join("Autosave"), P);
    k.e.execute("edit.select", &json!({"tracks": [k.a.0]})).unwrap();
    let idx = index(&k.root);
    let before = k.e.session().clone();
    let ids = |s: &Session| s.tracks.iter().map(|t| t.id).collect::<Vec<_>>();
    let placed = place(&mut k.e, &k.root, &idx, P, Target::NewTracks).unwrap();
    let after = k.e.session().clone();
    assert_eq!(placed.new_tracks.len(), 2);
    assert!(placed.new_tracks.iter().all(|t| after.track(*t).is_some_and(|x| !x.clips().is_empty())), "each new track holds the pass");
    assert_eq!(after.edit.selected_tracks, [k.a], "the selection as it was");
    assert_eq!(after.sources, before.sources, "the pass's sources are the kept ones; none added");
    assert_eq!(standing(&after, P, &idx), Standing::Placed);
    assert!(after.unplaced_takes.iter().all(|u| u.pass() != Some(P)));
    assert_eq!(k.e.undo_history().last().map(String::as_str), Some(crate::kept::STEP));

    assert!(k.e.undo());
    let s = k.e.session();
    assert_eq!(ids(s), ids(&before), "no new track");
    assert_eq!((&s.unplaced_takes, &s.placed_passes), (&before.unplaced_takes, &before.placed_passes), "membership back, no mark");
    assert_eq!((&s.sources, &s.edit.selected_tracks), (&before.sources, &before.edit.selected_tracks));
    assert_eq!(s, &before, "the document as before the placement");
    assert_eq!(standing(s, P, &idx), Standing::Offered);

    assert!(k.e.redo());
    assert_eq!(k.e.session(), &after, "the placement back whole");
    assert_eq!(standing(k.e.session(), P, &idx), Standing::Placed);

    assert!(k.e.undo());
    k.e.execute("mix.volume", &json!({"tracks": [k.m.0], "db": -6.0})).unwrap();
    assert_eq!(k.e.redo_label(), None, "an edit after the undo leaves nothing to redo");
    assert!(!k.e.redo());
    assert_eq!(ids(k.e.session()), ids(&before));
    assert_eq!(standing(k.e.session(), P, &idx), Standing::Offered);
}

/// A retry on new tracks refused after some of its tracks were made leaves none of them: the
/// document, its history and what the engine said are as they were.
#[test]
fn a_refused_retry_leaves_no_new_track() {
    let dir = transit_test_support::TestDir::created("kept-new-refused");
    let (mut k, _) = layout(&dir.join("Takes"), &dir.join("Autosave"), &[("A", "mono", 1), ("Wide", "mono", 9)]);
    let idx = index(&k.root);
    let (before, tracks) = (state(&k.e), k.e.session().tracks.len());
    let err = place(&mut k.e, &k.root, &idx, P, Target::NewTracks).unwrap_err();
    assert!(matches!(&err, Refusal::NotPlaced(_)), "{err:?}");
    assert_eq!(k.e.session().tracks.len(), tracks, "no new track");
    assert_eq!(state(&k.e), before);
}

/// A take whose channels no format has refuses the placement on new tracks whole, with the
/// channel-layout reason; a take whose channels one format has gets it although its track had
/// another.
#[test]
fn an_unknown_channel_layout_refuses_new_tracks_whole() {
    let dir = transit_test_support::TestDir::created("kept-new-layout");
    let (mut k, _) = layout(&dir.join("Takes 1"), &dir.join("Autosave 1"), &[("A", "mono", 1), ("Wide", "mono", 9)]);
    let idx = index(&k.root);
    let err = place(&mut k.e, &k.root, &idx, P, Target::NewTracks).unwrap_err();
    assert_eq!(err.to_string(), "Recording kept but not placed: the channel layout of Wide_01.wav is not known.");
    let (mut k, _) = layout(&dir.join("Takes 2"), &dir.join("Autosave 2"), &[("Six", "mono", 6)]);
    let idx = index(&k.root);
    place(&mut k.e, &k.root, &idx, P, Target::NewTracks).unwrap();
    assert_eq!(named(k.e.session(), "Six (kept)").format, ChannelFormat::Surround51);
}

/// New audio tracks keep the take's channels (the track's format at the refusal when it has them)
/// and have every default of a new track: nothing routed, armed, monitored or processed but by
/// default.
#[test]
fn new_tracks_preserve_channels_and_have_safe_defaults() {
    let dir = transit_test_support::TestDir::created("kept-new-defaults");
    let (mut k, ids) = layout(&dir.join("Takes"), &dir.join("Autosave"), &[("Wide", "stereo", 2), ("Mono", "mono", 1)]);
    // Whatever the originals carry is not copied.
    for t in &ids {
        let track = k.e.session_mut().track_mut(*t).unwrap();
        track.mixer.record_arm = true;
        track.mixer.volume_db = -6.0;
    }
    let idx = index(&k.root);
    place(&mut k.e, &k.root, &idx, P, Target::NewTracks).unwrap();
    for (name, format) in [("Wide (kept)", ChannelFormat::Stereo), ("Mono (kept)", ChannelFormat::Mono)] {
        let made = named(k.e.session(), name).clone();
        assert_eq!(made.format, format, "{name}");
        let mut scratch = Session::default();
        let id = scratch.add_track(TrackKind::Audio, format, Some(name));
        let fresh = scratch.track(id).unwrap().clone();
        let seen = Track { id: fresh.id, color: fresh.color, playlists: fresh.playlists.clone(), active_playlist: fresh.active_playlist, ..made };
        assert_eq!(seen, fresh, "{name}: every default");
    }
}

/// New MIDI tracks are Instrument tracks with the default instrument, as `track.new` makes them.
#[test]
fn new_midi_tracks_are_instruments_with_the_default_instrument() {
    let dir = transit_test_support::TestDir::created("kept-new-instrument");
    let mut k = keep(scene(&dir.join("Takes"), Cause::Frozen, Timing::Plain), &dir.join("Autosave"), P);
    let idx = index(&k.root);
    place(&mut k.e, &k.root, &idx, P, Target::NewTracks).unwrap();
    let made = named(k.e.session(), "M (kept)").clone();
    let mut e = Engine::default();
    let id = e.execute("track.new", &json!({"name": "M (kept)", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    let fresh = e.session().track(TrackId(id)).unwrap().clone();
    assert_eq!(made.kind, TrackKind::Instrument);
    assert_eq!(made.instrument.as_ref().map(|i| i.plugin.as_str()), Some(transit_model::DEFAULT_INSTRUMENT));
    let seen = Track { id: fresh.id, color: fresh.color, playlists: fresh.playlists.clone(), active_playlist: fresh.active_playlist, ..made };
    assert_eq!(seen, fresh);
}

/// The facade refuses unless the engine may take an exclusive operation, before reading anything
/// or changing anything.
#[test]
fn kept_placement_requires_exclusive_admission() {
    let dir = transit_test_support::TestDir::created("kept-admission");
    let mut k = keep(scene(&dir.join("Takes"), Cause::Frozen, Timing::Plain), &dir.join("Autosave"), P);
    let idx = index(&k.root);
    k.e.capabilities =
        Some(crate::Capabilities { record_engaged: false, finalizing: false, work_outstanding: false, exclusive_ok: false, rendering: false });
    let before = state(&k.e);
    for target in [Target::Again, Target::NewTracks] {
        let err = place(&mut k.e, &k.root, &idx, P, target).unwrap_err();
        assert_eq!((err.clone(), err.to_string()), (Refusal::NotExclusive, NOT_EXCLUSIVE.to_string()));
        assert_eq!(state(&k.e), before);
    }
}

/// A folder that no longer says what the index says (rewritten since the offer was made, still
/// valid) is not placed: the offer is stale, and nothing changes.
#[test]
fn a_folder_changed_since_its_offer_is_not_placed() {
    let dir = transit_test_support::TestDir::created("kept-stale");
    let mut k = keep(scene(&dir.join("Takes"), Cause::Frozen, Timing::Plain), &dir.join("Autosave"), P);
    let idx = index(&k.root);
    let mut manifest = idx.get(P).unwrap().complete[0].1.clone();
    manifest.kept_at += 1;
    std::fs::write(k.folder.join(KEPT_JSON), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    validate(&k.root, &k.folder, P, k.e.session()).unwrap();
    let before = state(&k.e);
    assert_eq!(place(&mut k.e, &k.root, &idx, P, Target::NewTracks).unwrap_err(), Refusal::NotAvailable(Standing::NotListed));
    assert_eq!(state(&k.e), before);
    place(&mut k.e, &k.root, &index(&k.root), P, Target::NewTracks).unwrap();
}

/// Placement takes nothing from the retained plan's paths and reads no file outside the folder:
/// with the plan pointing at decoy take and journal files that hold other audio and other notes,
/// and the original take file and journal deleted, the pass places from its validated sources and
/// the folder's own journal, exactly as Stop placed the original, and the decoys are untouched.
#[test]
fn placement_reads_no_plan_path_and_no_file_outside_the_folder() {
    let dir = transit_test_support::TestDir::created("kept-no-plan-paths");
    let mut k = keep(scene(&dir.join("Takes"), Cause::Frozen, Timing::Plain), &dir.join("Autosave"), P);
    k.e.session_mut().track_mut(k.a).unwrap().freeze = None;
    let idx = index(&k.root);
    let decoy_take = dir.join("Decoy/Audio Files/A_01.wav");
    write_wav(&decoy_take, 1, 2 * L, 0.9);
    let decoy_journal = dir.join("Decoy/Audio Files/Song_1.midijournal");
    let mut plan: Recording = serde_json::from_slice(&std::fs::read(k.folder.join("recording.json")).unwrap()).unwrap();
    let mut other = note(k.m);
    other[0].frame = 2_000;
    write_journal(&decoy_journal, &plan, vec![k.m], &other);
    plan.takes[0].path = decoy_take.clone();
    plan.midi_journal = Some(decoy_journal.clone());
    std::fs::write(k.folder.join("recording.json"), serde_json::to_vec(&plan).unwrap()).unwrap();
    let decoys = tree(&dir.join("Decoy"));
    std::fs::remove_file(&k.plan.takes[0].path).unwrap();
    std::fs::remove_file(&k.journal).unwrap();
    place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
    let mut sc = scene(&dir.join("Stop"), Cause::Nothing, Timing::Plain);
    stop(&mut sc);
    assert_eq!(picture(k.e.session(), k.a), picture(sc.e.session(), sc.a), "the original audio, not the decoy's");
    assert_eq!(picture(k.e.session(), k.m), picture(sc.e.session(), sc.m), "the folder's notes, not the decoy's");
    assert_eq!(tree(&dir.join("Decoy")), decoys, "the decoys untouched");
}

/// A journal named with a path is never followed, although the file it names is an exact copy of
/// the pass's journal that would pass every later check: the refusal is the name's. The same copy
/// under the folder's own name validates, so only the name refused it.
#[test]
fn a_journal_named_outside_the_folder_is_never_read() {
    let dir = transit_test_support::TestDir::created("kept-hostile-name");
    let k = keep(scene(&dir.join("Takes"), Cause::Frozen, Timing::Plain), &dir.join("Autosave"), P);
    let manifest = index(&k.root).get(P).unwrap().complete[0].1.clone();
    let own = k.folder.join(manifest.journal.as_deref().unwrap());
    let bytes = std::fs::read(&own).unwrap();
    let outside = k.root.join("Song_1.midijournal");
    std::fs::write(&outside, &bytes).unwrap();
    std::fs::remove_file(&own).unwrap();
    let write = |m: &Manifest| std::fs::write(k.folder.join(KEPT_JSON), serde_json::to_vec_pretty(m).unwrap()).unwrap();
    for name in ["../Song_1.midijournal".to_string(), outside.to_string_lossy().into_owned()] {
        write(&Manifest { journal: Some(name.clone()), ..manifest.clone() });
        let Err(Damage(detail)) = validate(&k.root, &k.folder, P, k.e.session()) else { panic!("{name}: refused") };
        assert!(detail.contains("not a journal file name"), "{name}: {detail}");
    }
    write(&manifest);
    std::fs::write(&own, &bytes).unwrap();
    validate(&k.root, &k.folder, P, k.e.session()).unwrap();
}

/// The raw-record check decides on the records alone: a record on a track the header does not
/// name is refused although the manifest lists that track (so the tracks agree) and although
/// `events` would quietly drop it; the same check passes a sound journal whatever the rest of the
/// manifest says, so its verdict depends on no later check.
#[test]
fn raw_records_are_refused_before_any_later_check() {
    let dir = transit_test_support::TestDir::created("kept-raw-records");
    let k = keep(scene(&dir.join("Takes"), Cause::Frozen, Timing::Plain), &dir.join("Autosave"), P);
    let manifest = index(&k.root).get(P).unwrap().complete[0].1.clone();
    let plan: Recording = serde_json::from_slice(&std::fs::read(k.folder.join("recording.json")).unwrap()).unwrap();
    let path = dir.join("raw.midijournal");
    let stray = TrackId(999);
    let mut records = note(k.m).to_vec();
    records.push(crate::midi_journal::Record { track: stray, ..records[0] });
    write_journal_at(&path, &plan, 0, vec![k.m], &records);
    let journal = crate::midi_journal::read(&path).unwrap();
    assert!(journal.events().len() < journal.records.len(), "events would drop the stray record");
    let both = Manifest { midi_tracks: vec![manifest.midi_tracks[0].clone(), NamedTrack { track: stray, name: "Stray".into() }], ..manifest.clone() };
    let Err(Damage(detail)) = check_raw_records(&journal, &both) else { panic!("the stray record is refused") };
    assert!(detail.contains("does not name"), "{detail}");
    // Through the whole check, with every other field agreeing: the raw check is what refuses.
    let own = k.folder.join(manifest.journal.as_deref().unwrap());
    std::fs::copy(&path, &own).unwrap();
    let len = std::fs::metadata(&own).unwrap().len();
    std::fs::write(k.folder.join(KEPT_JSON), serde_json::to_vec_pretty(&Manifest { journal_len: len, ..both }).unwrap()).unwrap();
    let Err(Damage(detail)) = validate(&k.root, &k.folder, P, k.e.session()) else { panic!("refused") };
    assert!(detail.contains("does not name"), "{detail}");
    // A sound journal passes the raw check with a manifest whose other fields are all wrong.
    write_journal_at(&path, &plan, 0, vec![k.m], &note(k.m));
    let sound = crate::midi_journal::read(&path).unwrap();
    let wrong = Manifest { journal_len: 0, journal_complete: false, end: None, midi_stop: None, session_rate: 1, members: Vec::new(), ..manifest };
    check_raw_records(&sound, &wrong).unwrap();
}
