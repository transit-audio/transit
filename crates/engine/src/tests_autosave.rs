//! Tests of the autosave writer, leftovers, crash recovery and retained passes ([`super`]).

use super::*;
use crate::io::open_session;
use serde_json::json;
use transit_audio_io::AudioBuffer;
use transit_model::{ChannelFormat, Clip, TrackKind};

#[test]
fn folders_made_at_the_same_moment_are_never_shared() {
    let root = folder("autosave-unique");
    let all: Vec<Autosave> = (0..40).map(|_| Autosave::create(&root, "Untitled").unwrap()).collect();
    let dirs: std::collections::BTreeSet<_> = all.iter().map(|a| a.dir.clone()).collect();
    assert_eq!(dirs.len(), all.len());
    drop(all);
    let _ = std::fs::remove_dir_all(&root);
}

fn folder(name: &str) -> transit_test_support::TestDir {
    let dir = transit_test_support::TestDir::new(&format!("scratch-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn record(e: &mut Engine, level: f32) {
    let before = e.session_arc();
    let s = e.session_mut();
    let t = match s.tracks.first() {
        Some(t) => t.id,
        None => s.add_track(TrackKind::Audio, ChannelFormat::Mono, None),
    };
    let src = crate::io::add_source(s, "Audio 1_01", AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 4_800]] }, None, FileFormat::Wav);
    let id = s.new_clip_id();
    assert!(crate::edit::place_clip(s, t, Clip::audio(id, "Audio 1_01", src, 0, 0, 4_800)));
    e.push_undo("Record", before);
}

fn levels(e: &Engine) -> Vec<f32> {
    let s = e.session();
    s.sources.iter().map(|src| s.pool.get(src.id).map_or(f32::NAN, |a| a.buffer.channels[0][0])).collect()
}

#[test]
fn saved_audio_is_referenced_and_takes_are_copied_once() {
    let dir = folder("autosave-copies");
    let path = dir.join("Song/Song.transit");
    let mut e = Engine::default();
    record(&mut e, 0.5);
    crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
    record(&mut e, -0.25);
    let mut a = Autosave::create(&dir.join("Autosave"), "Song").unwrap();
    a.write(e.session(), e.path.as_deref(), None).unwrap();
    a.write(e.session(), e.path.as_deref(), None).unwrap();
    assert_eq!(std::fs::read_dir(a.dir.join("Audio Files")).unwrap().count(), 1);
    drop(a);
    let left = leftovers(&dir.join("Autosave"));
    let mut r = Engine::default();
    assert_eq!(recover(&mut r, &left[0]).unwrap().missing, Vec::<String>::new());
    let paths: Vec<_> = r.session().sources.iter().map(|s| (s.path.starts_with("Audio Files/"), s.unsaved)).collect();
    assert_eq!(paths, [(true, false), (false, true)]);
    assert_eq!(levels(&r), [0.5, -0.25]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn audio_above_full_scale_survives_autosave_and_crash_recovery_bit_for_bit() {
    let dir = folder("autosave-overs");
    let hot = vec![1.5f32, -2.0, 0.25, 1.0e3, f32::from_bits(1), -0.0];
    let mut e = Engine::default();
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let src = crate::io::add_source(s, "Hot", AudioBuffer { sample_rate: 48_000, channels: vec![hot.clone()] }, None, FileFormat::Wav);
    let id = s.new_clip_id();
    assert!(crate::edit::place_clip(s, t, Clip::audio(id, "Hot", src, 0, 0, 6)));
    let mut a = Autosave::create(&dir, "Hot").unwrap();
    a.write(e.session(), None, None).unwrap();
    drop(a);
    let left = leftovers(&dir);
    let mut r = Engine::default();
    recover(&mut r, &left[0]).unwrap();
    let got = &r.session().pool.get(r.session().sources[0].id).unwrap().buffer.channels[0];
    assert_eq!(got.iter().map(|s| s.to_bits()).collect::<Vec<_>>(), hot.iter().map(|s| s.to_bits()).collect::<Vec<_>>(), "{got:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn frozen_texture_media_survives_autosave_and_crash_recovery() {
    use transit_dsp::{Plugin, plugins::texture::TextureFx};
    let dir = transit_test_support::TestDir::new("frozen-autosave");
    let mut e = Engine::default();
    e.execute("track.new", &json!({"name": "Pad"})).unwrap();
    let track = e.session().tracks[0].id.0;
    e.execute("mix.insert", &json!({"track": track, "slot": 0, "plugin": "texture"})).unwrap();
    let mut device = TextureFx::new();
    device.prepare(48_000.0, 64, 2);
    let mut audio = vec![vec![0.25; 64]; 2];
    for _ in 0..30 {
        device.process(&mut audio, 64);
    }
    device.set_param("freeze", 1.0);
    device.process(&mut audio, 64);
    let data = device.save_state().unwrap();
    e.execute("mix.insert_state", &json!({"track": track, "slot": 0, "state": transit_model::b64::encode(&data)})).unwrap();
    let mut autosave = Autosave::create(&dir, "Pad").unwrap();
    autosave.write(e.session(), None, None).unwrap();
    autosave.write(e.session(), None, None).unwrap();
    assert_eq!(std::fs::read_dir(autosave.dir.join("Audio Files")).unwrap().count(), 2, "unchanged media is reused");
    drop(autosave);
    let mut recovered = Engine::default();
    assert!(recover(&mut recovered, &leftovers(&dir)[0]).unwrap().missing.is_empty());
    let saved = recovered.session().tracks[0].mixer.inserts[0].as_ref().unwrap().frozen_recording.as_ref().unwrap();
    assert_eq!(saved.data.as_deref(), Some(data.as_slice()));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_disk_backed_source_whose_file_went_missing_is_referenced_not_copied_empty() {
    let dir = folder("autosave-disk");
    std::fs::create_dir_all(&dir).unwrap();
    let take = dir.join("Long_01.wav");
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, 480).unwrap();
    bytes.extend([0u8; 480 * 4]);
    std::fs::write(&take, &bytes).unwrap();
    let mut e = Engine::default();
    let audio = crate::io::disk::open_disk_audio(&take, bytes.len() as u64, 48_000).unwrap();
    crate::io::add_disk_source(e.session_mut(), "Long_01", audio, &take.to_string_lossy());
    std::fs::remove_file(&take).unwrap();
    let mut a = Autosave::create(&dir.join("Autosave"), "Song").unwrap();
    a.write(e.session(), None, None).unwrap();
    assert!(!a.dir.join("Audio Files").exists(), "no empty WAV is written for it");
    let text = std::fs::read_to_string(a.dir.join(SESSION)).unwrap();
    assert!(text.contains("Long_01.wav"), "{text}");
    drop(a);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_take_recorded_after_undo_gets_its_own_copy() {
    let dir = folder("autosave-undo");
    let mut e = Engine::default();
    record(&mut e, 0.5);
    let mut a = Autosave::create(&dir, "Untitled").unwrap();
    a.write(e.session(), None, None).unwrap();
    e.execute("edit.undo", &json!({})).unwrap();
    record(&mut e, -0.25);
    a.write(e.session(), None, None).unwrap();
    drop(a);
    let mut r = Engine::default();
    recover(&mut r, &leftovers(&dir)[0]).unwrap();
    assert_eq!(levels(&r), [-0.25]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_writer_saves_the_newest_change_and_drops_the_folder_when_done() {
    let root = folder("autosave-writer");
    let w = Autosaver::new(root.to_path_buf());
    let mut e = Engine::default();
    for _ in 0..5 {
        record(&mut e, 0.5);
        w.write(e.session_arc(), None, None);
    }
    w.flush().unwrap();
    let file = std::fs::read_dir(&root).unwrap().flatten().map(|d| d.path().join(SESSION)).collect::<Vec<_>>();
    let mut r = Engine::default();
    open_session(&mut r, &file[0].to_string_lossy()).unwrap();
    assert_eq!((file.len(), r.session().sources.len()), (1, 5));
    w.close(false);
    w.flush().unwrap();
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    record(&mut e, 0.5);
    w.write(e.session_arc(), None, None);
    drop(w);
    let mut r = Engine::default();
    recover(&mut r, &leftovers(&root)[0]).unwrap();
    assert_eq!(r.session().sources.len(), 6);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_take_still_recording_at_a_crash_is_placed_on_recovery() {
    use crate::io::Take;
    let dir = folder("autosave-take");
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let track = transit_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let take = root.join(sanitize_name(&e.session().name)).join("Audio Files/Vox_01.wav");
    std::fs::create_dir_all(take.parent().unwrap()).unwrap();
    let audio: Vec<u8> = (0..480).flat_map(|i| (i as f32 / 1000.0).to_le_bytes()).collect();
    std::fs::write(&take, [transit_audio_io::wav_float_header(1, 48_000, 100).unwrap(), audio].concat()).unwrap();
    let plan = Recording {
        start: 48_000,
        pass: None,
        punch: None,
        rate: 48_000,
        takes: vec![Take::new(track, take, 1)],
        midi_journal: None,
        midi_placed: false,
        cycle: None,
        end: None,
        count_in: None,
        pass_id: None,
        punch_in: false,
        press: None,
        latch_id: None,
        press_format: false,
        midi_expected: false,
        midi_tracks: Vec::new(),
        unplaced: None,
        followed: None,
    };
    let clips = |e: &Engine| e.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>();
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan.clone()));
    drop(w);
    let left = leftovers(&root);
    assert!(left[0].recording);
    let mut r = Engine::default();
    recover(&mut r, &left[0]).unwrap();
    assert_eq!(clips(&r), [(48_000, 480)], "all of the take, its last second included");
    discard(&left[0]);
    let w = Autosaver::new(root.clone());
    w.write(r.session_arc(), None, Some(plan));
    drop(w);
    let mut again = Engine::default();
    recover(&mut again, &leftovers(&root)[0]).unwrap();
    assert_eq!((clips(&again), again.session().sources.len()), (vec![(48_000, 480)], 1), "placed once");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recovery_never_writes_a_file_that_isnt_a_take_in_a_take_folder() {
    use crate::io::Take;
    let dir = folder("autosave-hostile-take");
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let track = transit_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let takes = root.join(sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&takes).unwrap();
    let wav = [transit_audio_io::wav_float_header(1, 48_000, 0).unwrap(), vec![0; 4_000]].concat();
    let text = b"not audio at all, but long enough to be mistaken for a header if nobody looked at it ......".repeat(4);
    let files =
        [(takes.join("notes.wav"), text.clone()), (dir.join("Elsewhere/Vox_01.wav"), wav.clone()), (takes.join("../Vox_02.wav"), wav.clone())];
    for (path, bytes) in &files {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    // Only the symlink case below adds to it, and symlinks are a Unix-only part of the test.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut paths: Vec<PathBuf> = files.iter().map(|(p, _)| p.clone()).collect();
    #[cfg(unix)]
    {
        let link = takes.join("Vox_03.wav");
        std::os::unix::fs::symlink(&files[1].0, &link).unwrap();
        paths.push(link);
    }
    let plan = Recording {
        start: 0,
        pass: None,
        punch: None,
        rate: 48_000,
        takes: paths.iter().map(|p| Take::new(track, p.clone(), 1)).collect(),
        midi_journal: None,
        midi_placed: false,
        cycle: None,
        end: None,
        count_in: None,
        pass_id: None,
        punch_in: false,
        press: None,
        latch_id: None,
        press_format: false,
        midi_expected: false,
        midi_tracks: Vec::new(),
        unplaced: None,
        followed: None,
    };
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan));
    drop(w);
    let mut r = Engine::default();
    let skipped = recover(&mut r, &leftovers(&root)[0]).unwrap().missing;
    assert_eq!(skipped.len(), paths.len(), "{skipped:?}");
    assert!(r.session().sources.is_empty());
    for (path, bytes) in &files {
        assert_eq!(&std::fs::read(path).unwrap(), bytes, "{} untouched", path.display());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A leftover of the unsaved session `e` under `root`, whose plan names `journal`.
fn left_with_journal(root: &Path, journal: &Path, placed: bool, e: &Engine) -> Leftover {
    let plan = Recording {
        start: 0,
        pass: None,
        punch: None,
        rate: 48_000,
        takes: Vec::new(),
        midi_journal: Some(journal.to_path_buf()),
        midi_placed: placed,
        cycle: None,
        end: None,
        count_in: None,
        pass_id: None,
        punch_in: false,
        press: None,
        latch_id: None,
        press_format: false,
        midi_expected: false,
        midi_tracks: Vec::new(),
        unplaced: None,
        followed: None,
    };
    let w = Autosaver::new(root.to_path_buf());
    w.write(e.session_arc(), None, Some(plan));
    drop(w);
    let mut left = leftovers(root);
    assert_eq!(left.len(), 1);
    left.remove(0)
}

fn takes_folder(root: &Path) -> PathBuf {
    let dir = root.join(sanitize_name(&Engine::default().session().name)).join("Audio Files");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn journal_with_a_note(path: &Path, track: transit_model::TrackId) {
    use crate::midi_journal::{Header, Latch, Record, Writer};
    let plan = Recording {
        start: 0,
        pass: None,
        punch: None,
        rate: 0,
        takes: Vec::new(),
        midi_journal: None,
        midi_placed: false,
        cycle: None,
        end: None,
        count_in: None,
        pass_id: None,
        punch_in: false,
        press: None,
        latch_id: None,
        press_format: false,
        midi_expected: false,
        midi_tracks: Vec::new(),
        unplaced: None,
        followed: None,
    };
    let latch = Latch { output_frame: 0, position: 0, device_rate: 48_000, session_rate: 48_000 };
    let mut w = Writer::new(path.to_path_buf());
    let on = Record {
        frame: 100,
        track,
        channel: 0,
        approximate: false,
        msg: crate::midi_take::Msg::NoteOn { pitch: 60, velocity: 90 },
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
    };
    let off = Record { frame: 4_900, msg: crate::midi_take::Msg::NoteOff { pitch: 60, velocity: 0 }, ..on };
    w.append(&Header::new(latch, &plan, None, vec![track]), &[on, off], 2).unwrap();
    w.flush().unwrap();
}

#[test]
fn a_journal_the_autosave_already_has_the_clips_of_is_discarded_without_rebuilding() {
    let dir = folder("autosave-journal-placed");
    let root = dir.join("Autosave");
    let journal = takes_folder(&root).join("Song_1.midijournal");
    journal_with_a_note(&journal, transit_model::TrackId(1));
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "midi"})).unwrap();
    let left = left_with_journal(&root, &journal, true, &e);
    assert!(left.midi_placed && left.midi_journal.as_deref() == Some(journal.as_path()));
    let mut r = Engine::default();
    assert_eq!(recover(&mut r, &left).unwrap().midi.unwrap().clips, Vec::new());
    assert!(r.session().tracks[0].clips().is_empty(), "nothing rebuilt");
    assert!(!journal.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_journal_for_a_clip_the_autosave_lacks_is_rebuilt() {
    let dir = folder("autosave-journal-unplaced");
    let root = dir.join("Autosave");
    let journal = takes_folder(&root).join("Song_1.midijournal");
    let mut e = Engine::default();
    let track = transit_model::TrackId(e.execute("track.new", &json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    journal_with_a_note(&journal, track);
    let left = left_with_journal(&root, &journal, false, &e);
    let mut r = Engine::default();
    assert_eq!(recover(&mut r, &left).unwrap().midi.unwrap().clips.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_plan_can_only_name_a_journal_in_a_recording_folder() {
    let dir = folder("autosave-journal-trust");
    let root = dir.join("Autosave");
    let inside = takes_folder(&root);
    let victims = [
        dir.join("Elsewhere/Song_1.midijournal"),
        inside.join("notes.txt"),
        inside.join("../Song_2.midijournal"),
        inside.join("sub/Song_3.midijournal"),
        // Another folder's own copy (a retained pass's) is that folder's alone.
        root.join("Song 1-1/Song_4.midijournal"),
    ];
    for v in &victims {
        std::fs::create_dir_all(v.parent().unwrap()).unwrap();
        std::fs::write(v, b"precious").unwrap();
    }
    for v in &victims {
        let left = left_with_journal(&root, v, false, &Engine::default());
        let mut e = Engine::default();
        let why = recover(&mut e, &left).unwrap().refused.unwrap_or_default();
        assert!(why.contains("not used"), "{}: {why}", v.display());
        discard(&left);
        assert_eq!(std::fs::read(v).unwrap(), b"precious", "{} untouched", v.display());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A.4: a retained pass owns its MIDI. `retain` copies the closed journal, byte for byte, into
/// the retained folder before the plan is published, and the plan names that copy; discarding
/// the retained folder deletes only the copy. A copy that fails publishes nothing and leaves
/// the original as it is.
#[test]
fn a_retained_pass_owns_a_whole_copy_of_its_journal() {
    let dir = folder("autosave-retain-owns-journal");
    let root = dir.join("Autosave");
    let journal = takes_folder(&root).join("Song_1.midijournal");
    journal_with_a_note(&journal, transit_model::TrackId(1));
    let original = std::fs::read(&journal).unwrap();
    let e = Engine::default();
    let plan = Recording { midi_journal: Some(journal.clone()), ..Recording::new(0) };
    let kept = retain(&root, e.session(), None, &plan).unwrap();
    let left = leftovers(&root);
    assert_eq!(left.len(), 1);
    let copy = kept.join("Song_1.midijournal");
    assert_eq!(left[0].dir, kept);
    assert_eq!(left[0].midi_journal.as_deref(), Some(copy.as_path()), "the plan names the folder's own copy");
    assert_eq!(std::fs::read(&copy).unwrap(), original, "the copy is whole");
    assert!(midi_journal_usable(&left[0]), "recovery trusts the owned copy");
    discard(&left[0]);
    assert!(!kept.exists());
    assert_eq!(std::fs::read(&journal).unwrap(), original, "discarding the retained pass leaves the original journal");
    // A journal that cannot be read: nothing is published, the original is left as it is.
    let unreadable = takes_folder(&root).join("Song_2.midijournal");
    std::fs::create_dir_all(unreadable.join("inside")).unwrap();
    let plan = Recording { midi_journal: Some(unreadable.clone()), ..plan };
    assert!(retain(&root, e.session(), None, &plan).is_err());
    assert!(leftovers(&root).is_empty(), "no plan was published");
    assert!(unreadable.join("inside").is_dir());
    assert_eq!(std::fs::read(&journal).unwrap(), original);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unsaved_work_is_offered_once_its_session_closes() {
    let dir = folder("autosave-leftovers");
    let path = dir.join("Song.transit").to_string_lossy().into_owned();
    let root = dir.join("Autosave");
    std::fs::create_dir_all(&dir).unwrap();
    let mut e = Engine::default();
    crate::io::save_session(&mut e, &path).unwrap();
    record(&mut e, 0.5);
    let mut a = Autosave::create(&root, "Song").unwrap();
    a.write(e.session(), e.path.as_deref(), None).unwrap();
    assert!(leftovers(&root).is_empty());
    drop(a);
    let left = leftovers(&root);
    assert_eq!((left.len(), left[0].name.as_str(), left[0].origin.as_deref()), (1, "Song", Some(path.as_str())));
    let mut r = Engine::default();
    recover(&mut r, &left[0]).unwrap();
    assert!(r.is_dirty());
    // The save comes after the autosave, so its file must be newer. File times are only as fine
    // as the kernel tick (10 ms at HZ=100), and a save in the autosave's tick keeps the autosave
    // offered on purpose (the test below), so the autosave is dated before the save here rather
    // than left to the clock (E60).
    std::fs::File::options().write(true).open(left[0].dir.join(SESSION)).unwrap().set_modified(SystemTime::UNIX_EPOCH).unwrap();
    r.execute("session.save", &json!({})).unwrap();
    assert!(leftovers(&root).is_empty());
    assert!(!left[0].dir.exists());
    let mut reopened = Engine::default();
    open_session(&mut reopened, &path).unwrap();
    assert_eq!(levels(&reopened), [0.5]);
    Autosave::create(&root, "Song").unwrap().discard();
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn work_autosaved_within_the_saves_timestamp_tick_is_still_offered() {
    let dir = folder("autosave-same-tick");
    let path = dir.join("Song.transit");
    let root = dir.join("Autosave");
    std::fs::create_dir_all(&dir).unwrap();
    let mut e = Engine::default();
    crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
    record(&mut e, 0.5);
    let mut a = Autosave::create(&root, "Song").unwrap();
    a.write(e.session(), e.path.as_deref(), None).unwrap();
    // Coarse file times: the save and the autosave carry the very same modification time.
    let time = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::fs::File::options().write(true).open(a.dir.join(SESSION)).unwrap().set_modified(time).unwrap();
    drop(a);
    assert_eq!(leftovers(&root).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A process that spawns another while a folder is locked hands the child a copy of the lock's
/// descriptor until the child's exec closes it. On Linux and macOS (`flock`) the lock belongs to
/// the open file both copies share, so closing ours did not release it while the child's copy
/// was open: a scan right after the session let go skipped the folder. The copy is made here
/// with `try_clone`, which shares the open file exactly as a forked child does.
#[test]
fn a_folder_let_go_is_offered_while_a_spawned_child_still_holds_a_copy_of_its_lock() {
    let root = folder("autosave-lock-copy");
    let mut a = Autosave::create(&root, "Song").unwrap();
    a.write(&Session::default(), None, None).unwrap();
    let copy = a.lock.as_ref().unwrap().try_clone().unwrap();
    assert!(leftovers(&root).is_empty(), "an open session's folder is never offered");
    drop(a);
    assert_eq!(leftovers(&root).len(), 1, "the lock went with the session, whatever copies of its descriptor remain");
    drop(copy);
    let _ = std::fs::remove_dir_all(&root);
}
