//! Scenes of the placement tests: one pass recorded on the audio track A (over an old clip) and the
//! MIDI track M, either placed by Stop or refused and retained as a kept pass. Take files and
//! journals are synthetic, written to test folders; the latch, identities and times are fixed.

use super::fixture::{FRAMES, KEPT_AT, Kept, write_take};
use crate::Engine;
use crate::io::{MidiPass, PassPlaced, Recording, Take, place_pass, place_pass_as};
use crate::kept_pass::{KeptIndex, Retention, discover, retain_fixture};
use crate::midi_journal::{Header, Latch, Record, Writer};
use crate::midi_take::{Msg, RecEvent};
use serde_json::json;
use std::path::{Path, PathBuf};
use transit_model::{Clip, PassId, Session, TrackId};
use transit_time::Range;

/// The loop of the looped scenes, and the length of a plain take.
pub(super) const L: i64 = FRAMES;
/// The count-in of the looped scenes, in samples.
pub(super) const COUNT_IN: i64 = 2_400;

/// Why Stop would not place the pass.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Cause {
    /// Nothing: Stop places it.
    Nothing,
    /// A is frozen and the take must copy its playlist.
    Frozen,
    /// The old clip under the take is numbered `u32::MAX`: no number is left for the pass.
    Exhausted,
}

/// How the pass is timed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Timing {
    /// One take of `L` frames, one note.
    Plain,
    /// Three laps of a loop of `L` with a count-in, a pickup played in the count-in, an empty
    /// middle lap and a note still held at Stop.
    Looped,
    /// One take of `L` frames punched to its middle half (a punch keeps no pickup).
    Punched,
}

/// A recorded pass, not placed yet.
pub(super) struct Scene {
    pub e: Engine,
    pub a: TrackId,
    pub m: TrackId,
    pub plan: Recording,
    pub takes: Vec<(TrackId, PathBuf)>,
    pub journal: PathBuf,
    pub events: Vec<RecEvent>,
    pub stop: i64,
}

pub(super) fn track(e: &mut Engine, name: &str, kind: &str) -> TrackId {
    TrackId(e.execute("track.new", &json!({"name": name, "kind": kind, "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap())
}

/// The session before the pass: A with an old clip over `[0, L)`, and M; `cause` applied.
pub(super) fn session(cause: Cause) -> (Engine, TrackId, TrackId) {
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    let s = e.session_mut();
    let buf = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; usize::try_from(L).unwrap()]] };
    let src = crate::io::add_source(s, "Old", buf, None, transit_audio_io::FileFormat::Wav);
    let id = s.new_clip_id();
    let mut old = Clip::audio(id, "Old", src, 0, 0, L);
    if cause == Cause::Exhausted {
        old.take = Some(u32::MAX);
    }
    assert!(crate::edit::place_clip(s, a, old));
    if cause == Cause::Frozen {
        let frozen = transit_model::Frozen { source: transit_model::SourceId(999), start: 0, length: 10, hash: 0, revision: 0, latency: 0 };
        s.track_mut(a).unwrap().freeze = Some(frozen);
    }
    (e, a, m)
}

/// The pass of `timing` recorded in `dir` on the session of `cause`.
pub(super) fn scene(dir: &Path, cause: Cause, timing: Timing) -> Scene {
    let (e, a, m) = session(cause);
    let take = dir.join("Audio Files/A_01.wav");
    let journal = dir.join("Audio Files/Song_1.midijournal");
    let (frames, plan_of): (i64, Box<dyn Fn(Vec<Take>) -> Recording>) = match timing {
        Timing::Plain => (L, Box::new(|takes| Recording { rate: 48_000, takes, end: Some(L), count_in: Some(0), ..Recording::new(0) })),
        Timing::Looped => (
            3 * L,
            Box::new(|takes| Recording {
                rate: 48_000,
                takes,
                cycle: Some(Range::new(0, L)),
                end: Some(3 * L),
                count_in: Some(COUNT_IN),
                ..Recording::new(0)
            }),
        ),
        Timing::Punched => (
            L,
            Box::new(|takes| Recording {
                rate: 48_000,
                takes,
                punch: Some(Range::new(L / 4, 3 * L / 4)),
                end: Some(L),
                count_in: Some(0),
                ..Recording::new(0)
            }),
        ),
    };
    write_take(&take, frames);
    let mut plan = plan_of(vec![Take::new(a, take.clone(), 1)]);
    plan.midi_journal = Some(journal.clone());
    // The latch is the count-in's end: a record before it is played in the count-in.
    let latch = plan.count_in.unwrap();
    let rec = |at: i64, msg| Record {
        frame: u64::try_from(at + latch).unwrap(),
        track: m,
        channel: 0,
        approximate: false,
        msg,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
    };
    let on = |pitch| Msg::NoteOn { pitch, velocity: 90 };
    let off = |pitch| Msg::NoteOff { pitch, velocity: 0 };
    let records = match timing {
        Timing::Plain | Timing::Punched => vec![rec(100, on(60)), rec(2_000, off(60)), rec(2_400, on(62)), rec(4_000, off(62))],
        Timing::Looped => vec![rec(-1_200, on(60)), rec(1_000, off(60)), rec(L / 2, on(62)), rec(L / 2 + 500, off(62)), rec(2 * L + 1_000, on(64))],
    };
    write_journal_at(&journal, &plan, u64::try_from(latch).unwrap(), vec![m], &records);
    let events = crate::midi_journal::read(&journal).unwrap().events();
    let stop = plan.end.unwrap();
    Scene { e, a, m, takes: vec![(a, take)], plan, journal, events, stop }
}

/// The scene's MIDI replaced by one note played at 100 samples and still held at Stop.
pub(super) fn held(sc: &mut Scene) {
    let on = Record {
        frame: 100,
        track: sc.m,
        channel: 0,
        approximate: false,
        msg: Msg::NoteOn { pitch: 67, velocity: 90 },
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
    };
    write_journal_at(&sc.journal, &sc.plan, 0, vec![sc.m], &[on]);
    sc.events = crate::midi_journal::read(&sc.journal).unwrap().events();
}

/// A journal for `plan` latched at the output frame `latch`.
pub(super) fn write_journal_at(path: &Path, plan: &Recording, latch: u64, tracks: Vec<TrackId>, records: &[Record]) {
    let latch = Latch { output_frame: latch, position: 0, device_rate: 48_000, session_rate: 48_000 };
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(path);
    let mut w = Writer::new(path.to_path_buf());
    w.append(&Header::new(latch, plan, plan.cycle, tracks), records, records.len()).unwrap();
    w.flush().unwrap();
}

/// Place the scene's pass as Stop places it.
pub(super) fn stop(sc: &mut Scene) -> PassPlaced {
    let midi = MidiPass { shifts: Default::default(), plan: &sc.plan, events: &sc.events, stop: sc.stop, wrap: sc.plan.cycle, held: &[] };
    let placed = place_pass(&mut sc.e, &sc.plan, sc.takes.clone(), true, Some(midi));
    assert_eq!(placed.refused, None, "Stop places the pass");
    placed
}

/// Refuse the scene's pass as Stop refuses it, with the identity `pass`, and retain it under `root`.
pub(super) fn keep(mut sc: Scene, root: &Path, pass: PassId) -> Kept {
    let midi = MidiPass { shifts: Default::default(), plan: &sc.plan, events: &sc.events, stop: sc.stop, wrap: sc.plan.cycle, held: &[] };
    let placed = place_pass_as(&mut sc.e, &sc.plan, sc.takes.clone(), true, Some(midi), Some(pass));
    assert!(placed.refused.is_some(), "the pass is refused");
    let kept = placed.kept.expect("the refusal says what it tagged");
    let retention = Retention { kept: &kept, kept_at: KEPT_AT, midi_stop: Some(sc.stop), end: sc.plan.end, resume: None };
    let folder = retain_fixture(root, sc.e.session(), None, &sc.plan, &retention).unwrap();
    Kept { e: sc.e, root: root.to_path_buf(), folder, plan: sc.plan, journal: sc.journal, a: sc.a, m: sc.m, kept }
}

/// Everything a refused retry must leave as it was: the document, its history and modified state,
/// what the engine said and counted, its command journal, the previous selection, and the gesture
/// in progress (its undo key and tempo gesture).
#[derive(Debug, PartialEq)]
pub(super) struct State {
    doc: String,
    undo: Vec<String>,
    redo: Option<String>,
    pushes: u64,
    dirty: bool,
    messages: Vec<String>,
    said: u64,
    short_laps: u64,
    journal: Vec<(String, serde_json::Value)>,
    last_selection: Option<(Range, Vec<TrackId>)>,
    merge_key: Option<String>,
    tempo_gesture: Option<(String, usize)>,
}

pub(super) fn state(e: &Engine) -> State {
    State {
        doc: e.session().to_json().unwrap(),
        undo: e.undo_history(),
        redo: e.redo_label().map(str::to_string),
        pushes: e.undo_pushes(),
        dirty: e.is_dirty(),
        messages: e.messages.clone(),
        said: e.message_pushes(),
        short_laps: e.short_laps(),
        journal: e.journal.clone(),
        last_selection: e.last_selection.clone(),
        merge_key: e.merge_key.clone(),
        tempo_gesture: e.tempo_gesture.as_ref().map(|g| (g.key.clone(), g.journal_len)),
    }
}

/// A tempo gesture in progress under the undo key `key`, as a held tempo drag leaves it.
pub(super) fn hold_tempo_gesture(e: &mut Engine, key: &str) {
    e.merge_key = Some(key.to_string());
    let (source, result) = (std::sync::Arc::clone(&e.doc), std::sync::Arc::clone(&e.doc));
    e.tempo_gesture = Some(crate::TempoGesture { key: key.to_string(), source, result, journal_len: e.journal.len() });
}

/// One clip as the comparisons see it: no ids.
#[derive(Debug, PartialEq)]
pub(super) struct Seen {
    name: String,
    start: i64,
    len: i64,
    offset: i64,
    take: Option<u32>,
    /// The audio of its source, or its notes.
    content: String,
}

/// Each playlist of `t` (name and clips by start) and which plays.
pub(super) fn picture(s: &Session, t: TrackId) -> (usize, Vec<(String, Vec<Seen>)>) {
    let track = s.track(t).unwrap();
    let playlists = track
        .playlists
        .iter()
        .map(|p| {
            let mut clips: Vec<Seen> = p
                .clips
                .iter()
                .map(|c| {
                    let content = match &c.content {
                        transit_model::ClipContent::Audio { source, .. } => {
                            format!(
                                "{:?}",
                                s.pool
                                    .get(*source)
                                    .map(|a| (a.frames(), a.buffer.channels.iter().map(|ch| ch.iter().sum::<f32>()).collect::<Vec<_>>()))
                            )
                        }
                        other => format!("{other:?}"),
                    };
                    let offset = match &c.content {
                        transit_model::ClipContent::Audio { offset, .. } => *offset,
                        _ => 0,
                    };
                    Seen { name: c.name.clone(), start: c.start, len: c.length, offset, take: c.take, content }
                })
                .collect();
            clips.sort_by_key(|c| (c.start, c.len));
            (p.name.clone(), clips)
        })
        .collect();
    (track.active_playlist, playlists)
}

/// The kept index under `root`.
pub(super) fn index(root: &Path) -> KeptIndex {
    discover(root)
}
