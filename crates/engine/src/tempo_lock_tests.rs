//! ADR 0066 rule 1.10 (installment T1): a tempo-map change is refused while a take is engaged or
//! a real-time render runs, whatever command brings it, and nothing of it is left behind.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{TEMPO_LOCKED_RECORDING, TEMPO_LOCKED_RENDERING, TempoLock};
use crate::{Capabilities, Engine, EngineError};
use serde_json::{Value, json};
use std::sync::Arc;
use transit_midi::{Note, Sequence};
use transit_model::{ChannelFormat, Clip, ClipId, Session, TrackKind};
use transit_time::{Range, Samples, TICKS_PER_QUARTER as Q};

/// A take is engaged: what a host publishes for Recording, the count-in or a pending Record.
const RECORDING: Capabilities =
    Capabilities { record_engaged: true, finalizing: true, work_outstanding: false, exclusive_ok: false, rendering: false };
/// A real-time render runs (the Rendering phase).
const RENDERING: Capabilities =
    Capabilities { record_engaged: false, finalizing: false, work_outstanding: false, exclusive_ok: false, rendering: true };
/// The transport plays and nothing records or renders.
const PLAYING: Capabilities =
    Capabilities { record_engaged: false, finalizing: false, work_outstanding: false, exclusive_ok: false, rendering: false };

fn refused(lock: TempoLock) -> EngineError {
    EngineError::TempoLocked { lock, again: false }
}

/// 120 BPM with a second tempo (90) at bar 9, a MIDI clip on bars 5 and 6 (ticks timebase), the
/// loop over bars 5 to 9, and one undo step (a marker) already in the history.
fn engine() -> (Engine, ClipId, Samples) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let bar = s.tempo.tick_to_samples(4 * Q, s.sample_rate);
    s.tempo.set_tempo(32 * Q, 90.0).unwrap();
    let mut seq = Sequence::default();
    seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: Q });
    let id = s.new_clip_id();
    assert!(crate::edit::place_clip(&mut s, t, Clip::midi(id, "m", 4 * bar, 2 * bar, seq)));
    s.edit.loop_range = Range::new(4 * bar, 8 * bar);
    let mut e = Engine::new(s);
    e.execute("markers.add", &json!({"name": "A", "at": 0})).unwrap();
    (e, id, bar)
}

/// Everything a refused command must leave as it was: the document (the map, the retimed clips,
/// the loop and selections, by pointer), the undo and redo history, the command journal.
#[derive(Debug, PartialEq)]
struct Left {
    tempos: Vec<transit_time::TempoEvent>,
    clip_start: Samples,
    loop_range: Range,
    undo: Vec<String>,
    redo: Option<String>,
    journal: Vec<(String, Value)>,
}

fn left(e: &Engine, c: ClipId) -> Left {
    let s = e.session();
    Left {
        tempos: s.tempo.tempos().to_vec(),
        clip_start: s.find_clip(c).unwrap().1.start,
        loop_range: s.edit.loop_range,
        undo: e.undo_history(),
        redo: e.redo_label().map(str::to_string),
        journal: e.journal.clone(),
    }
}

/// Run `id` and assert it was refused for `lock` with nothing changed.
fn assert_refused(e: &mut Engine, c: ClipId, id: &str, p: Value, lock: TempoLock) {
    let doc = e.session_arc();
    let was = left(e, c);
    let err = e.execute(id, &p).expect_err(id);
    assert_eq!(err, refused(lock), "{id}");
    assert!(Arc::ptr_eq(&doc, &e.session_arc()), "{id}: the document is the one before the command");
    assert_eq!(left(e, c), was, "{id}: nothing half-applied");
}

#[test]
fn a_tempo_edit_while_a_take_records_is_refused_and_the_map_is_unchanged() {
    let (mut e, c, bar) = engine();
    e.capabilities = Some(RECORDING);
    // Every tempo command, before and after the playhead: the guard compares maps.
    let edits = [
        ("event.tempo", json!({"bpm": 60, "at": 0})),
        ("event.tempo", json!({"bpm": 100, "at": 8 * bar})),
        ("event.tempo_remove", json!({"at": 8 * bar})),
        ("event.tempo_scale", json!({"factor": 2.0})),
        ("event.tempo_constant", json!({"bpm": 90, "start": 0, "end": 2 * bar})),
        ("event.tempo_linear", json!({"start": 0, "end": 4 * bar, "start_bpm": 100, "end_bpm": 140})),
    ];
    for (id, p) in edits {
        assert_refused(&mut e, c, id, p, TempoLock::Recording);
    }
    assert_eq!(refused(TempoLock::Recording).to_string(), "Tempo can't change while recording. Stop recording first.");
    assert_eq!(TEMPO_LOCKED_RECORDING, refused(TempoLock::Recording).to_string());
    // A merged gesture step (wheel, drag) is refused the same way.
    let doc = e.session_arc();
    let err = e.execute_merged("event.tempo", &json!({"bpm": 121, "at": 0}), "tempo:wheel:0").unwrap_err();
    assert_eq!(err, refused(TempoLock::Recording));
    assert!(Arc::ptr_eq(&doc, &e.session_arc()));
}

#[test]
fn undo_of_a_tempo_edit_while_recording_is_refused() {
    let (mut e, c, bar) = engine();
    e.execute("event.tempo", &json!({"bpm": 60, "at": 0})).unwrap();
    assert_eq!(e.session().find_clip(c).unwrap().1.start, 8 * bar, "stopped: the edit applies and retimes");
    e.capabilities = Some(RECORDING);
    assert_refused(&mut e, c, "edit.undo", json!({}), TempoLock::Recording);
    // The engine's own undo (an interface's rollback) refuses it too, touching nothing.
    let was = left(&e, c);
    assert!(!e.undo());
    assert_eq!(left(&e, c), was);
    // Once the take is over the same undo applies.
    e.capabilities = None;
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(e.session().tempo.tempos()[0].bpm, 120.0);
    assert_eq!(e.session().find_clip(c).unwrap().1.start, 4 * bar);
}

#[test]
fn redo_of_a_tempo_edit_while_recording_is_refused() {
    let (mut e, c, _) = engine();
    e.execute("event.tempo", &json!({"bpm": 60, "at": 0})).unwrap();
    e.execute("edit.undo", &json!({})).unwrap();
    e.capabilities = Some(RECORDING);
    assert_refused(&mut e, c, "edit.redo", json!({}), TempoLock::Recording);
    assert!(!e.redo());
    assert_eq!(e.redo_label(), Some("Tempo Change"), "the step stays redoable");
}

#[test]
fn undo_of_an_edit_that_leaves_the_tempo_alone_still_works_while_recording() {
    let (mut e, _, _) = engine();
    e.capabilities = Some(RECORDING);
    assert_eq!(e.session().markers.len(), 1);
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(e.session().markers.is_empty(), "the marker step is undone");
}

/// A pending Record and the count-in publish `record_engaged` (ADR 0062 section 8), as recording
/// does; the host's mapping from those phases is tested where it lives (the interface's host).
#[test]
fn a_tempo_edit_during_a_count_in_is_refused() {
    let (mut e, c, _) = engine();
    // A count-in: a record operation engaged, the transport running, nothing recorded yet.
    e.capabilities = Some(Capabilities { finalizing: false, ..RECORDING });
    assert_refused(&mut e, c, "event.tempo", json!({"bpm": 60, "at": 0}), TempoLock::Recording);
}

#[test]
fn a_tempo_edit_during_a_real_time_render_is_refused() {
    let (mut e, c, _) = engine();
    e.capabilities = Some(RENDERING);
    assert_refused(&mut e, c, "event.tempo", json!({"bpm": 60, "at": 0}), TempoLock::Rendering);
    assert_refused(&mut e, c, "event.tempo_scale", json!({"factor": 0.5}), TempoLock::Rendering);
    assert_eq!(refused(TempoLock::Rendering).to_string(), "Tempo can't change while a render is running.");
    assert_eq!(TEMPO_LOCKED_RENDERING, refused(TempoLock::Rendering).to_string());
}

fn smf_file(dir: &transit_test_support::TestDir, bpm: Option<f64>) -> String {
    let mut seq = Sequence::default();
    seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: Q });
    let smf = transit_midi::Smf {
        format: 1,
        tracks: vec![transit_midi::SmfTrack { name: "Keys".into(), sequence: seq }],
        tempos: bpm.map(|b| vec![(0, b)]).unwrap_or_default(),
        ..Default::default()
    };
    let path = dir.join("song.mid");
    std::fs::write(&path, transit_midi::write_smf(&smf).unwrap()).unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn an_import_that_brings_a_tempo_map_while_recording_is_refused() {
    let dir = transit_test_support::TestDir::created("tempo-lock-import");
    let (mut e, c, _) = engine();
    e.capabilities = Some(RECORDING);
    let tracks = e.session().tracks.len();
    let path = smf_file(&dir, Some(75.0));
    assert_refused(&mut e, c, "file.import_midi", json!({"path": path}), TempoLock::Recording);
    assert_eq!(e.session().tracks.len(), tracks, "no track of the file is left behind");
    // The same file without its tempo map changes no map and imports.
    e.execute("file.import_midi", &json!({"path": path, "tempo_map": false})).unwrap();
    assert_eq!(e.session().tracks.len(), tracks + 1);
    // A file whose map is the session's own changes nothing of the map either.
    let same = smf_file(&dir, None);
    e.execute("file.import_midi", &json!({"path": same})).unwrap();
    assert_eq!(e.session().tracks.len(), tracks + 2);
}

/// A wheel scroll or a drag is one merged gesture: every step is refused, the first says so.
#[test]
fn a_refused_tempo_gesture_is_said_once() {
    let (mut e, _, _) = engine();
    e.capabilities = Some(RECORDING);
    let step = |e: &mut Engine, bpm: f64| e.execute_merged("event.tempo", &json!({"bpm": bpm, "at": 0}), "tempo:wheel:0").unwrap_err();
    let again = |again| EngineError::TempoLocked { lock: TempoLock::Recording, again };
    assert_eq!(step(&mut e, 121.0), again(false), "the first step says it");
    assert_eq!(step(&mut e, 122.0), again(true));
    assert_eq!(step(&mut e, 123.0), again(true));
    assert_eq!(again(true).to_string(), TEMPO_LOCKED_RECORDING, "the text is the same; only whether it is said changes");
    // The next gesture says it again.
    e.end_merge();
    assert_eq!(step(&mut e, 124.0), again(false));
    // A drag (another key) is its own gesture.
    let drag = e.execute_merged("event.tempo", &json!({"bpm": 125, "at": 0}), "tempo:drag:0").unwrap_err();
    assert_eq!(drag, again(false));
    // A command outside a gesture is a gesture of its own.
    for _ in 0..2 {
        assert_eq!(e.execute("event.tempo", &json!({"bpm": 90, "at": 0})).unwrap_err(), again(false));
    }
}

/// T1 leaves tempo edits while nothing records or renders exactly as they were (T2 changes the
/// transport's part later): the edit applies, retimes musical material and the loop, and makes
/// one undo step and one journal entry, the same while playing as with no host attached.
#[test]
fn a_tempo_edit_while_playing_and_not_recording_applies_as_before() {
    let (mut playing, c, bar) = engine();
    playing.capabilities = Some(PLAYING);
    let (mut plain, _, _) = engine();
    for e in [&mut playing, &mut plain] {
        e.execute("event.tempo", &json!({"bpm": 60, "at": 0})).unwrap();
        // A wheel gesture on the tempo at bar 9 (sample 16 bars of 120 BPM once bar 1 is at 60).
        e.execute_merged("event.tempo", &json!({"bpm": 61, "at": 16 * bar}), "tempo:wheel:x").unwrap();
        e.execute_merged("event.tempo", &json!({"bpm": 62, "at": 16 * bar}), "tempo:wheel:x").unwrap();
        e.end_merge();
    }
    assert_eq!(left(&playing, c), left(&plain, c));
    let s = playing.session();
    assert_eq!(s.tempo.tempos().iter().map(|t| (t.tick, t.bpm)).collect::<Vec<_>>(), [(0, 60.0), (32 * Q, 62.0)]);
    assert_eq!(s.find_clip(c).unwrap().1.start, 8 * bar, "the clip keeps bar 5 at half the tempo");
    assert_eq!(s.edit.loop_range, Range::new(8 * bar, 16 * bar), "the loop keeps bars 5 to 9");
    assert_eq!(playing.undo_history(), ["New Memory Location", "Tempo Change", "Tempo Change"]);
    assert_eq!(playing.journal.len(), 3, "the marker, the typed edit and one entry for the wheel gesture");
}

/// A MIDI clip whose loop cycle is the 64-sample minimum: any faster tempo would squeeze it away.
fn minimum_loop() -> (Engine, ClipId) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let id = s.new_clip_id();
    let mut c = Clip::midi(id, "tiny", 0, 1000, Sequence::default());
    c.looping = Some(transit_model::ClipLoop { start: 0, end: 64 });
    assert!(crate::edit::place_clip(&mut s, t, c));
    (Engine::new(s), id)
}

/// While the map is held the lock decides first: a tempo step that would also squeeze a loop away
/// says the lock's text, once per gesture, not the squeeze. With nothing held the squeeze still
/// speaks as before.
#[test]
fn a_held_tempo_step_that_would_squeeze_a_loop_says_the_lock_first() {
    let (mut e, id) = minimum_loop();
    let squeeze = e.execute("event.tempo", &json!({"bpm": 121, "at": 0})).unwrap_err();
    assert!(matches!(squeeze, EngineError::BadParams(..)) && squeeze.to_string().contains("tiny"), "{squeeze}");
    for (caps, lock) in [(RECORDING, TempoLock::Recording), (RENDERING, TempoLock::Rendering)] {
        e.capabilities = Some(caps);
        let doc = e.session_arc();
        assert_eq!(e.execute("event.tempo", &json!({"bpm": 121, "at": 0})).unwrap_err(), refused(lock));
        assert_eq!(e.execute("event.tempo_scale", &json!({"factor": 2.0})).unwrap_err(), refused(lock));
        let step = |e: &mut Engine, bpm: f64| e.execute_merged("event.tempo", &json!({"bpm": bpm, "at": 0}), "tempo:wheel:0").unwrap_err();
        assert_eq!(step(&mut e, 121.0), refused(lock), "the first step of the gesture says it");
        assert_eq!(step(&mut e, 122.0), EngineError::TempoLocked { lock, again: true }, "a later step says nothing");
        e.end_merge();
        assert!(Arc::ptr_eq(&doc, &e.session_arc()), "nothing changed");
    }
    e.capabilities = None;
    assert_eq!(e.session().find_clip(id).unwrap().1.looping, Some(transit_model::ClipLoop { start: 0, end: 64 }));
}

/// A meter change leaves the sample-to-tick mapping alone (ADR 0066 section 3): not refused.
#[test]
fn a_meter_change_while_recording_is_not_refused() {
    let (mut e, _, _) = engine();
    e.capabilities = Some(RECORDING);
    e.execute("event.meter", &json!({"numerator": 3, "denominator": 4, "at": 0})).unwrap();
    assert_eq!(e.session().tempo.meter_at_tick(0).numerator, 3);
}

/// Replacing the session is not a tempo edit: the saved snapshot is replaced with the document.
/// (While a take is engaged replacement is refused on its own, `blocked_while_recording`. While a
/// render's job runs the interface refuses it before the engine runs it; once the job has ended
/// and the render only waits for its Stop, a replacement cancels the render and resets.)
#[test]
fn replacing_the_session_is_not_a_tempo_edit() {
    let (mut e, _, _) = engine();
    e.capabilities = Some(RENDERING);
    e.execute("session.close", &json!({})).unwrap();
    assert_eq!(e.session().tempo.tempos(), transit_time::TempoMap::default().tempos());
}
