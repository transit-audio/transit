//! One take number per recording pass through the host (ADR 0039 amendment, section B and A.4's
//! last paragraph): a pass whose numbers would run past `u32::MAX` is kept but not placed, its
//! MIDI journal stays on disk and is never marked placed, and recovery commits neither media kind
//! of a refused pass. Synthetic passes stand in for the audio thread (120 bpm, 4/4, 48 kHz: a beat
//! is 24,000 samples); nothing opens a device.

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
    let d = transit_test_support::TestDir::new(&format!("pass-number-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn app_with(root: &Path, kind: &str) -> (StudioApp, TrackId) {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    app.autosave_dir = Some(root.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": kind})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    (app, t)
}

/// Two takes of `[0, 4 beats)` on `t`, numbered `u32::MAX - 1` and `u32::MAX`, the newest playing:
/// the next pass over them has no number left.
fn stack_at_the_limit(app: &mut StudioApp, t: TrackId) {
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

fn on(frame: u64, track: TrackId, key: u8) -> CapturedEvent {
    CapturedEvent { frame, track, channel: 0, message: Message::NoteOn { key, velocity: 100, id: NoteId::NONE }, approximate: false }
}

fn off(frame: u64, track: TrackId, key: u8) -> CapturedEvent {
    CapturedEvent { message: Message::NoteOff { key, velocity: 0, id: NoteId::NONE }, ..on(frame, track, key) }
}

/// The folder an unsaved session records its takes and journals into.
fn takes_of(app: &StudioApp, root: &Path) -> PathBuf {
    root.join("Autosave").join(transit_engine::io::sanitize_name(&app.engine.session().name)).join("Audio Files")
}

/// A loop-recorded pass of two laps over `[0, 4 beats)` on `t`, a note in each lap, journaled
/// once as a frame does, and its plan autosaved.
fn journaled_loop_pass(app: &mut StudioApp, t: TrackId, journal: &Path) {
    let frames = |beats: i64| LATCH + u64::try_from(beats * BEAT).unwrap();
    let events = vec![on(frames(1), t, 60), off(frames(2), t, 60), on(frames(5), t, 64), off(frames(6), t, 64)];
    app.midi_journal = Some(midi_journal::Writer::new(journal.to_path_buf()));
    app.record_start = 0;
    app.take_plan = Some(transit_engine::io::Recording {
        start: 0,
        pass: Some(4 * BEAT),
        punch: None,
        rate: 48_000,
        takes: Vec::new(),
        midi_journal: Some(journal.to_path_buf()),
        midi_placed: false,
        cycle: None,
        end: None,
        count_in: Some(0),
    });
    crate::host::testing::set_guard_recording(app, true);
    app.start_play(7 * BEAT, None, None);
    let start = Point { host_ns: 0, output_frame: LATCH, position: Position { sample: 0, fraction: 0, denominator: 1 } };
    app.finished_test_midi = Some(MidiTake { tracks: vec![t], start: Some(start), events, dropped: 0, device_rate: 48_000 });
    app.update_midi_live();
    app.midi_journal.as_mut().unwrap().flush().unwrap();
    assert!(app.write_autosave());
}

/// The recording plans in every autosave folder under `root` right now (the checkpoint each
/// write left), with the folder.
fn checkpoints(root: &Path) -> Vec<(PathBuf, transit_engine::io::Recording)> {
    let mut out = Vec::new();
    for dir in std::fs::read_dir(root.join("Autosave")).into_iter().flatten().flatten().map(|d| d.path()) {
        if let Ok(text) = std::fs::read_to_string(dir.join("recording.json")) {
            out.push((dir, serde_json::from_str(&text).unwrap()));
        }
    }
    out
}

fn numbers(app: &StudioApp, t: TrackId) -> Vec<Option<u32>> {
    let mut n: Vec<Option<u32>> = app.engine.session().track(t).unwrap().playlists.iter().flat_map(|p| p.clips.iter().map(|c| c.take)).collect();
    n.sort_unstable();
    n
}

/// A.4 and B.4: Stop of a MIDI pass whose numbers would pass `u32::MAX` places nothing (no
/// wrapped or saturated number), says so, and keeps the flushed journal: every checkpoint the
/// autosave writes afterwards names it unplaced, and nothing deletes it, at Stop, at any step of
/// the journal handoff, or when the app goes.
#[test]
fn number_overflow_does_not_mark_midi_placed() {
    let root = folder("overflow-midi");
    let (mut app, t) = app_with(&root, "midi");
    stack_at_the_limit(&mut app, t);
    let path = midi_journal::journal_path(&takes_of(&app, &root), "Song");
    journaled_loop_pass(&mut app, t, &path);
    let before = numbers(&app, t);
    app.stop_play();
    let status = app.status.to_string();
    assert!(path.is_file(), "Stop keeps the journal");
    for step in 0..4 {
        app.poll_journal();
        app.autosaver.as_ref().unwrap().flush().unwrap();
        assert!(path.is_file(), "step {step}: the journal is kept");
        for (dir, plan) in checkpoints(&root) {
            assert!(!plan.midi_placed, "step {step}: {} marks the refused pass placed", dir.display());
        }
    }
    assert_eq!(numbers(&app, t), before, "no clip placed, no number wrapped or saturated");
    assert!(status.contains(REFUSED), "{status}");
    let listed = app.engine.session().unplaced_takes.iter().any(|u| u.to_string().contains(&path.display().to_string()));
    assert!(listed, "the journal is listed as kept but not placed: {:?}", app.engine.session().unplaced_takes);
    app.close_autosave();
    drop(app);
    assert!(path.is_file(), "closing keeps the journal");
    let left = transit_engine::autosave::leftovers(&root.join("Autosave"));
    assert!(left.iter().all(|l| !l.midi_placed), "{left:?}");
}

/// A pass whose app dies after its autosave: the journal and the plan stay on disk.
fn crash_over_the_limit(root: &Path) -> (PathBuf, TrackId) {
    let (mut app, t) = app_with(root, "midi");
    stack_at_the_limit(&mut app, t);
    let path = midi_journal::journal_path(&takes_of(&app, root), "Song");
    journaled_loop_pass(&mut app, t, &path);
    drop(app);
    assert!(path.is_file());
    (path, t)
}

/// A.4: recovering a pass whose numbers would pass `u32::MAX` places nothing and keeps the journal
/// and the leftover that names it, unplaced, so the next launch still offers it.
#[test]
fn recovery_placement_refusal_does_not_delete_the_journal() {
    let root = folder("overflow-recovery");
    let (path, t) = crash_over_the_limit(&root);
    let left = transit_engine::autosave::leftovers(&root.join("Autosave"));
    assert_eq!(left.len(), 1);
    let mut next = StudioApp::new(Engine::default(), None, Services::default());
    next.autosave_dir = Some(root.join("Autosave"));
    next.recover(&left[0]);
    assert!(path.is_file(), "the journal is kept");
    assert!(left[0].dir.exists(), "the leftover that names it is kept");
    assert_eq!(numbers(&next, t), vec![Some(u32::MAX - 1), Some(u32::MAX)], "nothing placed");
    assert!(next.status.contains(REFUSED), "{}", next.status);
    next.close_autosave();
    drop(next);
    assert!(path.is_file());
    let again = transit_engine::autosave::leftovers(&root.join("Autosave"));
    assert!(again.iter().any(|l| l.midi_journal.as_deref() == Some(path.as_path()) && !l.midi_placed), "{again:?}");
}

fn write_take(path: &Path, frames: usize) {
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap();
    bytes.extend((0..frames).flat_map(|i| (i as f32 / frames as f32 - 0.5).to_le_bytes()));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// B.5: a crash recovery whose pass is refused for its numbers commits neither media kind (the
/// audio take is not placed while the MIDI is refused), and no checkpoint marks the pass placed:
/// the leftover that names its take file and journal, unplaced, stays, and every autosave the
/// recovered session writes carries no placed plan.
#[test]
fn recovery_checkpoint_never_records_only_half_a_prepared_pass() {
    let root = folder("half-pass");
    let (mut app, m) = app_with(&root, "midi");
    let a = TrackId(app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap());
    stack_at_the_limit(&mut app, m);
    let journal = midi_journal::journal_path(&takes_of(&app, &root), "Song");
    journaled_loop_pass(&mut app, m, &journal);
    let audio = takes_of(&app, &root).join("A_01.wav");
    write_take(&audio, usize::try_from(8 * BEAT).unwrap());
    app.take_plan.as_mut().unwrap().takes = vec![transit_engine::io::Take { track: a, path: audio.clone(), channels: 1 }];
    assert!(app.write_autosave());
    drop(app);
    let left = transit_engine::autosave::leftovers(&root.join("Autosave"));
    assert_eq!(left.len(), 1);
    let mut next = StudioApp::new(Engine::default(), None, Services::default());
    next.autosave_dir = Some(root.join("Autosave"));
    next.recover(&left[0]);
    let placed_audio = next.engine.session().track(a).unwrap().playlists.iter().map(|p| p.clips.len()).sum::<usize>();
    let placed_midi = numbers(&next, m).len() - 2;
    assert_eq!((placed_audio, placed_midi), (0, 0), "neither media kind committed");
    assert!(next.status.contains(REFUSED), "{}", next.status);
    let unplaced: Vec<String> = next.engine.session().unplaced_takes.iter().map(ToString::to_string).collect();
    assert!(unplaced.iter().any(|u| u.contains("A_01.wav") && u.contains("take numbers are exhausted")), "{unplaced:?}");
    assert!(left[0].dir.exists() && journal.is_file() && audio.is_file(), "the leftover, the journal and the take file stay");
    next.autosave_changes();
    next.autosaver.as_ref().unwrap().flush().unwrap();
    for (dir, plan) in checkpoints(&root) {
        assert!(!plan.midi_placed, "{} marks the pass placed", dir.display());
    }
    let kept: transit_engine::io::Recording = serde_json::from_str(&std::fs::read_to_string(left[0].dir.join("recording.json")).unwrap()).unwrap();
    assert_eq!((kept.midi_journal.as_deref(), kept.takes.len()), (Some(journal.as_path()), 1), "the leftover still names the whole pass");
}

/// A MIDI pass on `tracks` from `start`, loop-recorded in laps of `pass` when given, stopped at
/// `stop`, with `events` captured (device frames from [`LATCH`]).
fn midi_pass(app: &mut StudioApp, tracks: Vec<TrackId>, pass: Option<i64>, stop: i64, events: Vec<CapturedEvent>) {
    app.record_start = 0;
    app.take_plan = Some(transit_engine::io::Recording { pass, count_in: Some(0), rate: 48_000, ..transit_engine::io::Recording::new(0) });
    crate::host::testing::set_guard_recording(app, true);
    app.start_play(stop, None, None);
    let start = Point { host_ns: 0, output_frame: LATCH, position: Position { sample: 0, fraction: 0, denominator: 1 } };
    app.finished_test_midi = Some(MidiTake { tracks, start: Some(start), events, dropped: 0, device_rate: 48_000 });
    app.stop_play();
}

/// A note on `t` `beats` beats after the latch, a quarter beat long.
fn note(t: TrackId, beats: i64) -> [CapturedEvent; 2] {
    let at = LATCH + u64::try_from(beats * BEAT).unwrap();
    [on(at, t, 60), off(at + 6_000, t, 60)]
}

fn audio_track(app: &mut StudioApp, name: &str) -> TrackId {
    TrackId(app.run("track.new", json!({"kind": "audio", "name": name})).unwrap()["tracks"][0].as_u64().unwrap())
}

fn loop_plan(pass: i64) -> transit_engine::io::Recording {
    transit_engine::io::Recording { pass: Some(pass), rate: 48_000, count_in: Some(0), ..transit_engine::io::Recording::new(0) }
}

/// B.7: the status take count is the pass's distinct laps across every track, not the clips
/// divided by the tracks: two audio tracks whose second dropped a short last lap, and two MIDI
/// tracks of which one played in every lap.
#[test]
fn uneven_lap_counts_report_the_pass_take_count() {
    let dir = folder("uneven");
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let (a, b) = (audio_track(&mut app, "A"), audio_track(&mut app, "B"));
    let lap = 2 * BEAT;
    let (fa, fb) = (dir.join("A_01.wav"), dir.join("B_01.wav"));
    write_take(&fa, usize::try_from(3 * lap).unwrap());
    write_take(&fb, usize::try_from(2 * lap + lap / 16).unwrap());
    let ids = app.place_takes(&loop_plan(lap), vec![(a, fa), (b, fb)], 3 * lap, 2);
    assert_eq!(ids.len(), 5);
    assert_eq!(app.status.to_string(), "Recorded 3 takes");
    let (m1, m2) = (TrackId(app.run("track.new", json!({"kind": "midi", "name": "M1"})).unwrap()["tracks"][0].as_u64().unwrap()), {
        TrackId(app.run("track.new", json!({"kind": "midi", "name": "M2"})).unwrap()["tracks"][0].as_u64().unwrap())
    });
    let mut events: Vec<CapturedEvent> = [0, 2, 4].iter().flat_map(|k| note(m1, *k)).collect();
    events.extend(note(m2, 0));
    midi_pass(&mut app, vec![m1, m2], Some(lap), 3 * lap, events);
    assert!(app.status.to_string().starts_with("Recorded 3 takes (4 notes) on "), "{}", app.status);
}

/// B.7: the report counts what was placed: nothing played says so, an unreadable take file
/// invents no take and leaves the others' count, a pass whose only file is unreadable counts
/// zero, and a MIDI overdub keeps its MIDI-clip report.
#[test]
fn empty_unplaced_and_merged_passes_report_actual_counts() {
    let dir = folder("actual");
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let m = TrackId(app.run("track.new", json!({"kind": "midi", "name": "M"})).unwrap()["tracks"][0].as_u64().unwrap());
    midi_pass(&mut app, vec![m], None, 4 * BEAT, Vec::new());
    assert_eq!(app.status.to_string(), "Recorded no MIDI notes");
    let (a, b) = (audio_track(&mut app, "A"), audio_track(&mut app, "B"));
    let lap = 2 * BEAT;
    let (fa, bad) = (dir.join("A_01.wav"), dir.join("B_01.wav"));
    write_take(&fa, usize::try_from(3 * lap).unwrap());
    std::fs::write(&bad, b"not audio at all").unwrap();
    app.place_takes(&loop_plan(lap), vec![(a, fa), (b, bad.clone())], 3 * lap, 2);
    assert_eq!(app.status.to_string(), "Recorded 3 takes", "the unreadable file adds no take and divides nothing");
    app.place_takes(&loop_plan(lap), vec![(b, bad)], 3 * lap, 1);
    assert_eq!(app.status.to_string(), "Loop-recorded 0 takes");
    // An overdub into the one clip under the take.
    app.run("midi.new_clip", json!({"tracks": [m.0], "start": 0, "end": 8 * BEAT})).unwrap();
    midi_pass(&mut app, vec![m], None, 4 * BEAT, note(m, 1).to_vec());
    assert!(app.status.to_string().starts_with("Recorded 1 MIDI clip (1 note) on M"), "{}", app.status);
    assert_eq!(app.engine.session().track(m).unwrap().clips().len(), 1, "merged");
}
