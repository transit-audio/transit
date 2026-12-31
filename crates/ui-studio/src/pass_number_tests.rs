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
        pass_id: None,
        punch_in: false,
        press: None,
        latch_id: None,
        press_format: false,
        midi_expected: false,
        midi_tracks: Vec::new(),
        unplaced: None,
        followed: None,
    });
    crate::host::testing::set_guard_recording(app, true);
    app.start_play(7 * BEAT, None, None);
    let start = Point { host_ns: 0, output_frame: LATCH, position: Position { sample: 0, fraction: 0, denominator: 1 } };
    app.finished_test_midi = Some(MidiTake { tracks: vec![t], start: Some(start), events, dropped: 0, device_rate: 48_000, snapshot: Vec::new() });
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
    app.take_plan.as_mut().unwrap().takes = vec![transit_engine::io::Take::new(a, audio.clone(), 1)];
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
    app.finished_test_midi = Some(MidiTake { tracks, start: Some(start), events, dropped: 0, device_rate: 48_000, snapshot: Vec::new() });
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

/// One track reports the laps actually placed, with a singular take for one lap.
#[test]
fn one_track_reports_one_or_three_loop_takes() {
    for (laps, status) in [(1, "Recorded 1 take"), (3, "Recorded 3 takes")] {
        let dir = folder(&format!("single-track-{laps}"));
        let mut app = StudioApp::new(Engine::default(), None, Services::default());
        let track = audio_track(&mut app, "A");
        let lap = 2 * BEAT;
        let file = dir.join("A_01.wav");
        write_take(&file, usize::try_from(laps * lap).unwrap());
        let ids = app.place_takes(&loop_plan(lap), vec![(track, file)], laps * lap, 1);
        assert_eq!(ids.len(), usize::try_from(laps).unwrap());
        assert_eq!(clips_on(app.engine.session(), track), ids.len());
        assert_eq!(app.status.to_string(), status);
    }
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
    assert_eq!((clips_on(app.engine.session(), a), clips_on(app.engine.session(), b)), (3, 2));
    assert_eq!(app.status.to_string(), "Recorded 3 takes");
    let (m1, m2) = (TrackId(app.run("track.new", json!({"kind": "midi", "name": "M1"})).unwrap()["tracks"][0].as_u64().unwrap()), {
        TrackId(app.run("track.new", json!({"kind": "midi", "name": "M2"})).unwrap()["tracks"][0].as_u64().unwrap())
    });
    let mut events: Vec<CapturedEvent> = [0, 2, 4].iter().flat_map(|k| note(m1, *k)).collect();
    events.extend(note(m2, 0));
    midi_pass(&mut app, vec![m1, m2], Some(lap), 3 * lap, events);
    assert!(app.status.to_string().starts_with("Recorded 3 takes (4 notes) on "), "{}", app.status);
}

/// Disjoint MIDI laps count their union, not the largest per-track count or the last index.
#[test]
fn different_tracks_recording_different_laps_count_each_nonempty_lap_once() {
    let dir = folder("disjoint-laps");
    let (mut app, a) = app_with(&dir, "midi");
    let b = TrackId(app.run("track.new", json!({"kind": "midi", "name": "B"})).unwrap()["tracks"][0].as_u64().unwrap());
    let mut events = note(a, 0).to_vec();
    events.extend(note(b, 4));
    events.extend(note(b, 6));
    midi_pass(&mut app, vec![a, b], Some(2 * BEAT), 8 * BEAT, events);
    assert_eq!((clips_on(app.engine.session(), a), clips_on(app.engine.session(), b)), (1, 2));
    assert!(app.status.to_string().starts_with("Recorded 3 takes (3 notes) on "), "{}", app.status);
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

/// The take files of `a`'s pass go with the pass under way: written, planned and finished.
fn with_audio(app: &mut StudioApp, a: TrackId, file: &Path) {
    write_take(file, usize::try_from(8 * BEAT).unwrap());
    app.take_plan.as_mut().unwrap().takes = vec![transit_engine::io::Take::new(a, file.to_path_buf(), 1)];
    app.finished_test_takes = Some((vec![(a, file.to_path_buf())], None));
}

/// Every clip on `t`, on every playlist.
fn clips_on(s: &transit_model::Session, t: TrackId) -> usize {
    s.track(t).map_or(0, |tr| tr.playlists.iter().map(|p| p.clips.len()).sum())
}

/// B.5 at the submission boundary: every checkpoint handed to the autosaver (or retained) so far
/// holds both media kinds of the pass or neither, `a` holding `a0` clips and `m` `m0` before it.
fn no_half_checkpoint(app: &StudioApp, (a, a0): (TrackId, usize), (m, m0): (TrackId, usize)) {
    assert!(!app.checkpoints.is_empty());
    for (k, (s, plan)) in app.checkpoints.iter().enumerate() {
        let (audio, midi) = (clips_on(s, a) > a0, clips_on(s, m) > m0);
        assert_eq!(audio, midi, "checkpoint {k} holds half a pass (audio {audio}, MIDI {midi}; plan {plan:?})");
    }
}

/// The leftover whose plan names `journal`, or the copy of it a retained pass owns, with that plan.
fn offer(root: &Path, journal: &Path) -> (transit_engine::autosave::Leftover, transit_engine::io::Recording) {
    let left = transit_engine::autosave::leftovers(&root.join("Autosave"));
    let names = |l: &transit_engine::autosave::Leftover| l.midi_journal.as_deref().and_then(Path::file_name) == journal.file_name();
    let found = left.into_iter().find(names).expect("a leftover offers the pass");
    let plan = serde_json::from_str(&std::fs::read_to_string(found.dir.join("recording.json")).unwrap()).unwrap();
    (found, plan)
}

/// Recover `left` in a new app, as a later launch does, and run its next frame's autosave.
fn recover_in_new_app(root: &Path, left: &transit_engine::autosave::Leftover) -> StudioApp {
    let mut next = StudioApp::new(Engine::default(), None, Services::default());
    next.autosave_dir = Some(root.join("Autosave"));
    next.recover(left);
    next.autosave_changes();
    next.autosaver.as_ref().unwrap().flush().unwrap();
    next
}

/// Two audio clips of `[0, 4 beats)` on `a`, numbered `u32::MAX - 1` and `u32::MAX`.
fn audio_at_the_limit(app: &mut StudioApp, a: TrackId) {
    let s = app.engine.session_mut();
    let buf = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; usize::try_from(8 * BEAT).unwrap()]] };
    let src = transit_engine::io::add_source(s, "Old", buf, None, transit_audio_io::FileFormat::Wav);
    let (x, y) = (s.new_clip_id(), s.new_clip_id());
    let mut old = Clip::audio(x, "Old", src, 0, 0, 4 * BEAT);
    old.take = Some(u32::MAX - 1);
    let mut newest = Clip::audio(y, "Old", src, BEAT, 0, 4 * BEAT);
    newest.take = Some(u32::MAX);
    let tr = s.track_mut(a).unwrap();
    tr.playlists[0].clips.push(newest);
    tr.playlists.push(transit_model::Playlist::new("A.02"));
    tr.playlists[1].clips.push(old);
}

/// A recovered refused pass: neither kind placed, `a`'s old takes as they were, the take file
/// listed once on one source and the journal listed, the files and the leftover kept.
fn recovered_refused(next: &StudioApp, a: TrackId, m: TrackId, file: &Path, journal: &Path, left: &transit_engine::autosave::Leftover) {
    assert!(next.status.contains(REFUSED), "{}", next.status);
    assert_eq!(numbers(next, a), vec![Some(u32::MAX - 1), Some(u32::MAX)], "the audio is not placed");
    assert_eq!(clips_on(next.engine.session(), m), 0, "the MIDI is not placed alone");
    let s = next.engine.session();
    let name = file.file_name().unwrap().to_string_lossy().into_owned();
    let sources = s.sources.iter().filter(|src| src.path.ends_with(&name)).count();
    let listed: Vec<String> = s.unplaced_takes.iter().map(ToString::to_string).collect();
    assert_eq!(sources, 1, "the take file has one source: {:?}", s.sources.iter().map(|x| &x.path).collect::<Vec<_>>());
    assert_eq!(listed.iter().filter(|u| u.contains(&name)).count(), 1, "{listed:?}");
    assert!(listed.iter().any(|u| u.contains(&journal.display().to_string())), "{listed:?}");
    assert!(file.is_file() && journal.is_file() && left.dir.exists(), "nothing is discarded");
}

/// A.4 and B.5 (MUST-FIX 1): a pass refused live (audio on a track out of numbers, MIDI on an
/// empty track), autosaved and left behind by a crash, recovers as a whole pass: its take file,
/// already a source of the autosaved session, still takes part, so the MIDI is never placed alone,
/// twice over, and the offer stays.
#[test]
fn a_live_refused_pass_recovers_whole_after_its_autosave() {
    let root = folder("live-refused-recovery");
    let (mut app, m) = app_with(&root, "midi");
    let a = audio_track(&mut app, "A");
    audio_at_the_limit(&mut app, a);
    let journal = midi_journal::journal_path(&takes_of(&app, &root), "Song");
    journaled_loop_pass(&mut app, m, &journal);
    let file = takes_of(&app, &root).join("A_01.wav");
    with_audio(&mut app, a, &file);
    app.stop_play();
    assert!(app.status.contains(REFUSED), "{}", app.status);
    app.autosave_changes();
    app.autosaver.as_ref().unwrap().flush().unwrap();
    drop(app);
    for round in 0..2 {
        let (left, plan) = offer(&root, &journal);
        assert_eq!(plan.takes.len(), 1, "round {round}: the offer names the take file");
        let next = recover_in_new_app(&root, &left);
        recovered_refused(&next, a, m, &file, &journal, &left);
        no_half_checkpoint(&next, (a, 2), (m, 0));
    }
}

/// A.4 (MUST-FIX 2): a refused pass stays on offer, with its whole plan, while another recording
/// begins and is placed, its journal handed off, the session saved and closed: a later launch still
/// offers it, and recovering it gives back the pass, kept but not placed.
#[test]
fn a_refused_pass_stays_on_offer_through_another_recording_a_save_and_a_close() {
    let root = folder("refused-retained");
    let (mut app, m) = app_with(&root, "midi");
    let a = audio_track(&mut app, "A");
    audio_at_the_limit(&mut app, a);
    let journal = midi_journal::journal_path(&takes_of(&app, &root), "Song");
    journaled_loop_pass(&mut app, m, &journal);
    let file = takes_of(&app, &root).join("A_01.wav");
    with_audio(&mut app, a, &file);
    app.stop_play();
    assert!(app.status.contains(REFUSED), "{}", app.status);
    // Another recording, on an empty MIDI track: placed, its journal handed off and deleted.
    let n = TrackId(app.run("track.new", json!({"kind": "midi", "name": "N"})).unwrap()["tracks"][0].as_u64().unwrap());
    let second = midi_journal::journal_path(&takes_of(&app, &root), "Song");
    journaled_loop_pass(&mut app, n, &second);
    app.stop_play();
    assert!(clips_on(app.engine.session(), n) > 0, "{}", app.status);
    for _ in 0..4 {
        app.poll_journal();
        app.autosaver.as_ref().unwrap().flush().unwrap();
    }
    assert!(!second.exists() && app.held_journals.is_empty(), "the second pass's journal was handed off");
    let saved = root.join("Song.transit").to_string_lossy().into_owned();
    app.run("session.save", json!({"path": saved})).unwrap();
    app.autosave_changes();
    app.close_autosave();
    drop(app);
    let (left, plan) = offer(&root, &journal);
    assert!(left.recording && !left.midi_placed, "{left:?}");
    assert_eq!(plan.takes, vec![transit_engine::io::Take::new(a, file.clone(), 1)], "the whole plan");
    let owned = left.dir.join(journal.file_name().unwrap());
    assert_eq!((plan.midi_journal.as_deref(), plan.midi_placed), (Some(owned.as_path()), false), "the retained folder owns its journal");
    assert_eq!(std::fs::read(&owned).unwrap(), std::fs::read(&journal).unwrap(), "a whole copy");
    let next = recover_in_new_app(&root, &left);
    recovered_refused(&next, a, m, &file, &journal, &left);
}

/// A.4 (MUST-FIX 3): a live pass whose MIDI track is frozen with MIDI under a looped pass (its
/// playlist cannot be copied) is refused whole before anything is committed, with the reason: the
/// old MIDI clip stays, the audio is not placed alone, both are kept and listed, the pass stays on
/// offer with its journal never marked placed, and the history gains only the pass's one step.
#[test]
fn a_frozen_midi_track_refuses_the_whole_live_pass() {
    let root = folder("frozen-midi");
    let (mut app, m) = app_with(&root, "midi");
    let a = audio_track(&mut app, "A");
    let s = app.engine.session_mut();
    let old = s.new_clip_id();
    s.track_mut(m).unwrap().playlists[0].clips.push(Clip::midi(old, "Old", 0, 4 * BEAT, transit_midi::Sequence::default()));
    let frozen = transit_model::Frozen { source: transit_model::SourceId(999), start: 0, length: 10, hash: 0, revision: 0, latency: 0 };
    s.track_mut(m).unwrap().freeze = Some(frozen);
    let journal = midi_journal::journal_path(&takes_of(&app, &root), "Song");
    journaled_loop_pass(&mut app, m, &journal);
    let file = takes_of(&app, &root).join("A_01.wav");
    with_audio(&mut app, a, &file);
    let (before, history) = (app.engine.session().clone(), app.engine.undo_history());
    app.stop_play();
    let why = "Recording kept but not placed: the playlist of Keys could not be copied (Track is frozen; unfreeze to edit).";
    let name = before.track(m).unwrap().name.clone();
    assert_eq!(app.status.to_string(), why.replace("Keys", &name));
    assert_eq!(app.engine.session().track(m), before.track(m), "the old MIDI clip stays");
    assert_eq!(app.engine.session().track(a), before.track(a), "the audio is not placed alone");
    let mut expected = history.clone();
    expected.push("Record".into());
    assert_eq!(app.engine.undo_history(), expected);
    for _ in 0..3 {
        app.poll_journal();
        app.autosave_changes();
        app.autosaver.as_ref().unwrap().flush().unwrap();
    }
    for (k, (_, plan)) in app.checkpoints.iter().enumerate() {
        assert!(plan.as_ref().is_none_or(|p| !p.midi_placed), "checkpoint {k} marks the refused pass placed");
    }
    assert!(journal.is_file() && file.is_file());
    let (left, plan) = offer(&root, &journal);
    assert_eq!((plan.takes.len(), plan.midi_placed, left.midi_placed), (1, false, false));
}

/// A.4 (MUST-FIX 3): crash recovery of a pass whose journal names a MIDI track the autosaved
/// session no longer has is refused whole, with the reason: the old audio clip under the take stays,
/// the take file and the journal are kept and listed, the leftover stays on offer unplaced, and no
/// checkpoint holds half the pass.
#[test]
fn a_journal_whose_track_is_gone_refuses_the_whole_recovered_pass() {
    let root = folder("journal-track-gone");
    let (mut app, m) = app_with(&root, "midi");
    let a = audio_track(&mut app, "A");
    let s = app.engine.session_mut();
    let buf = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; usize::try_from(8 * BEAT).unwrap()]] };
    let src = transit_engine::io::add_source(s, "Old", buf, None, transit_audio_io::FileFormat::Wav);
    let old = s.new_clip_id();
    s.track_mut(a).unwrap().playlists[0].clips.push(Clip::audio(old, "Old", src, 0, 0, 8 * BEAT));
    let journal = midi_journal::journal_path(&takes_of(&app, &root), "Song");
    journaled_loop_pass(&mut app, m, &journal);
    let file = takes_of(&app, &root).join("A_01.wav");
    with_audio(&mut app, a, &file);
    app.engine.session_mut().tracks.retain(|t| t.id != m);
    assert!(app.write_autosave());
    drop(app);
    let (left, _) = offer(&root, &journal);
    let next = recover_in_new_app(&root, &left);
    let why = "Recording kept but not placed: a MIDI track it was recorded on was deleted.";
    assert!(next.status.contains(why), "{}", next.status);
    let track = next.engine.session().track(a).unwrap();
    assert_eq!((clips_on(next.engine.session(), a), track.clips()[0].id), (1, old), "the old clip stays");
    let listed: Vec<String> = next.engine.session().unplaced_takes.iter().map(ToString::to_string).collect();
    assert!(listed.iter().any(|u| u.contains("A_01.wav") && u.contains("a MIDI track it was recorded on was deleted")), "{listed:?}");
    assert!(listed.iter().any(|u| u.contains(&journal.display().to_string())), "{listed:?}");
    assert!(file.is_file() && journal.is_file() && left.dir.exists());
    let (again, plan) = offer(&root, &journal);
    assert_eq!((again.dir, plan.midi_placed, plan.takes.len()), (left.dir.clone(), false, 1));
    no_half_checkpoint(&next, (a, 1), (m, 0));
}

/// B.5 at the submission boundary: a successful pass of audio and MIDI hands the autosaver no
/// checkpoint that holds one kind without the other, through the recording, Stop and its journal
/// handoff (requests coalesce, so the files written afterwards cannot show this).
#[test]
fn no_checkpoint_handed_over_holds_half_a_pass() {
    let root = folder("whole-checkpoints");
    let (mut app, m) = app_with(&root, "midi");
    let a = audio_track(&mut app, "A");
    let journal = midi_journal::journal_path(&takes_of(&app, &root), "Song");
    journaled_loop_pass(&mut app, m, &journal);
    let file = takes_of(&app, &root).join("A_01.wav");
    with_audio(&mut app, a, &file);
    assert!(app.write_autosave());
    app.stop_play();
    assert!(clips_on(app.engine.session(), a) > 0 && clips_on(app.engine.session(), m) > 0, "{}", app.status);
    for _ in 0..4 {
        app.poll_journal();
        app.autosave_changes();
        app.autosaver.as_ref().unwrap().flush().unwrap();
    }
    assert!(app.checkpoints.iter().any(|(s, _)| clips_on(s, a) > 0), "a checkpoint after Stop was handed over");
    no_half_checkpoint(&app, (a, 0), (m, 0));
}

/// A pass is one undo step on top of the edits before it: audio over a clip (its playlist copied
/// first) and MIDI recorded together never fold the edit before them into "Record".
#[test]
fn a_pass_of_audio_over_a_clip_and_midi_is_one_step_after_the_last_edit() {
    let root = folder("one-step");
    let (mut app, m) = app_with(&root, "midi");
    let a = audio_track(&mut app, "A");
    let s = app.engine.session_mut();
    let buf = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; usize::try_from(8 * BEAT).unwrap()]] };
    let src = transit_engine::io::add_source(s, "Old", buf, None, transit_audio_io::FileFormat::Wav);
    let old = s.new_clip_id();
    s.track_mut(a).unwrap().playlists[0].clips.push(Clip::audio(old, "Old", src, 0, 0, 8 * BEAT));
    audio_track(&mut app, "Z");
    let history = app.engine.undo_history();
    let journal = midi_journal::journal_path(&takes_of(&app, &root), "Song");
    journaled_loop_pass(&mut app, m, &journal);
    let file = takes_of(&app, &root).join("A_01.wav");
    with_audio(&mut app, a, &file);
    app.stop_play();
    assert!(clips_on(app.engine.session(), a) > 1 && clips_on(app.engine.session(), m) > 0, "{}", app.status);
    let mut expected = history;
    expected.push("Record".into());
    assert_eq!(app.engine.undo_history(), expected);
}

/// Which of a refused pass's two offers a later launch discards.
#[derive(Clone, Copy, Debug)]
enum Discard {
    Older,
    Retained,
}

/// A.4: a refused pass whose session autosave still holds its recording plan (a crash after the
/// pass was retained, before that autosave dropped the plan) is offered twice: the session's
/// autosave names the original journal, the retained folder the copy it owns. Discarding either
/// offer never deletes the other's MIDI: the survivor recovers as the whole pass, refused again
/// (numbers exhausted on the MIDI track only, the audio on an empty track), twice, and stays on
/// offer with its plan and its journal whole.
#[test]
fn discarding_an_older_autosave_does_not_delete_a_retained_pass_journal() {
    for order in [Discard::Older, Discard::Retained] {
        let root = folder(&format!("retained-journal-{order:?}"));
        let (mut app, m) = app_with(&root, "midi");
        let a = audio_track(&mut app, "A");
        stack_at_the_limit(&mut app, m);
        let journal = midi_journal::journal_path(&takes_of(&app, &root), "Song");
        journaled_loop_pass(&mut app, m, &journal);
        let file = takes_of(&app, &root).join("A_01.wav");
        with_audio(&mut app, a, &file);
        assert!(app.write_autosave(), "the recording checkpoint names the take file and the journal");
        let older = checkpoints(&root);
        assert_eq!(older.len(), 1);
        let older = older[0].0.clone();
        app.stop_play();
        assert!(app.status.contains(REFUSED), "{order:?}: {}", app.status);
        // A crash: the session's autosave never dropped the pass's plan.
        drop(app);
        let notes = std::fs::read(&journal).unwrap();
        let plans = checkpoints(&root);
        assert_eq!(plans.len(), 2, "{order:?}: two offers name the pass: {plans:?}");
        let retained = plans.iter().map(|(d, _)| d.clone()).find(|d| *d != older).unwrap();
        let (gone, survivor) = match order {
            Discard::Older => (&older, &retained),
            Discard::Retained => (&retained, &older),
        };
        let left = transit_engine::autosave::leftovers(&root.join("Autosave"));
        transit_engine::autosave::discard(left.iter().find(|l| l.dir == *gone).unwrap());
        let owned = if survivor == &retained { retained.join(journal.file_name().unwrap()) } else { journal.clone() };
        let whole = vec![transit_engine::io::Take::new(a, file.clone(), 1)];
        for round in 0..3 {
            let left = transit_engine::autosave::leftovers(&root.join("Autosave"));
            let kept = left.iter().find(|l| l.dir == *survivor);
            let kept = kept.unwrap_or_else(|| panic!("{order:?} round {round}: the survivor is still offered: {left:?}"));
            assert!(kept.recording && !kept.midi_placed, "{order:?} round {round}: {kept:?}");
            assert_eq!(kept.midi_journal.as_deref(), Some(owned.as_path()), "{order:?} round {round}: the survivor's journal is there");
            let plan: transit_engine::io::Recording =
                serde_json::from_str(&std::fs::read_to_string(survivor.join("recording.json")).unwrap()).unwrap();
            assert_eq!(plan.takes, whole, "{order:?} round {round}: the whole plan");
            assert_eq!((plan.midi_journal.as_deref(), plan.midi_placed), (Some(owned.as_path()), false), "{order:?} round {round}");
            assert_eq!(std::fs::read(&owned).unwrap(), notes, "{order:?} round {round}: the journal is whole");
            if round == 2 {
                break;
            }
            let next = recover_in_new_app(&root, kept);
            assert!(next.status.contains(REFUSED), "{order:?} round {round}: {}", next.status);
            assert_eq!(clips_on(next.engine.session(), a), 0, "{order:?} round {round}: the audio is not placed");
            assert_eq!(numbers(&next, m), vec![Some(u32::MAX - 1), Some(u32::MAX)], "{order:?} round {round}: the MIDI is not placed");
        }
    }
}

/// A.4 for the audio side: an audio track deleted while its pass records (deleting a track is not
/// refused while recording) refuses the whole live pass at Stop, with the reason: the other audio
/// track's take is not placed alone, the MIDI is not placed, every take file and the journal stay,
/// no checkpoint marks the pass placed, and the pass stays on offer with its whole plan.
#[test]
fn an_audio_track_deleted_while_recording_refuses_the_whole_live_pass() {
    let root = folder("audio-track-deleted");
    let (mut app, m) = app_with(&root, "midi");
    let (a, b) = (audio_track(&mut app, "A"), audio_track(&mut app, "B"));
    let journal = midi_journal::journal_path(&takes_of(&app, &root), "Song");
    journaled_loop_pass(&mut app, m, &journal);
    let (fa, fb) = (takes_of(&app, &root).join("A_01.wav"), takes_of(&app, &root).join("B_01.wav"));
    with_audio(&mut app, a, &fa);
    write_take(&fb, usize::try_from(8 * BEAT).unwrap());
    app.take_plan.as_mut().unwrap().takes.push(transit_engine::io::Take::new(b, fb.clone(), 1));
    app.finished_test_takes = Some((vec![(a, fa.clone()), (b, fb.clone())], None));
    app.run("track.delete", json!({"tracks": [b.0]})).unwrap();
    app.stop_play();
    assert_eq!(app.status.to_string(), "Recording kept but not placed: an audio track it was recorded on was deleted.");
    assert_eq!(clips_on(app.engine.session(), a), 0, "A's take is not placed alone");
    assert_eq!(clips_on(app.engine.session(), m), 0, "the MIDI is not placed");
    for _ in 0..3 {
        app.poll_journal();
        app.autosave_changes();
        app.autosaver.as_ref().unwrap().flush().unwrap();
    }
    for (k, (_, plan)) in app.checkpoints.iter().enumerate() {
        assert!(plan.as_ref().is_none_or(|p| !p.midi_placed), "checkpoint {k} marks the refused pass placed");
    }
    assert!(journal.is_file() && fa.is_file() && fb.is_file());
    let (left, plan) = offer(&root, &journal);
    assert_eq!((plan.takes.len(), plan.midi_placed, left.midi_placed), (2, false, false));
}

/// Review delta2 section 1 (C): a mixed loop pass, two laps on Vox and on the MIDI track, names its
/// audio and its MIDI tracks in one sentence, the count sentence not said twice. Base: the MIDI
/// report replaced the audio one, so Vox went unnamed.
#[test]
fn a_mixed_loop_pass_report_names_its_audio_and_its_midi_tracks() {
    let root = folder("mixed-loop-report");
    let (mut app, m) = app_with(&root, "midi");
    let vox = audio_track(&mut app, "Vox");
    let keys = app.engine.session().track(m).unwrap().name.clone();
    let journal = midi_journal::journal_path(&takes_of(&app, &root), "Song");
    journaled_loop_pass(&mut app, m, &journal);
    let file = takes_of(&app, &root).join("Vox_01.wav");
    with_audio(&mut app, vox, &file);
    app.stop_play();
    assert_eq!(app.status.to_string(), format!("Recorded 2 takes on Vox and 2 takes (2 notes) on {keys}"));
}

/// A pass whose only take is shorter than one lap is still one take: "Recorded 1 take", never
/// "Loop-recorded 0 takes" and never a plural.
#[test]
fn a_pass_whose_only_take_is_short_reports_one_take() {
    let dir = folder("short-only");
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let track = audio_track(&mut app, "A");
    let lap = 2 * BEAT;
    let file = dir.join("A_01.wav");
    write_take(&file, usize::try_from(lap / 16).unwrap());
    let ids = app.place_takes(&loop_plan(lap), vec![(track, file)], lap / 16, 1);
    assert_eq!(ids.len(), 1);
    assert_eq!(app.status.to_string(), "Recorded 1 take");
}

/// #846: a pass whose audio start the take writer could not place on the captured audio (it lies
/// before that audio by more than the writer may move it) is kept whole, not placed, with the
/// reason: the take file, which holds every captured frame, is listed and kept, never placed at a
/// start it does not belong to; the MIDI is not placed alone.
#[test]
fn a_take_whose_start_precedes_its_audio_is_kept_not_placed() {
    let root = folder("start-precedes-audio");
    let (mut app, m) = app_with(&root, "midi");
    let a = audio_track(&mut app, "A");
    let journal = midi_journal::journal_path(&takes_of(&app, &root), "Song");
    journaled_loop_pass(&mut app, m, &journal);
    let file = takes_of(&app, &root).join("A_01.wav");
    with_audio(&mut app, a, &file);
    app.finished_test_unplaced = Some(transit_playback::record::start::OUTSIDE_HISTORY.to_string());
    app.stop_play();
    let said = format!("Recording kept but not placed: {}", transit_playback::record::start::OUTSIDE_HISTORY);
    assert!(app.status.contains(&said), "{}", app.status);
    let s = app.engine.session();
    assert_eq!((clips_on(s, a), clips_on(s, m)), (0, 0), "nothing placed");
    let name = file.file_name().unwrap().to_string_lossy().into_owned();
    let listed: Vec<String> = s.unplaced_takes.iter().map(ToString::to_string).collect();
    assert_eq!(listed.iter().filter(|u| u.contains(&name)).count(), 1, "{listed:?}");
    assert!(file.is_file() && journal.is_file(), "nothing is discarded");
}

/// The merge of #846 into the recording-placement line: a pass kept not placed for its start is
/// said as every other refused pass is (the refused-pass rule): the refusal sentence with its full
/// reason leads the status once, a loss its capture already had (dropped MIDI events) is still
/// said after it, the engine logs the refusal once, every take of the pass (the audio file and
/// the MIDI journal) is listed with the whole reason, and no recording notice claims a placement.
#[test]
fn a_pass_kept_not_placed_for_its_start_is_said_as_a_refused_pass() {
    let root = folder("start-precedes-audio-said");
    let (mut app, m) = app_with(&root, "midi");
    let a = audio_track(&mut app, "A");
    let journal = midi_journal::journal_path(&takes_of(&app, &root), "Song");
    journaled_loop_pass(&mut app, m, &journal);
    app.finished_test_midi.as_mut().unwrap().dropped = 2;
    let file = takes_of(&app, &root).join("A_01.wav");
    with_audio(&mut app, a, &file);
    let why = transit_playback::record::start::OUTSIDE_HISTORY;
    app.finished_test_unplaced = Some(why.to_string());
    let (messages, notices) = (app.engine.message_pushes(), app.engine.notices().mark());
    app.stop_play();
    let status = app.status.to_string();
    let refused = format!("Recording kept but not placed: {why}.");
    assert!(status.starts_with(&refused), "the refusal leads the status: {status}");
    assert_eq!(status.matches(why).count(), 1, "the reason said once: {status}");
    let lost = status.find("2 MIDI events were lost: the capture queue was full.");
    assert!(lost.is_some_and(|at| at >= refused.len()), "the capture's loss still said, after the refusal: {status}");
    let said = app.engine.messages_since(messages);
    assert_eq!(said.iter().filter(|m| **m == refused).count(), 1, "the engine logs the refusal once: {said:?}");
    let s = app.engine.session();
    assert_eq!((clips_on(s, a), clips_on(s, m)), (0, 0), "nothing placed");
    for name in [file.file_name().unwrap().to_string_lossy().into_owned(), journal.file_name().unwrap().to_string_lossy().into_owned()] {
        let listed: Vec<&str> = s
            .unplaced_takes
            .iter()
            .filter_map(|u| match u {
                transit_model::UnplacedTake::File { path, reason, .. } if path.ends_with(&name) => Some(reason.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(listed, [why], "{name} listed once with the whole reason: {:?}", s.unplaced_takes);
    }
    let recording: Vec<String> = app
        .engine
        .notices()
        .since(notices)
        .filter(|e| transit_engine::recording_notice::is_recording(e))
        .map(|e| e.class.headline.to_string())
        .collect();
    assert!(recording.is_empty(), "no notice speaks of a placement: {recording:?}");
    assert!(file.is_file() && journal.is_file(), "nothing is discarded");
}

/// #846 review item 3: an audio-only pass kept not placed because its start precedes its audio
/// stays not placed through a restart and Recover: the retained offer's recovery lists the take
/// again with the reason, creates no clip and keeps the file and the offer. Nothing in the recovered
/// session refuses the pass again (the track is empty and not frozen), so the refusal must travel
/// with the pass.
#[test]
fn a_take_kept_not_placed_for_its_start_stays_not_placed_through_recovery() {
    let root = folder("start-precedes-audio-recovery");
    let (mut app, a) = app_with(&root, "audio");
    app.record_start = 0;
    app.take_plan = Some(transit_engine::io::Recording { rate: 48_000, count_in: Some(0), ..transit_engine::io::Recording::new(0) });
    crate::host::testing::set_guard_recording(&mut app, true);
    app.start_play(7 * BEAT, None, None);
    let file = takes_of(&app, &root).join("A_01.wav");
    with_audio(&mut app, a, &file);
    let why = transit_playback::record::start::OUTSIDE_HISTORY;
    app.finished_test_unplaced = Some(why.to_string());
    app.stop_play();
    assert!(app.status.contains(&format!("Recording kept but not placed: {why}")), "{}", app.status);
    app.autosave_changes();
    app.autosaver.as_ref().unwrap().flush().unwrap();
    drop(app);
    let named =
        |l: &transit_engine::autosave::Leftover| std::fs::read_to_string(l.dir.join("recording.json")).is_ok_and(|plan| plan.contains("A_01.wav"));
    let left = transit_engine::autosave::leftovers(&root.join("Autosave")).into_iter().find(named).expect("the kept pass is on offer");
    let next = recover_in_new_app(&root, &left);
    assert!(next.status.contains(&format!("Recording kept but not placed: {why}")), "{}", next.status);
    assert_eq!(clips_on(next.engine.session(), a), 0, "the take is not placed at a start the recorder refused");
    let listed: Vec<String> = next.engine.session().unplaced_takes.iter().map(ToString::to_string).collect();
    assert_eq!(listed.iter().filter(|u| u.contains("A_01.wav") && u.contains(why)).count(), 1, "{listed:?}");
    assert!(file.is_file() && left.dir.exists(), "nothing is discarded; the offer stays");
}

/// #846 review (a crash right after the keep): a pass kept not placed is on offer the moment Stop
/// returns, before any autosave lands: Stop retains its own folder (the session as the refusal
/// left it and the plan naming the take) synchronously, so a crash a moment later, with the
/// autosaver neither flushed nor dropped, still recovers the take listed, not placed.
#[test]
fn a_kept_take_is_on_offer_when_the_app_crashes_right_after_stop() {
    let root = folder("kept-then-crash");
    let (mut app, a) = app_with(&root, "audio");
    app.record_start = 0;
    app.take_plan = Some(transit_engine::io::Recording { rate: 48_000, count_in: Some(0), ..transit_engine::io::Recording::new(0) });
    crate::host::testing::set_guard_recording(&mut app, true);
    app.start_play(7 * BEAT, None, None);
    let file = takes_of(&app, &root).join("A_01.wav");
    with_audio(&mut app, a, &file);
    let why = transit_playback::record::start::OUTSIDE_HISTORY;
    app.finished_test_unplaced = Some(why.to_string());
    app.stop_play();
    // What is on disk the moment Stop returns: the autosaver's own plan is gone with the pass, so
    // only a folder Stop wrote itself can name the take.
    let named =
        |l: &transit_engine::autosave::Leftover| std::fs::read_to_string(l.dir.join("recording.json")).is_ok_and(|plan| plan.contains("A_01.wav"));
    let left = transit_engine::autosave::leftovers(&root.join("Autosave")).into_iter().find(named);
    // The crash: nothing flushed, nothing dropped.
    std::mem::forget(app);
    let left = left.expect("the kept pass is on offer at once");
    let next = recover_in_new_app(&root, &left);
    assert_eq!(clips_on(next.engine.session(), a), 0, "not placed");
    let listed: Vec<String> = next.engine.session().unplaced_takes.iter().map(ToString::to_string).collect();
    assert_eq!(listed.iter().filter(|u| u.contains("A_01.wav") && u.contains(why)).count(), 1, "{listed:?}");
    assert!(file.is_file());
}

/// #846: a crash while recording a pass the recorder already keeps not placed. The take file holds
/// the captured audio, so the plan autosaved during the pass carries the mark the moment the
/// recorder reports it, and recovery keeps the take listed, not placed at the start it refused.
#[test]
fn a_crash_while_recording_a_pass_kept_not_placed_recovers_it_not_placed() {
    let root = folder("unplaced-mid-pass-crash");
    let (mut app, a) = app_with(&root, "audio");
    app.record_start = 0;
    let file = takes_of(&app, &root).join("A_01.wav");
    let takes = vec![transit_engine::io::Take::new(a, file.clone(), 1)];
    app.take_plan = Some(transit_engine::io::Recording { rate: 48_000, count_in: Some(0), takes, ..transit_engine::io::Recording::new(0) });
    crate::host::testing::set_guard_recording(&mut app, true);
    app.start_play(7 * BEAT, None, None);
    write_take(&file, usize::try_from(8 * BEAT).unwrap());
    let why = transit_playback::record::start::OUTSIDE_HISTORY;
    app.finished_test_unplaced = Some(why.to_string());
    app.follow_latch();
    // The next autosave of the pass under way (any frame's).
    assert!(app.write_autosave());
    // The crash, mid-pass: what was autosaved stays on disk and the folder's lock goes with the
    // process; nothing of the pass is finished or placed.
    drop(app.autosaver.take());
    std::mem::forget(app);
    let named =
        |l: &transit_engine::autosave::Leftover| std::fs::read_to_string(l.dir.join("recording.json")).is_ok_and(|plan| plan.contains("A_01.wav"));
    let left = transit_engine::autosave::leftovers(&root.join("Autosave")).into_iter().find(named).expect("the pass is on offer");
    let next = recover_in_new_app(&root, &left);
    assert_eq!(clips_on(next.engine.session(), a), 0, "not placed at the start the recorder refused");
    let listed: Vec<String> = next.engine.session().unplaced_takes.iter().map(ToString::to_string).collect();
    assert_eq!(listed.iter().filter(|u| u.contains("A_01.wav") && u.contains(why)).count(), 1, "{listed:?}");
    assert!(file.is_file());
}

/// Two placed takes, and what of one of them is not in its file (the disk failed): the takes are
/// placed and said to be, and that track's part is said for what it is, with its size and its place
/// or that it is lost. Nothing says that a recording was not placed.
#[test]
fn a_placed_take_with_a_part_beside_it_is_never_said_to_be_unplaced() {
    use transit_playback::record::{Apart, Part};
    for kept in [true, false] {
        let root = folder(&format!("part-beside-{kept}"));
        let (mut app, a) = app_with(&root, "audio");
        let b = audio_track(&mut app, "Bass");
        let vox = app.engine.session().track(a).unwrap().name.clone();
        app.record_start = 0;
        let files = [takes_of(&app, &root).join("A_01.wav"), takes_of(&app, &root).join("B_01.wav")];
        let takes: Vec<_> = [a, b].into_iter().zip(files.iter().cloned()).collect();
        takes.iter().for_each(|(_, file)| write_take(file, usize::try_from(8 * BEAT).unwrap()));
        let planned = takes.iter().map(|(t, file)| transit_engine::io::Take::new(*t, file.clone(), 1)).collect();
        app.take_plan =
            Some(transit_engine::io::Recording { rate: 48_000, count_in: Some(0), takes: planned, ..transit_engine::io::Recording::new(0) });
        crate::host::testing::set_guard_recording(&mut app, true);
        app.start_play(7 * BEAT, None, None);
        app.finished_test_takes = Some((takes, None));
        let file = kept.then(|| transit_model::refused_start_file(&files[0]));
        let held = if kept { 960 } else { 0 };
        app.finished_test_apart = vec![Apart { track: a, part: Part::Beginning, frames: 3_840, held, file: file.clone(), rate: 48_000, known: true }];
        app.stop_play();
        let s = app.engine.session();
        assert_eq!((clips_on(s, a), clips_on(s, b)), (1, 1), "both takes are placed");
        let status = app.status.to_string();
        assert!(!status.contains("not placed") && !status.contains("could not be placed"), "{status}");
        assert!(status.contains("The take was placed, but its first 3840 frames (80 ms) are not in it."), "{status}");
        assert!(status.contains(&format!("Track: {vox}")) && status.contains("Recorded "), "which track, and what was recorded: {status}");
        let listed: Vec<String> = s.unplaced_takes.iter().map(ToString::to_string).collect();
        if let Some(file) = file {
            assert!(status.contains(&file.display().to_string()) && status.contains("2880 frames (60 ms) of them are lost"), "{status}");
            assert_eq!(listed.len(), 1, "{listed:?}");
            assert!(listed[0].contains("part of a recorded take") && !listed[0].contains("not placed"), "{listed:?}");
        } else {
            assert!(status.contains("They are lost"), "{status}");
            assert!(listed.is_empty(), "no file, no entry: {listed:?}");
        }
        assert_eq!(app.start_outcomes.len(), 1);
        assert!(app.start_outcomes[0].starts_with("Exact on "), "{:?}", app.start_outcomes);
    }
}

/// A pass refused as a whole for another reason than its start (no take number is left) says so as
/// the cause of each file it keeps, apart from the entry's words.
#[test]
fn a_take_of_a_pass_refused_as_a_whole_has_that_as_its_cause() {
    use transit_playback::record::{RecordedFile, Unplaced};
    let root = folder("refused-cause");
    let (mut app, a) = app_with(&root, "audio");
    audio_at_the_limit(&mut app, a);
    app.record_start = 0;
    let file = takes_of(&app, &root).join("A_01.wav");
    let takes = vec![transit_engine::io::Take::new(a, file.clone(), 1)];
    app.take_plan = Some(transit_engine::io::Recording { rate: 48_000, count_in: Some(0), takes, ..transit_engine::io::Recording::new(0) });
    crate::host::testing::set_guard_recording(&mut app, true);
    app.start_play(4 * BEAT, None, None);
    with_audio(&mut app, a, &file);
    let capture = transit_model::Capture { rate: 48_000, known: true, ..transit_model::Capture::default() };
    let left = RecordedFile { path: file.clone(), track: a, frames: 48_000, channels: 1, rate: 48_000, from_latch: Some(0), capture };
    app.finished_test_refused = Some(Unplaced { files: vec![left], ..Unplaced::default() });
    app.stop_play();
    let entry = app.engine.session().unplaced_takes.iter().find(|u| u.to_string().contains("A_01.wav")).expect("listed").clone();
    assert!(entry.to_string().contains("take numbers are exhausted"), "{entry}");
    assert_eq!(entry.audio().expect("described").cause, Some(transit_model::KeptFor::PassRefused));
}

/// What came before a placed take was kept beside it, and the take's own notice has said where: it is
/// listed as that and not said twice. What of it was lost is said with its size.
#[test]
fn earlier_audio_kept_beside_a_placed_take_is_listed_and_a_loss_of_it_is_said() {
    use transit_playback::record::{Apart, Part};
    for lost in [0, 480] {
        let root = folder(&format!("earlier-beside-{lost}"));
        let (mut app, a) = app_with(&root, "audio");
        app.record_start = 0;
        let file = takes_of(&app, &root).join("A_01.wav");
        let takes = vec![transit_engine::io::Take::new(a, file.clone(), 1)];
        app.take_plan = Some(transit_engine::io::Recording { rate: 48_000, count_in: Some(0), takes, ..transit_engine::io::Recording::new(0) });
        crate::host::testing::set_guard_recording(&mut app, true);
        app.start_play(7 * BEAT, None, None);
        with_audio(&mut app, a, &file);
        let before = transit_model::earlier_audio_file(&file);
        let part =
            Apart { track: a, part: Part::Before, frames: 10_344, held: 10_344 - lost, file: Some(before.clone()), rate: 48_000, known: false };
        app.finished_test_apart = vec![part];
        app.stop_play();
        assert_eq!(clips_on(app.engine.session(), a), 1, "placed");
        let status = app.status.to_string();
        assert!(status.contains(&before.display().to_string()), "where it is: {status}");
        assert_eq!(status.contains("480 frames (10 ms) of them are lost"), lost > 0, "{status}");
        let listed: Vec<String> = app.engine.session().unplaced_takes.iter().map(ToString::to_string).collect();
        assert!(listed.len() == 1 && listed[0].contains("audio from before a recorded take"), "{listed:?}");
    }
}
