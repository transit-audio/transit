//! Unsaved work outlives a crash or an exit without Quit and is offered at the next launch.
//! Ported from the retired legacy UI's `recovery` tests (#177): the engine and autosave behavior
//! is shared, so the headless parts run on `StudioApp`.

use crate::{Services, StudioApp};
use serde_json::json;
use std::path::Path;
use transit_engine::autosave::leftovers;

fn folder(name: &str) -> transit_test_support::TestDir {
    let dir = transit_test_support::TestDir::new(&format!("scratch-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn autosaved(root: &Path) -> String {
    let folders = std::fs::read_dir(root).into_iter().flatten().flatten();
    folders.map(|d| std::fs::read_to_string(d.path().join("session.transit")).unwrap_or_default()).collect()
}

fn launch(root: &Path) -> StudioApp {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    app.autosave_dir = Some(root.to_path_buf());
    app.leftovers = leftovers(root);
    app
}

#[test]
fn an_exit_without_quit_offers_unsaved_changes_at_the_next_launch() {
    let dir = folder("recovery-quit");
    let root = dir.join("Autosave");
    let path = dir.join("Song.transit");
    let mut first = launch(&root);
    first.run("session.save_as", json!({"path": path})).unwrap();
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    drop(first);

    let mut next = launch(&root);
    assert_eq!(next.leftovers.len(), 1, "the next launch is offered the unsaved work");
    let left = next.leftovers[0].clone();
    next.recover(&left);
    let e = &next.engine;
    assert!(e.session().track_by_name("Vocal").is_some() && e.is_dirty());
    assert_eq!(e.path, Some(path.to_string_lossy().into_owned()));
    assert!(leftovers(&root).is_empty());
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    next.run("session.save", json!({})).unwrap();
    // The save closed the folder on the writer thread; `flush` returns once that job is done.
    next.autosaver.as_ref().expect("the recovered session has an autosaver").flush().unwrap();
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn every_change_is_autosaved_within_a_second() {
    let dir = folder("recovery-changes");
    let root = dir.join("Autosave");
    let mut app = launch(&root);
    for name in ["Vocal", "Bass"] {
        app.run("track.new", json!({"name": name})).unwrap();
        app.autosave_changes();
        // `flush` returns when the writer thread has written what was handed over: it waits on the
        // thread's own completion signal, not on the clock (E62).
        app.autosaver.as_ref().expect("a change hands a write to the autosaver").flush().unwrap();
        assert!(autosaved(&root).contains(name), "{name}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recovering_keeps_the_unsaved_work_it_replaces() {
    let dir = folder("recovery-replace");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    let left = leftovers(&root);
    assert_eq!((left.len(), left[0].name.as_str(), left[0].origin.as_deref()), (1, "Untitled", None));
    let mut next = launch(&root);
    next.run("track.new", json!({"name": "Drums"})).unwrap();
    next.recover(&left[0]);
    assert!(next.engine.session().track_by_name("Vocal").is_some() && next.engine.path.is_none());
    let kept = leftovers(&root);
    assert_eq!(kept.len(), 1);
    let mut third = launch(&root);
    third.recover(&kept[0]);
    assert!(third.engine.session().track_by_name("Drums").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// ADR 0052 decision 18.2 (slice 11): a take recorded wholly before bar 1 is a clip in the
/// pre-count zone, and crash recovery brings it back there with its audio, also after Save As.
/// Before slice 11 it was an unplaced take.
#[test]
fn recovering_an_early_take_keeps_its_clip_in_the_zone_and_its_audio_after_saving() {
    let dir = folder("recovery-early-take");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    let track = first.engine.session().track_by_name("Vocal").unwrap().id;
    let path = root.join("Untitled/Audio Files/Vocal_01.wav");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, 480).unwrap();
    bytes.extend((0..480).flat_map(|_| 0.25_f32.to_le_bytes()));
    std::fs::write(&path, bytes).unwrap();
    let plan = transit_engine::io::Recording::new(-960);
    assert_eq!(first.place_takes(&plan, vec![(track, path)], -480, 1).len(), 1);
    first.close_autosave();
    drop(first);
    let left = leftovers(&root);
    assert_eq!(left.len(), 1);
    let mut next = launch(&root);
    next.recover(&left[0]);
    assert!(next.engine.session().unplaced_takes.is_empty());
    assert_eq!(next.engine.session().sources.len(), 1);
    let clip = |app: &StudioApp| app.engine.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>();
    assert_eq!(clip(&next), [(-960, 480)], "where it was recorded");
    let saved = dir.join("Saved/Song.transit");
    next.run("session.save_as", json!({"path": saved})).unwrap();
    next.close_autosave();
    let s = next.engine.session();
    assert_eq!(clip(&next), [(-960, 480)]);
    assert!(saved.parent().unwrap().join(&s.sources[0].path).is_file());
    assert_eq!(s.pool.get(s.sources[0].id).unwrap().frames(), 480);
}

#[test]
fn closing_the_session_or_quitting_drops_its_autosave() {
    let dir = folder("recovery-close");
    let root = dir.join("Autosave");
    for end in ["session.close", "app.quit"] {
        let mut first = launch(&root);
        first.run("track.new", json!({"name": "Vocal"})).unwrap();
        first.close_autosave();
        let mut next = launch(&root);
        let left = next.leftovers[0].clone();
        next.recover(&left);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1, "{end}");
        next.run(end, json!({})).unwrap();
        next.close_autosave();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0, "{end}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn quitting_while_recording_keeps_the_take_for_the_next_launch() {
    let dir = folder("recovery-recording");
    let root = dir.join("Autosave");
    let mut app = launch(&root);
    app.run("track.new", json!({"name": "Vocal"})).unwrap();
    crate::host::testing::set_guard_recording(&mut app, true);
    assert!(app.run("app.quit", json!({})).is_err(), "Quit waits for the take on the run path");
    app.quit_requested = true;
    app.close_autosave();
    assert!(!app.engine.transport.recording);
    assert_eq!(leftovers(&root).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Ported from the legacy `bounce` tests (#177): while a bounce holds its own copy of the session,
/// a session-replacing command is refused, and Quit cancels the bounce.
#[test]
fn the_session_cannot_be_replaced_while_it_bounces() {
    let dir = folder("bounce-refuses");
    let mut app = StudioApp::new(transit_engine::demo::demo_engine(), None, Services::default());
    app.open_bounce();
    let form = app.finish.bounce_form.as_mut().expect("the bounce form opens");
    form.range = crate::finish::BounceRange::Whole;
    form.path = dir.join("Mix.wav").to_string_lossy().into_owned();
    app.start_bounce().unwrap();
    assert!(app.finish.job.is_some(), "{}", app.status);
    let before = app.engine.session().name.clone();
    for id in ["session.new", "session.open", "session.close", "session.revert"] {
        assert!(app.run(id, json!({})).is_err(), "{id}");
        assert_eq!(app.status, "Finish or cancel the export first");
        assert_eq!(app.engine.session().name, before, "{id}");
    }
    app.run("app.quit", json!({})).unwrap();
    assert!(app.finish.job.is_none(), "Quit cancels the bounce");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Ported from the legacy `a_panic_in_a_frame_autosaves_and_the_app_carries_on` (#177).
#[test]
fn a_panic_in_a_frame_autosaves_and_the_app_carries_on() {
    let dir = folder("recovery-panic");
    let root = dir.join("Autosave");
    let mut app = launch(&root);
    app.run("track.new", json!({"name": "Vocal"})).unwrap();
    app.guarded(|_| std::panic::panic_any("a bug in a frame"));
    assert!(app.status.contains("autosaved"), "{}", app.status);
    app.guarded(|app| {
        app.run("track.new", json!({"name": "Bass"})).unwrap();
    });
    assert!(app.engine.session().track_by_name("Bass").is_some());
    app.autosaver.as_ref().unwrap().flush().unwrap();
    drop(app);
    let left = leftovers(&root);
    assert_eq!(left.len(), 1);
    let mut next = launch(&root);
    next.recover(&left[0]);
    assert!(next.engine.session().track_by_name("Vocal").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// What a recovered pass looked like: its tracks, the count-in and start of its plan, and the loop
/// it cycled over, if any.
struct Pass {
    tracks: usize,
    start: i64,
    count_in: i64,
    cycle: Option<transit_time::Range>,
}

/// A recovered MIDI take, from a journal of a recording that ran after a count-in of half a second,
/// with a note-on at each of `offsets` (samples from the latch); the status line after recovery.
fn recovered_status(name: &str, offsets: &[i64]) -> String {
    recovered(name, &Pass { tracks: 1, start: 0, count_in: 24_000, cycle: None }, offsets).0
}

/// The status line after recovering `pass`, with a note-on at each of `offsets` on EVERY track, and
/// the number of clips the session holds afterward.
fn recovered(name: &str, pass: &Pass, offsets: &[i64]) -> (String, usize) {
    use transit_engine::midi_journal::{Header, Latch, Record, Writer};
    use transit_engine::midi_take::Msg;
    let dir = folder(name);
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    for n in 0..pass.tracks {
        first.run("track.new", json!({"kind": "midi", "name": format!("Keys{n}")})).unwrap();
    }
    let tracks: Vec<_> = (0..pass.tracks).map(|n| first.engine.session().track_by_name(&format!("Keys{n}")).unwrap().id).collect();
    first.close_autosave();
    drop(first);
    let mut left = leftovers(&root).remove(0);
    let journal = root.join("Untitled/Audio Files/Keys.midijournal");
    std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
    let plan = transit_engine::io::Recording { count_in: Some(pass.count_in), cycle: pass.cycle, ..transit_engine::io::Recording::new(pass.start) };
    let latch = Latch { output_frame: 100_000, position: pass.start, device_rate: 48_000, session_rate: 48_000 };
    let h = Header::new(latch, &plan, pass.cycle, tracks.clone());
    let mut records = Vec::new();
    for (k, track) in tracks.iter().enumerate() {
        for (i, off) in offsets.iter().enumerate() {
            let frame = u64::try_from(100_000 + off).unwrap();
            let pitch = 60 + u8::try_from(i + 10 * k).unwrap();
            let on = Record {
                frame,
                track: *track,
                channel: 0,
                approximate: false,
                msg: Msg::NoteOn { pitch, velocity: 90 },
                lead: 0,
                tempo_shift: 0,
                unmapped: false,
                press: false,
            };
            records.push(on);
            records.push(Record { frame: frame + 4_000, msg: Msg::NoteOff { pitch, velocity: 0 }, ..on });
        }
    }
    records.sort_by_key(|r| r.frame);
    let mut w = Writer::new(journal.clone());
    w.append(&h, &records, records.len()).unwrap();
    w.flush().unwrap();
    left.midi_journal = Some(journal);
    let mut next = launch(&root);
    next.recover(&left);
    let status = next.status.to_string();
    let clips = next.engine.session().tracks.iter().map(|t| t.clips().len()).sum();
    let _ = std::fs::remove_dir_all(&dir);
    (status, clips)
}

/// Recovery says how many notes played before the count-in started were left out, in the words a
/// normal Stop uses (#704); with none left out it says nothing of the kind.
#[test]
fn a_recovered_take_says_how_many_notes_before_the_count_in_were_left_out() {
    let said = recovered_status("recovery-before-count-in", &[-36_000, -30_000, -12_000, 12_000]);
    assert!(said.contains("1 recovered MIDI clip from the interrupted recording"), "{said}");
    assert!(said.ends_with("; 2 notes played before recording began were not recorded."), "{said}");
    let said = recovered_status("recovery-no-early-notes", &[-12_000, 12_000]);
    assert!(said.contains("1 recovered MIDI clip") && !said.contains("not recorded"), "{said}");
}

/// A cycle recording recovers through the same count: early notes before the count-in are left out.
#[test]
fn a_recovered_cycle_take_counts_its_early_notes() {
    let pass = Pass { tracks: 1, start: 0, count_in: 24_000, cycle: Some(transit_time::Range::new(0, 96_000)) };
    let (said, _) = recovered("recovery-cycle-early", &pass, &[-36_000, 12_000]);
    assert!(said.ends_with("; 1 note played before recording began was not recorded."), "{said}");
}

/// Two tracks recording: the count is the total, as at a normal Stop (one early note on each is 2).
#[test]
fn a_recovered_take_on_two_tracks_counts_the_early_notes_of_both() {
    let pass = Pass { tracks: 2, start: 0, count_in: 24_000, cycle: None };
    let (said, clips) = recovered("recovery-two-tracks-early", &pass, &[-36_000, 12_000]);
    assert_eq!(clips, 2, "one clip per track");
    assert!(said.ends_with("; 2 notes played before recording began were not recorded."), "{said}");
}

/// A pickup inside a count-in that reaches before bar 1 is a recorded note, not an early one.
#[test]
fn a_recovered_pickup_in_the_pre_count_zone_counts_nothing() {
    let pass = Pass { tracks: 1, start: 0, count_in: 96_000, cycle: None };
    let (said, clips) = recovered("recovery-pre-count-pickup", &pass, &[-48_000, 12_000]);
    assert_eq!(clips, 1);
    assert!(said.contains("1 recovered MIDI clip") && !said.contains("not recorded"), "{said}");
}

/// An autosave this build cannot read says why once, in the recovery sentence: no second opener
/// ("Could not open ...") and no path into the private autosave folder (#719).
#[test]
fn recovering_an_unreadable_autosave_says_the_reason_once_without_the_folder() {
    let dir = folder("recovery-unreadable");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    first.run("session.save_as", json!({"path": dir.join("Song.transit")})).unwrap();
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    drop(first);

    let mut next = launch(&root);
    let left = next.leftovers[0].clone();
    let file = left.dir.join("session.transit");
    let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    v["name"] = json!({"structured": "where a string was"});
    std::fs::write(&file, v.to_string()).unwrap();
    next.recover(&left);
    let said = next.status.clone();
    assert!(said.starts_with("Couldn't recover “Song”: this file is a transit session (format version "), "{said}");
    assert_eq!(said.matches("may have been saved by a different build").count(), 1, "{said}");
    assert!(!said.contains("Could not open"), "{said}");
    let folder_name = left.dir.file_name().unwrap().to_string_lossy().into_owned();
    assert!(!said.contains(&folder_name) && !said.contains("session.transit"), "{said}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A recovery that succeeds although a copy in the crash folder cannot be read (its audio existed
/// only in memory, and the copy is damaged): the host writes the recovered document's autosave and
/// then releases the crash folder. The new autosave holds the copy's bytes in its own folder, so
/// releasing the old one deletes nothing it names.
#[test]
fn an_unreadable_copy_outlives_the_release_of_its_crash_folder() {
    let dir = folder("recovery-unreadable-copy");
    let root = dir.join("Autosave");
    let mut first = launch(&root);
    let buf = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 480]] };
    transit_engine::io::add_source(first.engine.session_mut(), "Keys", buf, None, transit_audio_io::FileFormat::Wav);
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    drop(first);

    let mut next = launch(&root);
    let left = next.leftovers[0].clone();
    let copies: Vec<_> = std::fs::read_dir(left.dir.join("Audio Files")).unwrap().flatten().map(|f| f.path()).collect();
    assert_eq!(copies.len(), 1, "the autosave copied the audio held only in memory");
    let damaged = b"RIFF but not a wave file anyone can decode".to_vec();
    std::fs::write(&copies[0], &damaged).unwrap();
    next.recover(&left);
    assert!(next.status.contains("1 audio file is missing or unreadable"), "{}", next.status);
    assert!(!left.dir.exists(), "the crash folder was released after the new autosave");
    next.close_autosave();
    let after = leftovers(&root);
    assert_eq!(after.len(), 1, "the recovered document's autosave");
    let text = std::fs::read_to_string(after[0].dir.join("session.transit")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let named = v["sources"][0]["path"].as_str().unwrap_or_default().to_string();
    assert_eq!(std::fs::read(&named).ok(), Some(damaged), "the autosave names a copy of the bytes: {named}");
    assert!(Path::new(&named).starts_with(&after[0].dir), "in its own folder: {named}");
    let _ = std::fs::remove_dir_all(&dir);
}
