//! A pass with parts, placed in the engine's own session: where each take lies, which plays, what stays
//! in the file. The take file is a ramp, so every clip's audio says which frame of the input it is.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::Engine;
use crate::io::{MidiOutcome, MidiPass, PassPlaced, Recording, Take, place_parts, place_pass};
use crate::midi_take::{Held, RecEvent};
use serde_json::json;
use std::path::PathBuf;
use transit_midi::{CtrlKind, Sequence};
use transit_model::{Clip, ClipContent};
use transit_test_support::TestDir;

/// 120 BPM at 48 kHz: one tick is 25 samples.
const TICK: Samples = 25;

pub(super) struct Rig {
    pub(super) e: Engine,
    dir: TestDir,
    pub(super) vox: TrackId,
    pub(super) keys: TrackId,
    pub(super) file: PathBuf,
    frames: usize,
}

pub(super) fn rig(name: &str, frames: usize) -> Rig {
    let dir = TestDir::new(name);
    let file = dir.join("Audio Files/Vox_01.wav");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap();
    bytes.extend((0..frames).flat_map(|i| (i as f32 / 1_000_000.0).to_le_bytes()));
    std::fs::write(&file, bytes).unwrap();
    let mut e = Engine::default();
    let vox = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let keys = TrackId(e.execute("track.new", &json!({"name": "Keys", "kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    Rig { e, dir, vox, keys, file, frames }
}

impl Rig {
    fn plan(&self, start: Samples) -> Recording {
        let takes = vec![Take::new(self.vox, self.file.clone(), 1)];
        Recording { rate: 48_000, count_in: Some(0), takes, ..Recording::new(start) }
    }

    fn place_with(&mut self, plan: &Recording, held: &[Held], parts: &PassParts) -> PassPlaced {
        let midi = MidiPass { shifts: Default::default(), plan, events: &[], stop: 0, wrap: None, held };
        place_parts(&mut self.e, plan, vec![(self.vox, self.file.clone())], Some(midi), parts, false)
    }

    fn place(&mut self, parts: &PassParts) -> PassPlaced {
        let plan = self.plan(parts.parts[0].begin.position);
        self.place_with(&plan, &[], parts)
    }

    /// What plays on `track`: (start, end, the file frame or the notes, take number).
    pub(super) fn plays(&self, track: TrackId) -> Vec<(Samples, Samples, Vec<i64>, Option<u32>)> {
        shown(self.e.session().track(track).unwrap().clips())
    }

    /// The same of every playlist that holds something and does not play.
    pub(super) fn others(&self, track: TrackId) -> Vec<(Samples, Samples, Vec<i64>, Option<u32>)> {
        let t = self.e.session().track(track).unwrap();
        t.playlists.iter().enumerate().filter(|(i, _)| *i != t.active_playlist).flat_map(|(_, p)| shown(&p.clips)).collect()
    }

    fn playlists(&self, track: TrackId) -> usize {
        self.e.session().track(track).unwrap().playlists.len()
    }

    pub(super) fn sequence(&self, take: u32) -> Sequence {
        let t = self.e.session().track(self.keys).unwrap();
        let clip = t.playlists.iter().flat_map(|p| &p.clips).find(|c| c.take == Some(take)).unwrap();
        let ClipContent::Midi { sequence } = &clip.content else { panic!("a MIDI clip") };
        sequence.clone()
    }

    pub(super) fn notices(&self) -> Vec<String> {
        self.e.notices().events().map(|n| n.reason.clone()).collect()
    }
}

fn shown(clips: &[Clip]) -> Vec<(Samples, Samples, Vec<i64>, Option<u32>)> {
    let mut out: Vec<_> = clips
        .iter()
        .map(|c| {
            let holds = match &c.content {
                ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| i64::from(n.pitch)).collect(),
                _ => vec![c.source_offset()],
            };
            (c.start, c.end(), holds, c.take)
        })
        .collect();
    out.sort();
    out
}

/// A part that began at output frame `frame` and session position `at`, `len` long at the session's
/// tempo, its audio heard `len` after `from` samples of the pass.
fn part(number: u16, frame: u64, at: Samples, from: Samples, len: Samples) -> Part {
    let end = Edge { frame: frame + len as u64, position: at + len };
    Part { number, begin: Edge { frame, position: at }, end, audio: PartAudio::Heard { from, to: from + len, late: 0, unplaced: 0 } }
}

fn ev(track: TrackId, instant: i64, place: Option<(u16, Samples)>, msg: Msg) -> PartEvent {
    PartEvent { track, channel: 0, msg, instant, place: place.map(|(part, at)| Place { part, at }) }
}

pub(super) fn note(track: TrackId, part: &Part, after: Samples, pitch: u8, len: Samples) -> [PartEvent; 2] {
    let (frame, at) = (part.begin.frame as i64 + after, part.begin.position + after);
    [
        ev(track, frame, Some((part.number, at)), Msg::NoteOn { pitch, velocity: 90 }),
        ev(track, frame + len, Some((part.number, at + len)), Msg::NoteOff { pitch, velocity: 0 }),
    ]
}

pub(super) fn cc(track: TrackId, instant: i64, place: Option<(u16, Samples)>, cc: u8, value: u8) -> PartEvent {
    ev(track, instant, place, Msg::Cc { cc, value })
}

fn pass(parts: Vec<Part>, events: Vec<PartEvent>) -> PassParts {
    PassParts { parts, events, ..PassParts::default() }
}

/// The master starts again from the top: two takes over the same bars, the newer one playing, the older
/// kept whole under it. The audio of the second begins at the input heard at its start, not at the
/// pass's; one number for the part on both tracks; one undo step.
#[test]
fn a_restart_from_the_top_gives_two_takes_and_the_newer_plays() {
    let mut r = rig("parts-top", 100_000);
    let (a, b) = (part(0, 1_000, 0, 0, 48_000), part(1, 60_000, 0, 59_000, 30_000));
    let events = [note(r.keys, &a, 10_000, 60, 1_000), note(r.keys, &b, 5_000, 72, 1_000)].concat();
    let steps = r.e.undo_history().len();
    let placed = r.place(&pass(vec![a, b], events));
    assert_eq!(placed.refused, None);
    assert_eq!((placed.audio_takes, placed.midi_takes), (2, 2));
    assert_eq!(placed.midi_notes, 2, "the older take's too, which is not in the clip it was placed as");
    assert_eq!(r.plays(r.vox), vec![(0, 30_000, vec![59_000], Some(2)), (30_000, 48_000, vec![30_000], Some(1))]);
    assert_eq!(r.others(r.vox), vec![(0, 30_000, vec![0], Some(1))]);
    assert_eq!(r.plays(r.keys), vec![(0, 30_000, vec![72], Some(2)), (30_000, 48_000, vec![], Some(1))]);
    assert_eq!(r.others(r.keys), vec![(0, 30_000, vec![60], Some(1))]);
    assert_eq!(r.e.undo_history().len(), steps + 1);
    r.e.undo();
    assert!(r.plays(r.vox).is_empty() && r.plays(r.keys).is_empty());
}

/// Stop and Continue: the second take lies where the master went on. Both play, and no empty playlist is
/// left behind. Touching takes the same.
#[test]
fn takes_apart_from_each_other_all_play() {
    for at in [96_000, 48_000] {
        let mut r = rig("parts-apart", 100_000);
        let (a, b) = (part(0, 0, 0, 0, 48_000), part(1, 60_000, at, 60_000, 20_000));
        let events = [note(r.keys, &a, 10_000, 60, 1_000), note(r.keys, &b, 5_000, 72, 1_000)].concat();
        r.place(&pass(vec![a, b], events));
        assert_eq!(r.plays(r.vox), vec![(0, 48_000, vec![0], Some(1)), (at, at + 20_000, vec![60_000], Some(2))]);
        assert_eq!(r.plays(r.keys), vec![(0, 48_000, vec![60], Some(1)), (at, at + 20_000, vec![72], Some(2))]);
        assert_eq!((r.playlists(r.vox), r.playlists(r.keys)), (1, 1));
    }
}

/// A short take inside a long one, and then a longer one over both. Saved and opened again, everything
/// lies where it lay.
#[test]
fn nested_takes_are_kept_and_survive_a_save() {
    let mut r = rig("parts-nested", 200_000);
    let parts = [part(0, 0, 0, 0, 60_000), part(1, 70_000, 20_000, 70_000, 10_000), part(2, 90_000, 10_000, 90_000, 30_000)];
    let events = parts.iter().zip([60, 62, 64]).flat_map(|(p, pitch)| note(r.keys, p, 1_000, pitch, 500)).collect();
    r.place(&pass(parts.to_vec(), events));
    assert_eq!(r.plays(r.vox), vec![(0, 10_000, vec![0], Some(1)), (10_000, 40_000, vec![90_000], Some(3)), (40_000, 60_000, vec![40_000], Some(1))]);
    let held: Samples = r.others(r.vox).iter().map(|c| c.1 - c.0).sum();
    assert_eq!(held, 30_000 + 10_000, "the rest of the first and all of the second are kept");
    let before = (r.plays(r.vox), r.others(r.vox), r.plays(r.keys), r.others(r.keys));
    let path = r.dir.join("s.transit");
    crate::io::save_session(&mut r.e, &path.to_string_lossy()).unwrap();
    r.e = Engine::default();
    crate::io::open_session(&mut r.e, &path.to_string_lossy()).unwrap();
    assert_eq!((r.plays(r.vox), r.others(r.vox), r.plays(r.keys), r.others(r.keys)), before);
}

/// A pass whose clock never stopped is one part, and is placed as a straight pass, to the last field of
/// the session: over nothing, and overdubbed into the clip that is there.
#[test]
fn one_part_is_placed_as_a_pass_without_parts() {
    for over in [false, true] {
        let sessions = [false, true].map(|with_parts| {
            let mut r = rig("parts-one", 48_000);
            if over {
                let s = r.e.session_mut();
                let id = s.new_clip_id();
                assert!(crate::edit::place_clip(s, r.keys, Clip::midi(id, "old", 0, 96_000, Sequence::default())));
            }
            let a = part(0, 0, 2_000, 0, r.frames as Samples);
            let events = note(r.keys, &a, 10_000, 60, 1_000);
            let plan = Recording { end: Some(48_000), ..r.plan(2_000) };
            let old: Vec<RecEvent> = events
                .iter()
                .map(|e| RecEvent { track: e.track, channel: 0, offset: e.place.unwrap().at - 2_000, tempo_shift: 0, msg: e.msg })
                .collect();
            let placed = if with_parts {
                r.place_with(&plan, &[], &pass(vec![a], events.to_vec()))
            } else {
                let midi = MidiPass { shifts: Default::default(), plan: &plan, events: &old, stop: 48_000, wrap: None, held: &[] };
                place_pass(&mut r.e, &plan, vec![(r.vox, r.file.clone())], true, Some(midi))
            };
            assert!(matches!(placed.midi, MidiOutcome::Placed(_)));
            let mut json = serde_json::to_value(r.e.session()).unwrap();
            for source in json["sources"].as_array_mut().unwrap() {
                source["path"] = json!("");
            }
            json
        });
        assert_eq!(sessions[0], sessions[1], "over a clip: {over}");
    }
}

/// A track silent in a part has no take for it, and its later take keeps the part's number. An empty part
/// (stopped before anything was heard) has none on any track.
#[test]
fn a_silent_track_and_an_empty_part_give_no_take() {
    let mut r = rig("parts-silent", 200_000);
    let (a, empty, c) = (part(0, 0, 0, 0, 40_000), part(1, 50_000, 0, 50_000, 0), part(2, 60_000, 0, 60_000, 40_000));
    let events = note(r.keys, &c, 1_000, 60, 500).to_vec();
    let placed = r.place(&pass(vec![a, empty, c], events));
    assert_eq!((placed.audio_takes, placed.midi_takes), (2, 1));
    assert_eq!(r.plays(r.vox), vec![(0, 40_000, vec![60_000], Some(3))]);
    assert_eq!(r.plays(r.keys), vec![(0, 40_000, vec![60], Some(3))]);
}

/// A note with no release in its part ends with the part, and nothing is taken up again in the next.
#[test]
fn a_held_note_ends_with_its_part() {
    let mut r = rig("parts-held", 200_000);
    let (a, b) = (part(0, 0, 0, 0, 40_000), part(1, 50_000, 0, 50_000, 40_000));
    let on = note(r.keys, &a, 10_000, 60, 0)[0];
    let late = ev(r.keys, 51_000, Some((1, 1_000)), Msg::NoteOff { pitch: 60, velocity: 0 });
    r.place(&pass(vec![a, b], [vec![on, late], note(r.keys, &b, 5_000, 72, 500).to_vec()].concat()));
    let notes = |take| r.sequence(take).notes.iter().map(|n| (n.pitch, n.start * TICK, n.length * TICK)).collect::<Vec<_>>();
    assert_eq!(notes(1), vec![(60, 10_000, 30_000)]);
    assert_eq!(notes(2), vec![(72, 5_000, 500)]);
}

/// No attack is given up because a release is missing. A key held across the stop and struck again in the next part
/// gives a note in each: the first cut at the stop, the second ended by the release on its key. One whose
/// release never comes ends where its key is struck next, or with the part.
#[test]
fn a_note_ends_at_its_release_the_next_attack_on_its_key_or_its_parts_end() {
    let mut r = rig("parts-attacks", 200_000);
    let (a, b) = (part(0, 0, 0, 0, 40_000), part(1, 50_000, 0, 50_000, 40_000));
    let on = |p: &Part, after, pitch| note(r.keys, p, after, pitch, 0)[0];
    let off = |p: &Part, after, pitch| note(r.keys, p, after, pitch, 0)[1];
    let other_channel = PartEvent { channel: 1, ..on(&b, 6_500, 62) };
    let events = vec![
        on(&a, 10_000, 60),
        on(&b, 5_000, 60),
        off(&b, 6_000, 60),
        // The release of the first one, late.
        off(&b, 6_250, 60),
        on(&b, 7_000, 60),
        on(&b, 8_000, 60),
        off(&b, 8_500, 60),
        on(&b, 6_000, 62),
        other_channel,
        PartEvent { channel: 1, ..off(&b, 7_500, 62) },
    ];
    r.place(&pass(vec![a, b], events));
    let notes = |take| {
        let mut notes: Vec<_> = r.sequence(take).notes.iter().map(|n| (n.channel, n.pitch, n.start * TICK, n.length * TICK)).collect();
        notes.sort_unstable();
        notes
    };
    assert_eq!(notes(1), [(0, 60, 10_000, 30_000)]);
    let second = [(0, 60, 5_000, 1_000), (0, 60, 7_000, 1_000), (0, 60, 8_000, 500), (0, 62, 6_000, 34_000), (1, 62, 6_500, 1_000)];
    assert_eq!(notes(2), second);
}

/// Where a key is struck again before its first release, a pass with parts and one without do not agree yet. Without
/// parts a release ends the note that has sounded longest, so the two overlap. With parts a key holds one note, which
/// ends at the next attack, and the second release has nothing left to end.
#[test]
fn a_key_struck_again_before_its_release_overlaps_only_without_parts() {
    let notes = |with_parts: bool| {
        let mut r = rig("parts-overlap", 200_000);
        let a = part(0, 0, 0, 0, 40_000);
        let events = [note(r.keys, &a, 1_000, 60, 2_000), note(r.keys, &a, 2_000, 60, 2_000)].concat();
        if with_parts {
            r.place(&pass(vec![a], events));
        } else {
            let plan = Recording { takes: Vec::new(), ..r.plan(0) };
            let events: Vec<RecEvent> =
                (events.iter()).map(|e| RecEvent { track: e.track, channel: 0, offset: e.place.unwrap().at, tempo_shift: 0, msg: e.msg }).collect();
            crate::midi_take::place_midi_recording_wrapping(&mut r.e, &plan, &events, 40_000, None);
        }
        let ClipContent::Midi { sequence } = &r.e.session().track(r.keys).unwrap().clips()[0].content else { panic!("a MIDI clip") };
        sequence.notes.iter().map(|n| (n.start * TICK, n.length * TICK)).collect::<Vec<_>>()
    };
    assert_eq!(notes(false), [(1_000, 2_000), (2_000, 2_000)]);
    assert_eq!(notes(true), [(1_000, 1_000), (2_000, 1_000)]);
}

/// A part in which only a key from before it comes up holds nothing: it gives no take, and a note played just before
/// it is still all it holds.
#[test]
fn a_release_alone_makes_no_take() {
    let mut r = rig("parts-release-alone", 200_000);
    let (a, b, c) = (part(0, 0, 0, 0, 40_000), part(1, 50_000, 0, 50_000, 40_000), part(2, 100_000, 48_000, 100_000, 40_000));
    let [on, _] = note(r.keys, &a, 10_000, 60, 0);
    let off = |p: &Part| note(r.keys, p, 1_000, 60, 0)[1];
    let events = [vec![on, off(&b), off(&c)], note(r.keys, &c, -500, 62, 250).to_vec()].concat();
    let placed = r.place(&pass(vec![a, b, c], events));
    assert_eq!(placed.midi_takes, 2);
    assert_eq!(r.plays(r.keys), [(0, 40_000, vec![60], Some(1)), (47_500, 88_000, vec![62], Some(3))]);
    assert_eq!(r.notices().iter().filter(|n| n.contains("contains only")).count(), 1);
}

/// A take of a later part begins with the controllers as they were when it began: the pass's snapshot, then
/// every move in the order it was played, also one during the pause and one whose position lies after the
/// restart's. The first take, started by the master, is given none, as any straight take.
#[test]
fn a_later_take_begins_with_the_controllers_in_the_order_played() {
    let mut r = rig("parts-ctrl", 200_000);
    let (a, b) = (part(0, 0, 0, 0, 40_000), part(1, 50_000, 0, 50_000, 40_000));
    let held = |cc, value, order| Held { track: r.keys, channel: 0, msg: Msg::Cc { cc, value }, order };
    let held = [held(7, 100, 1), held(64, 127, 2), held(1, 5, 3)];
    let mut events = vec![
        cc(r.keys, 30_000, Some((0, 30_000)), 1, 90),
        cc(r.keys, 45_000, None, 64, 0),
        cc(r.keys, 46_000, None, 11, 33),
        cc(r.keys, 52_000, Some((1, 2_000)), 1, 20),
    ];
    events.extend(note(r.keys, &a, 1_000, 60, 500));
    events.extend(note(r.keys, &b, 5_000, 72, 500));
    let parts = pass(vec![a, b], events);
    let plan = r.plan(0);
    r.place_with(&plan, &held, &parts);
    let ctrls = |s: Sequence| s.ctrls.iter().map(|c| (c.tick * TICK, c.kind, c.value)).collect::<Vec<_>>();
    assert_eq!(ctrls(r.sequence(1)), vec![(30_000, CtrlKind::Cc(1), 90)]);
    assert_eq!(
        ctrls(r.sequence(2)),
        vec![(0, CtrlKind::Cc(7), 100), (0, CtrlKind::Cc(1), 90), (0, CtrlKind::Cc(11), 33), (2_000, CtrlKind::Cc(1), 20)]
    );
}

/// From where captured MIDI was lost on, a take is given no controller state: it could be wrong.
#[test]
fn after_a_loss_a_take_is_given_no_controllers() {
    let mut r = rig("parts-lost", 200_000);
    let parts = [part(0, 0, 0, 0, 20_000), part(1, 30_000, 0, 30_000, 20_000), part(2, 60_000, 0, 60_000, 20_000)];
    let mut events = vec![cc(r.keys, 1_000, Some((0, 1_000)), 1, 90)];
    events.extend(parts.iter().flat_map(|p| note(r.keys, p, 5_000, 60, 500)));
    r.place(&PassParts { lost_from: Some(35_000), ..pass(parts.to_vec(), events) });
    assert_eq!(r.sequence(2).ctrls.len(), 1, "it began before the loss");
    assert_eq!(r.sequence(3).ctrls.len(), 0);
}

/// A note played just before a part begins is kept in its take, before the clip's start. Where a take
/// holds nothing else the clip begins with it, and says so.
#[test]
fn a_pickup_is_kept_before_the_clips_start() {
    let mut r = rig("parts-pickup", 200_000);
    let (a, b) = (part(0, 0, 48_000, 0, 20_000), part(1, 50_000, 48_000, 50_000, 40_000));
    let pickup = |p: &Part, pitch| note(r.keys, p, -500, pitch, 250);
    let events = [pickup(&a, 60), pickup(&b, 62), note(r.keys, &b, 5_000, 72, 500)].concat();
    r.place(&pass(vec![a, b], events));
    let first = |take| r.sequence(take).notes.iter().map(|n| (n.pitch, n.start * TICK)).collect::<Vec<_>>();
    assert_eq!(first(1), vec![(60, 0)]);
    assert_eq!(first(2), vec![(62, -500), (72, 5_000)]);
    assert!(r.plays(r.keys).contains(&(48_000, 88_000, vec![62, 72], Some(2))));
    assert!(r.plays(r.keys).contains(&(47_500, 48_000, vec![60], Some(1))));
    assert_eq!(r.notices().iter().filter(|n| n.contains("contains only")).count(), 1);
}

/// What the input's timing could not settle is not placed, and said with where it is; the rest stands.
/// The MIDI of every part is placed.
#[test]
fn audio_with_no_known_place_is_said_and_the_rest_placed() {
    let mut r = rig("parts-refused", 48_000 * 100);
    let (a, b, c) = (part(0, 0, 0, 0, 40_000), part(1, 50_000, 0, 48_000 * 72, 40_000), part(2, 100_000, 96_000, 100_000, 40_000));
    let a = Part { audio: PartAudio::Heard { from: 0, to: 37_120, late: 0, unplaced: 2_880 }, ..a };
    let b = Part { audio: PartAudio::NotKnown { after: 48_000 * 72 }, ..b };
    let events = [&a, &b, &c].into_iter().flat_map(|p| note(r.keys, p, 1_000, 60, 500)).collect();
    let placed = r.place(&pass(vec![a, b, c], events));
    assert_eq!((placed.audio_takes, placed.midi_takes), (2, 3));
    assert_eq!(r.plays(r.vox), vec![(0, 37_120, vec![0], Some(1)), (96_000, 136_000, vec![100_000], Some(3))]);
    assert_eq!(
        r.notices(),
        vec![
            "The last 60 ms before the 1st restart could not be placed. They are in Vox_01.wav. \
             The take after the 1st restart could not be placed. It is in Vox_01.wav from 1:12."
        ]
    );
}

/// With no known place for the pass's first start, no later one has a place in the file either: the audio is
/// kept, listed and said, once. The MIDI does not depend on it.
#[test]
fn with_the_first_start_unknown_the_audio_is_kept_and_the_midi_placed() {
    let mut r = rig("parts-first-refused", 100_000);
    let (a, b) = (part(0, 0, 0, 0, 40_000), part(1, 50_000, 0, 50_000, 40_000));
    let a = Part { audio: PartAudio::NotKnown { after: 0 }, ..a };
    let events = [note(r.keys, &a, 1_000, 60, 500), note(r.keys, &b, 1_000, 62, 500)].concat();
    let placed = r.place(&pass(vec![a, b], events));
    assert_eq!((placed.audio.len(), placed.midi_takes, placed.refused.clone()), (0, 2, None));
    assert!(r.plays(r.vox).is_empty());
    let listed: Vec<_> = r.e.session().unplaced_takes.iter().map(|u| u.to_string()).collect();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert!(listed[0].contains("Vox_01.wav"));
    assert_eq!(r.notices().len(), 1);
}

/// A punch keeps its range of every part, each cut in its own time; a part outside it gives no take.
#[test]
fn a_punch_cuts_each_part_in_its_own_time() {
    let mut r = rig("parts-punch", 200_000);
    let parts = [part(0, 0, 0, 0, 40_000), part(1, 50_000, 15_000, 50_000, 10_000), part(2, 70_000, 60_000, 70_000, 10_000)];
    let events = parts.iter().flat_map(|p| [note(r.keys, p, 1_000, 60, 500), note(r.keys, p, 9_000, 62, 500)].concat()).collect();
    let plan = Recording { punch: Some(transit_time::Range::new(8_000, 20_000)), ..r.plan(0) };
    r.place_with(&plan, &[], &pass(parts.to_vec(), events));
    assert_eq!(r.plays(r.vox), vec![(8_000, 15_000, vec![8_000], Some(1)), (15_000, 20_000, vec![50_000], Some(2))]);
    assert_eq!(r.others(r.vox), vec![(15_000, 20_000, vec![15_000], Some(1))]);
    assert_eq!(r.plays(r.keys), vec![(8_000, 15_000, vec![62], Some(1)), (15_000, 20_000, vec![60], Some(2))]);
}

/// Old material the takes cover stays as a take of its own; what they do not cover plays on, with its own
/// controllers again from where each take ends. Material only between two takes is not touched.
#[test]
fn old_material_is_kept_and_plays_on_around_the_takes() {
    let mut r = rig("parts-over", 300_000);
    let ctrl = |tick, value| transit_midi::CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(1), value };
    let s = r.e.session_mut();
    let id = s.new_clip_id();
    let sequence = Sequence { ctrls: vec![ctrl(0, 11)], ..Sequence::default() };
    assert!(crate::edit::place_clip(s, r.keys, Clip::midi(id, "old", 0, 200_000, sequence)));
    let parts = [part(0, 0, 10_000, 0, 20_000), part(1, 50_000, 100_000, 50_000, 20_000)];
    let mut events: Vec<PartEvent> = parts.iter().flat_map(|p| note(r.keys, p, 5_000, 60, 500)).collect();
    events.push(cc(r.keys, 6_000, Some((0, 16_000)), 1, 90));
    r.place(&pass(parts.to_vec(), events));
    let track = r.e.session().track(r.keys).unwrap();
    let after = |at: Samples| {
        let c = track.clips().iter().find(|c| c.start == at).unwrap();
        let ClipContent::Midi { sequence } = &c.content else { panic!("MIDI") };
        sequence.ctrls.iter().filter(|c| c.tick >= 0).map(|c| (c.tick, c.value)).collect::<Vec<_>>()
    };
    assert_eq!((after(30_000), after(120_000)), (vec![(0, 11)], vec![(0, 11)]));
    let plays = r.plays(r.keys).iter().map(|c| (c.0, c.1, c.3)).collect::<Vec<_>>();
    assert_eq!(
        plays.iter().map(|c| (c.0, c.1)).collect::<Vec<_>>(),
        vec![(0, 10_000), (10_000, 30_000), (30_000, 100_000), (100_000, 120_000), (120_000, 200_000)]
    );
    assert_eq!((plays[1].2, plays[3].2), (Some(2), Some(3)), "the old clip is take 1");
}

/// A pass that cannot be placed whole places nothing, and its file is listed.
#[test]
fn a_locked_clip_under_a_later_part_refuses_the_whole_pass() {
    let mut r = rig("parts-locked", 100_000);
    let s = r.e.session_mut();
    let id = s.new_clip_id();
    let locked = Clip { edit_locked: true, ..Clip::midi(id, "old", 96_000, 10_000, Sequence::default()) };
    assert!(crate::edit::place_clip(s, r.keys, locked));
    let parts = [part(0, 0, 0, 0, 20_000), part(1, 50_000, 96_000, 50_000, 20_000)];
    let events = parts.iter().flat_map(|p| note(r.keys, p, 5_000, 60, 500)).collect();
    let placed = r.place(&pass(parts.to_vec(), events));
    assert!(placed.refused.is_some());
    assert!(r.plays(r.vox).is_empty());
    assert_eq!((r.plays(r.keys).len(), r.playlists(r.keys)), (1, 1));
    assert_eq!(r.e.session().unplaced_takes.len(), 1);
}

#[test]
fn an_ordinal_is_written_as_it_is_said() {
    let said: Vec<String> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 101, 111, 256].into_iter().map(ordinal).collect();
    assert_eq!(said.join(" "), "1st 2nd 3rd 4th 11th 12th 13th 21st 22nd 101st 111th 256th");
}

/// The input failed during the first part and the master restarted after it: the second take has no audio, and
/// that is said. Of a pass cut off it would be part of the rest, which is said as one.
#[test]
fn a_part_the_file_ends_before_is_said() {
    let mut r = rig("parts-not-held", 30_000);
    let mut parts = pass(vec![part(0, 0, 0, 0, 48_000), part(1, 60_000, 0, 60_000, 24_000)], Vec::new());
    r.place(&parts);
    assert_eq!(r.plays(r.vox), [(0, 30_000, vec![0], None)]);
    assert_eq!(r.notices(), ["The take after the 1st restart is not in Vox_01.wav: the recording of the audio ended before it."]);

    parts.rest_from = Some(24_000);
    let mut r = rig("parts-not-held-cut-off", 30_000);
    r.place(&parts);
    let rest = "The last 125 ms of the recording could not be placed. They are in Vox_01.wav.";
    assert_eq!(r.notices(), [rest], "the musician stopped it, so nothing was recovered");
    let mut r = rig("parts-not-held-recovered", 30_000);
    let plan = r.plan(0);
    place_parts(&mut r.e, &plan, vec![(r.vox, r.file.clone())], None, &parts, true);
    assert_eq!(r.notices(), ["Recovered Vox. Its last 0.2 s are in Vox_01.wav, not on the timeline."]);
}
