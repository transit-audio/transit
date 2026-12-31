//! A refused pass that could not be stored for crash recovery (#25): the status says so, why,
//! and where its files still are, never that it was stored, and nothing of it is deleted. A
//! synthetic MIDI pass on a track out of take numbers stands in for the audio thread (120 bpm,
//! 4/4, 48 kHz: a beat is 24,000 samples); nothing opens a device.

use crate::{Services, StudioApp};
use serde_json::json;
use std::path::{Path, PathBuf};
use transit_engine::Engine;
use transit_engine::midi_journal;
use transit_mix::{Message, NoteId};
use transit_model::{Clip, TrackId};
use transit_playback::MidiTake;
use transit_playback::midi_capture::CapturedEvent;
use transit_playback::record::start::Point;
use transit_playback::timeline_map::Position;

const BEAT: i64 = 24_000;
const LATCH: u64 = 10_000;
const REFUSED: &str = "Recording kept but not placed: take numbers are exhausted";

fn folder(name: &str) -> transit_test_support::TestDir {
    let d = transit_test_support::TestDir::new(&format!("retention-failure-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn on(frame: u64, track: TrackId, key: u8) -> CapturedEvent {
    CapturedEvent {
        frame,
        track,
        channel: 0,
        message: Message::NoteOn { key, velocity: 100, id: NoteId::NONE },
        approximate: false,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
        ticket: 0,
    }
}

/// What refuses the pass at Stop.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Refuse {
    /// The track's two takes are numbered `u32::MAX - 1` and `u32::MAX`: no number is left.
    Numbers,
    /// The track is frozen while the pass records (a freeze landing mid-pass).
    Frozen,
}

/// An app with `autosave` as its autosave folder and an armed MIDI track whose two takes are
/// numbered `u32::MAX - 1` and `u32::MAX`, a pass on it journaled to `journal` and stopped: the
/// pass has no number left and is refused.
fn refused_pass(autosave: Option<PathBuf>, journal: &Path) -> StudioApp {
    pass_refused_by(Refuse::Numbers, autosave, journal)
}

/// An app with `autosave` as its autosave folder and an armed MIDI track, a pass on it journaled
/// to `journal` and stopped, refused by `refuse`.
fn pass_refused_by(refuse: Refuse, autosave: Option<PathBuf>, journal: &Path) -> StudioApp {
    pass_refused_dropping(refuse, autosave, journal, 0)
}

/// [`pass_refused_by`] of a pass whose capture lost `dropped` events to a full queue or take list.
fn pass_refused_dropping(refuse: Refuse, autosave: Option<PathBuf>, journal: &Path, dropped: u64) -> StudioApp {
    pass_refused_with(refuse, autosave, journal, dropped, Vec::new(), None)
}

/// [`pass_refused_dropping`] whose capture also holds `early` (events before the latch, which has
/// no count-in: played before the count-in started) and whose audio input reported `problem`.
fn pass_refused_with(
    refuse: Refuse,
    autosave: Option<PathBuf>,
    journal: &Path,
    dropped: u64,
    early: Vec<CapturedEvent>,
    problem: Option<&str>,
) -> StudioApp {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    app.autosave_dir = autosave;
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    if refuse == Refuse::Numbers {
        exhaust_numbers(&mut app, t);
    }
    app.midi_journal = Some(midi_journal::Writer::new(journal.to_path_buf()));
    app.record_start = 0;
    app.take_plan = Some(transit_engine::io::Recording {
        pass: Some(4 * BEAT),
        rate: 48_000,
        midi_journal: Some(journal.to_path_buf()),
        count_in: Some(0),
        ..transit_engine::io::Recording::new(0)
    });
    crate::host::testing::set_guard_recording(&mut app, true);
    app.start_play(7 * BEAT, None, None);
    if refuse == Refuse::Frozen {
        let frozen = transit_model::Frozen { source: transit_model::SourceId(999), start: 0, length: 10, hash: 0, revision: 0, latency: 0 };
        app.engine.session_mut().track_mut(t).unwrap().freeze = Some(frozen);
    }
    let start = Point { host_ns: 0, output_frame: LATCH, position: Position { sample: 0, fraction: 0, denominator: 1 } };
    let frame = LATCH + u64::try_from(BEAT).unwrap();
    let mut events: Vec<CapturedEvent> = early.into_iter().map(|e| CapturedEvent { track: t, ..e }).collect();
    events.push(on(frame, t, 60));
    app.finished_test_midi = Some(MidiTake { tracks: vec![t], start: Some(start), events, dropped, device_rate: 48_000, snapshot: Vec::new() });
    if let Some(problem) = problem {
        app.finished_test_takes = Some((Vec::new(), Some(problem.to_string())));
    }
    app.update_midi_live();
    app.midi_journal.as_mut().unwrap().flush().unwrap();
    app.stop_play();
    app
}

/// Takes on `t` numbered `u32::MAX - 1` and `u32::MAX`, the last one playing.
fn exhaust_numbers(app: &mut StudioApp, t: TrackId) {
    let s = app.engine.session_mut();
    let (a, b) = (s.new_clip_id(), s.new_clip_id());
    let tr = s.track_mut(t).unwrap();
    let mut old = Clip::midi(a, "Old", 0, 4 * BEAT, transit_midi::Sequence::default());
    old.take = Some(u32::MAX - 1);
    let mut newest = Clip::midi(b, "Newest", 0, 4 * BEAT, transit_midi::Sequence::default());
    newest.take = Some(u32::MAX);
    tr.playlists[0].clips.push(newest);
    tr.playlists.push(transit_model::Playlist::new("Keys.02"));
    tr.playlists[1].clips.push(old);
}

/// The status after Stop says the pass is kept but not placed, that it could not be stored for
/// crash recovery and `why`, and the folder its journal is still in; the journal is on disk, whole.
fn says_not_stored(app: &StudioApp, journal: &Path, why: &str) {
    says_refused_and_not_stored(app, REFUSED, journal, why);
}

/// [`says_not_stored`] of a pass whose status starts with `refused`.
fn says_refused_and_not_stored(app: &StudioApp, refused: &str, journal: &Path, why: &str) {
    let status = app.status.to_string();
    assert!(status.starts_with(refused), "{status}");
    assert!(status.contains(&format!("It could not be stored for crash recovery ({why}")), "{status}");
    let folder = journal.parent().unwrap().display().to_string();
    assert!(status.contains(&format!("its files are still on disk in {folder}")), "{status}");
    assert!(!status.contains("Autosave failed"), "{status}");
    let read = midi_journal::read(journal).unwrap();
    assert_eq!(read.records.len(), 1, "the journal is kept whole");
}

/// Review delta2 6.2, under the refused-pass rule (a refusal never swallows a loss already said of
/// the pass): a pass whose capture lost events to a full take list and that is then refused says
/// the refusal, then the lost events, then that it was not stored. Base: the refusal text replaced
/// the lost-events sentence.
#[test]
fn a_refused_pass_still_says_the_midi_events_its_capture_lost() {
    let dir = folder("refused-dropped");
    let journal = midi_journal::journal_path(&dir.join("Audio Files"), "Song");
    let mut app = pass_refused_dropping(Refuse::Numbers, None, &journal, 3);
    says_not_stored(&app, &journal, "there is no autosave folder");
    let status = app.status.to_string();
    let lost = status.find("3 MIDI events were lost: the capture queue was full.");
    let not_stored = status.find("It could not be stored for crash recovery");
    assert!(lost.is_some() && lost < not_stored, "the loss after the refusal, before the retention: {status}");
    app.close_autosave();
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// R2, review delta4 section 5A: a refused pass whose audio input reported a loss still says it,
/// after the refusal. Base: the refusal replaced the report and only the log kept the warning.
#[test]
fn a_refused_pass_still_says_its_audio_inputs_loss() {
    let dir = folder("refused-input-loss");
    let journal = midi_journal::journal_path(&dir.join("Audio Files"), "Song");
    let problem = "2 input blocks were lost to the audio device";
    let mut app = pass_refused_with(Refuse::Numbers, None, &journal, 0, Vec::new(), Some(problem));
    let status = app.status.to_string();
    let refused = status.find(REFUSED);
    let lost = status.find(problem);
    assert!(refused.is_some() && lost > refused, "the refusal, then the input's loss: {status}");
    app.close_autosave();
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// R2, review delta4 section 5B: a refused pass whose capture holds a note played before the
/// count-in started still says it was not recorded, after the refusal. Base: replaced.
#[test]
fn a_refused_pass_still_says_the_notes_played_before_its_count_in() {
    let dir = folder("refused-early");
    let journal = midi_journal::journal_path(&dir.join("Audio Files"), "Song");
    let early = on(LATCH - 2_000, TrackId(0), 62);
    let mut app = pass_refused_with(Refuse::Numbers, None, &journal, 0, vec![early], None);
    let status = app.status.to_string();
    let refused = status.find(REFUSED);
    let note = status.find("1 note played before recording began was not recorded");
    assert!(refused.is_some() && note > refused, "the refusal, then the early note: {status}");
    app.close_autosave();
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_refused_pass_without_an_autosave_folder_says_it_is_not_stored_for_recovery() {
    let dir = folder("no-folder");
    let journal = midi_journal::journal_path(&dir.join("Audio Files"), "Song");
    let mut app = refused_pass(None, &journal);
    says_not_stored(&app, &journal, "there is no autosave folder");
    app.close_autosave();
    drop(app);
    assert!(journal.is_file(), "nothing deletes the journal");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_refused_pass_whose_recovery_folder_cannot_be_written_says_so_and_keeps_its_files() {
    let dir = folder("write-fails");
    // The autosave folder's path is a file: nothing can be created under it.
    let autosave = dir.join("Autosave");
    std::fs::write(&autosave, b"not a folder").unwrap();
    let journal = midi_journal::journal_path(&dir.join("Audio Files"), "Song");
    let mut app = refused_pass(Some(autosave.clone()), &journal);
    says_not_stored(&app, &journal, "its recovery folder could not be written: ");
    app.close_autosave();
    drop(app);
    assert!(journal.is_file(), "nothing deletes the journal");
    assert_eq!(std::fs::read(&autosave).unwrap(), b"not a folder");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A live pass refused because its track was frozen while it recorded, whose retention fails (no
/// autosave folder, or a recovery folder that cannot be written): the status says both the freeze
/// and that the pass was not stored, nothing is placed on the frozen track, and nothing is deleted.
#[test]
fn a_pass_refused_by_a_frozen_track_that_cannot_be_stored_says_both() {
    for writable in [false, true] {
        let dir = folder(if writable { "frozen-write-fails" } else { "frozen-no-folder" });
        let autosave = writable.then(|| dir.join("Autosave"));
        if let Some(a) = &autosave {
            std::fs::write(a, b"not a folder").unwrap();
        }
        let journal = midi_journal::journal_path(&dir.join("Audio Files"), "Song");
        let mut app = pass_refused_by(Refuse::Frozen, autosave.clone(), &journal);
        let track = app.engine.session().tracks.iter().find(|t| t.freeze.is_some()).unwrap();
        assert!(track.clips().is_empty(), "nothing placed on the frozen track");
        let refused = format!("Recording kept but not placed: {} is frozen (unfreeze it to place this recording).", track.name);
        let why = if writable { "its recovery folder could not be written: " } else { "there is no autosave folder" };
        says_refused_and_not_stored(&app, &refused, &journal, why);
        app.close_autosave();
        drop(app);
        assert!(journal.is_file(), "nothing deletes the journal");
        if let Some(a) = &autosave {
            assert_eq!(std::fs::read(a).unwrap(), b"not a folder");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
