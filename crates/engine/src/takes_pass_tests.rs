//! One take number per recording pass (ADR 0039 amendment, section B): passes placed, recovered
//! and refused through the engine. The default session runs at 120 bpm, 4/4, 48 kHz; the loop
//! here is `L` samples. Take files are written to temporary folders; nothing opens a device.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::Engine;
use crate::io::{MidiOutcome, MidiPass, Recording, place_pass, place_recording_take};
use crate::midi_take::{Msg, RecEvent};
use serde_json::json;
use std::path::{Path, PathBuf};
use transit_model::{Clip, TrackId};
use transit_time::Range;

const L: i64 = 48_000;

#[path = "tests_takes_pass_files.rs"]
mod files;
use files::{read, write_take};

fn track(e: &mut Engine, name: &str, kind: &str) -> TrackId {
    let id = e.execute("track.new", &json!({"name": name, "kind": kind})).unwrap()["tracks"][0].as_u64().unwrap();
    TrackId(id)
}

/// A take file of `frames` frames for `t` in `dir`.
fn take(dir: &Path, t: TrackId, n: usize, frames: i64) -> (TrackId, PathBuf) {
    let path = dir.join(format!("Audio Files/T{}_{n:02}.wav", t.0));
    write_take(&path, frames);
    (t, path)
}

/// A pass latched at `start`: loop-recorded in laps of `pass` when given, ending `end` samples in.
fn plan(start: i64, pass: Option<i64>, end: i64) -> Recording {
    Recording { pass, end: Some(end), count_in: Some(0), rate: 48_000, ..Recording::new(start) }
}

/// A note on `t` in each of `laps` (`at` samples into the lap).
fn notes(t: TrackId, laps: &[i64], at: i64) -> Vec<RecEvent> {
    let ev = |offset, msg| RecEvent { track: t, channel: 0, offset, msg };
    laps.iter()
        .flat_map(|k| [ev(k * L + at, Msg::NoteOn { pitch: 60, velocity: 90 }), ev(k * L + at + 1_000, Msg::NoteOff { pitch: 60, velocity: 0 })])
        .collect()
}

/// The take numbers of `t`'s clips, sorted.
fn numbers(e: &Engine, t: TrackId) -> Vec<Option<u32>> {
    let mut n: Vec<Option<u32>> = e.session().track(t).unwrap().playlists.iter().flat_map(|p| p.clips.iter().map(|c| c.take)).collect();
    n.sort_unstable();
    n
}

/// The take numbers of the clips `ids` (on any playlist), in order.
fn of(e: &Engine, ids: &[transit_model::ClipId]) -> Vec<Option<u32>> {
    ids.iter().map(|id| e.session().all_clips().find(|c| c.id == *id).unwrap().take).collect()
}

/// Takes of `[0, L)` on `t` numbered `takes` (the last one playing), as an earlier build left them.
fn stack(e: &mut Engine, t: TrackId, takes: &[Option<u32>], midi: bool) -> Vec<transit_model::ClipId> {
    let s = e.session_mut();
    let src = (!midi).then(|| {
        let buf = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4 * L as usize]] };
        crate::io::add_source(s, "Old", buf, None, transit_audio_io::FileFormat::Wav)
    });
    let mut ids = Vec::new();
    let tr_name = s.track(t).unwrap().name.clone();
    for (k, n) in takes.iter().enumerate() {
        let id = s.new_clip_id();
        let mut c = match src {
            // Each take different material: copies of one clip are no takes.
            Some(src) => Clip::audio(id, "Old", src, i64::try_from(k).unwrap() * L / 4, 0, L),
            None => Clip::midi(id, format!("Old {k}"), 0, L, transit_midi::Sequence::default()),
        };
        c.take = *n;
        let tr = s.track_mut(t).unwrap();
        if k > 0 {
            tr.playlists.push(transit_model::Playlist::new(format!("{tr_name}.{:02}", tr.playlists.len() + 1)));
        }
        let last = tr.playlists.len() - 1;
        tr.playlists[last].clips.push(c);
        ids.push(id);
    }
    // The last take plays: it sits on the first playlist.
    let tr = s.track_mut(t).unwrap();
    let n = tr.playlists.len();
    tr.playlists.swap(0, n - 1);
    ids
}

/// The section's "what the named tests assert": three armed tracks, one punched in over part of an
/// earlier pass and one created after pass 1, all show the same number for pass 3; the later track
/// has no lane for 1 or 2.
#[test]
fn pass_numbers_agree_across_tracks_with_an_earlier_punch_and_a_later_track() {
    let dir = transit_test_support::TestDir::new("pass-agree");
    let mut e = Engine::default();
    let (a, b) = (track(&mut e, "A", "audio"), track(&mut e, "B", "audio"));
    // Pass 1: two laps on A and B.
    place_recording_take(&mut e, &plan(0, Some(L), 2 * L), vec![take(&dir, a, 1, 2 * L), take(&dir, b, 1, 2 * L)], true);
    assert_eq!((numbers(&e, a), numbers(&e, b)), (vec![Some(1), Some(2)], vec![Some(1), Some(2)]));
    // Pass 2: A alone, punched in over part of pass 1.
    let punched = Recording { punch: Some(Range::new(L / 4, 3 * L / 4)), ..plan(0, None, L) };
    place_recording_take(&mut e, &punched, vec![take(&dir, a, 2, L)], true);
    assert!(numbers(&e, a).contains(&Some(3)) && !numbers(&e, a).contains(&Some(4)), "{:?}", numbers(&e, a));
    let c = track(&mut e, "C", "audio");
    // Pass 3: all three, two laps.
    let placed =
        place_recording_take(&mut e, &plan(0, Some(L), 2 * L), vec![take(&dir, a, 3, 2 * L), take(&dir, b, 3, 2 * L), take(&dir, c, 3, 2 * L)], true);
    assert_eq!(of(&e, &placed), [Some(4), Some(5), Some(4), Some(5), Some(4), Some(5)], "one number per lap on every track");
    assert_eq!(numbers(&e, c), [Some(4), Some(5)], "the later track has no lane for 1 or 2");
    assert!(numbers(&e, b).iter().all(|n| *n != Some(3)), "B skips 3, the number of a pass it was not in");
}

/// B.3: a single clip on a track over nothing takes the pass's number when another track of the
/// pass stacks a take.
#[test]
fn a_lone_clip_takes_the_pass_number_when_another_track_stacks() {
    let dir = transit_test_support::TestDir::new("pass-lone");
    let mut e = Engine::default();
    let (a, b) = (track(&mut e, "A", "audio"), track(&mut e, "B", "audio"));
    stack(&mut e, a, &[Some(1), Some(2)], false);
    let placed = place_recording_take(&mut e, &plan(0, None, L), vec![take(&dir, a, 1, L), take(&dir, b, 1, L)], true);
    assert_eq!(of(&e, &placed), [Some(3), Some(3)]);
    assert_eq!(e.session().track(b).unwrap().playlists.len(), 1, "B's clip is a take, not a stack of its own");
}

/// B.3's exception: a first pass over nothing, one lap-0 clip per track, numbers nothing (as
/// before slice 1: the pin runs on main too).
#[test]
fn a_first_pass_over_nothing_numbers_nothing() {
    let dir = transit_test_support::TestDir::new("pass-first");
    let mut e = Engine::default();
    let (a, b, m) = (track(&mut e, "A", "audio"), track(&mut e, "B", "audio"), track(&mut e, "M", "midi"));
    let audio = place_recording_take(&mut e, &plan(0, None, L), vec![take(&dir, a, 1, L), take(&dir, b, 1, L)], true);
    let events = notes(m, &[0], 1_000);
    let midi = crate::midi_take::place_midi_recording_wrapping(&mut e, &plan(0, None, L), &events, L, None);
    assert_eq!((of(&e, &audio), of(&e, &midi)), (vec![None, None], vec![None]));
    assert_eq!([a, b, m].map(|t| e.session().track(t).unwrap().playlists.len()), [1, 1, 1]);
}

/// B.1, B.4: the audio and MIDI laps of one pass share numbers by lap; an audio last lap too short
/// to be a take leaves its number unused on that track, and the next pass takes one more than the
/// highest on either.
#[test]
fn audio_and_midi_laps_share_numbers_and_a_dropped_short_lap_leaves_its_number_unused() {
    let dir = transit_test_support::TestDir::new("pass-short");
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    let end = 2 * L + L / 16;
    let events = notes(m, &[0, 1, 2], 1_000);
    let p = plan(0, Some(L), end);
    let placed = place_pass(&mut e, &p, vec![take(&dir, a, 1, end)], true, Some(MidiPass { plan: &p, events: &events, stop: end, wrap: None }));
    assert_eq!(numbers(&e, a), [Some(1), Some(2)], "lap 2 was too short to be a take");
    assert_eq!(numbers(&e, m), [Some(1), Some(2), Some(3)]);
    assert_eq!((placed.audio_takes, placed.midi_takes), (2, 3));
    let events = notes(m, &[0, 1], 1_000);
    let p = plan(0, Some(L), 2 * L);
    place_pass(&mut e, &p, vec![take(&dir, a, 2, 2 * L)], true, Some(MidiPass { plan: &p, events: &events, stop: 2 * L, wrap: None }));
    assert_eq!(numbers(&e, a), [Some(1), Some(2), Some(4), Some(5)], "3 stays unused on A");
    assert_eq!(numbers(&e, m), [Some(1), Some(2), Some(3), Some(4), Some(5)]);
}

/// B.1: a MIDI lap with no events places nothing, and the laps after it keep their lap's number.
#[test]
fn an_empty_midi_lap_keeps_the_numbers_of_the_laps_after_it() {
    let dir = transit_test_support::TestDir::new("pass-empty-lap");
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    let events = notes(m, &[0, 2], 1_000);
    let p = plan(0, Some(L), 3 * L);
    let placed = place_pass(&mut e, &p, vec![take(&dir, a, 1, 3 * L)], true, Some(MidiPass { plan: &p, events: &events, stop: 3 * L, wrap: None }));
    let MidiOutcome::Placed(ids) = &placed.midi else { panic!("{:?}", placed.midi) };
    assert_eq!(of(&e, ids), [Some(1), Some(3)], "lap 1 held nothing; lap 2 is take 3, as on A");
    assert_eq!(numbers(&e, a), [Some(1), Some(2), Some(3)]);
    assert_eq!(placed.midi_takes, 2);
}

/// B.3: a MIDI overdub merged into an existing clip keeps that clip's number and takes no part in
/// the pass's numbering.
#[test]
fn a_midi_overdub_merge_is_no_pass_track() {
    let dir = transit_test_support::TestDir::new("pass-merge");
    for (existing, audio_stack, expected) in [(None, false, None), (Some(7), true, Some(3))] {
        let mut e = Engine::default();
        let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
        let dest = stack(&mut e, m, &[existing], true)[0];
        if audio_stack {
            stack(&mut e, a, &[Some(1), Some(2)], false);
        }
        let events = notes(m, &[0], 1_000);
        let p = plan(0, None, L);
        let placed = place_pass(&mut e, &p, vec![take(&dir, a, 1, L)], true, Some(MidiPass { plan: &p, events: &events, stop: L, wrap: None }));
        assert_eq!(placed.midi, MidiOutcome::Placed(vec![dest]), "merged");
        assert_eq!(of(&e, &placed.audio), [expected], "the merge's number {existing:?} does not count");
        assert_eq!(of(&e, &[dest]), [existing], "the destination keeps its number");
        assert_eq!(placed.midi_takes, 0, "a merge is no new take");
    }
}

/// Earlier builds numbered per track: those numbers load unchanged, and the next pass takes one
/// number, one more than the highest on any of its tracks (B.6).
#[test]
fn per_track_numbers_load_unchanged_and_the_next_pass_takes_one_number() {
    let dir = transit_test_support::TestDir::new("pass-old");
    let mut e = Engine::default();
    let (a, b) = (track(&mut e, "A", "audio"), track(&mut e, "B", "audio"));
    stack(&mut e, a, &[Some(1), Some(2)], false);
    stack(&mut e, b, &[Some(1), Some(2), Some(3)], false);
    let text = e.session().to_json().unwrap();
    let loaded = transit_model::Session::from_json(&text).unwrap();
    assert_eq!(loaded.to_json().unwrap(), text, "loaded and saved unchanged");
    let mut e = Engine::default();
    e.replace_session(loaded);
    assert_eq!((numbers(&e, a), numbers(&e, b)), (vec![Some(1), Some(2)], vec![Some(1), Some(2), Some(3)]));
    let placed = place_recording_take(&mut e, &plan(0, None, L), vec![take(&dir, a, 1, L), take(&dir, b, 1, L)], true);
    assert_eq!(of(&e, &placed), [Some(4), Some(4)], "A skips 3");
}

/// B.3: single clips on different laps are not a first recording: they are numbered by lap.
#[test]
fn single_clips_on_different_laps_do_not_trigger_unnumbered_exception() {
    let dir = transit_test_support::TestDir::new("pass-laps");
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    // Audio holds lap 0 and a sliver of lap 1 (too short to be a take); MIDI played only in lap 1.
    let end = L + 100;
    let events = notes(m, &[1], 10);
    let p = plan(0, Some(L), end);
    let placed = place_pass(&mut e, &p, vec![take(&dir, a, 1, end)], true, Some(MidiPass { plan: &p, events: &events, stop: end, wrap: None }));
    let MidiOutcome::Placed(ids) = &placed.midi else { panic!("{:?}", placed.midi) };
    assert_eq!((of(&e, &placed.audio), of(&e, ids)), (vec![Some(1)], vec![Some(2)]));
}

/// B.4: a pass whose numbers would pass `u32::MAX` is kept but not placed: no number wraps or
/// saturates, the take files stay where they are as unplaced takes in one undo step, and the
/// whole number range is checked before anything is placed (lap 0 would still fit).
#[test]
fn take_number_overflow_preserves_recording_without_duplicate_numbers() {
    let dir = transit_test_support::TestDir::new("pass-overflow");
    for top in [u32::MAX, u32::MAX - 1] {
        let mut e = Engine::default();
        let a = track(&mut e, "A", "audio");
        stack(&mut e, a, &[Some(top - 1), Some(top)], false);
        let before = e.session_arc();
        let steps = e.undo_history().len();
        let file = take(&dir, a, 1, 2 * L);
        let bytes = read(&file.1);
        let mark = e.message_pushes();
        let placed = place_recording_take(&mut e, &plan(0, Some(L), 2 * L), vec![file.clone()], true);
        assert!(placed.is_empty(), "top {top}: nothing placed");
        assert_eq!(e.session().track(a).unwrap(), before.track(a).unwrap(), "top {top}: nothing placed, nothing renumbered");
        assert_eq!(read(&file.1), bytes, "the take file is kept as it was");
        let listed = &e.session().unplaced_takes;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].to_string(), format!("{} (take numbers are exhausted)", file.1.display()));
        assert!(
            e.messages_since(mark).iter().any(|m| m == "Recording kept but not placed: take numbers are exhausted."),
            "{:?}",
            e.messages_since(mark)
        );
        assert_eq!((e.undo_history().len(), e.undo_label()), (steps + 1, Some("Record")));
    }
}

/// B.3, B.6: a pass over takes keeps their explicit numbers and the derived identities of
/// unnumbered takes as the session had them before it (playlist order), however the placement
/// duplicates and moves them.
#[test]
fn existing_explicit_and_derived_take_identities_do_not_change() {
    let dir = transit_test_support::TestDir::new("pass-identity");
    let mut e = Engine::default();
    let a = track(&mut e, "A", "audio");
    let ids = stack(&mut e, a, &[None, None], false);
    let derived: Vec<(transit_model::ClipId, u32)> =
        e.session().track(a).unwrap().take_stacks()[0].takes.iter().flat_map(|t| t.clips.iter().map(move |(_, id)| (*id, t.number))).collect();
    assert_eq!(derived.len(), 2);
    // An explicit take elsewhere on the track, overlapping the pass too.
    let s = e.session_mut();
    let explicit = s.new_clip_id();
    let src = s.sources[0].id;
    let mut c = Clip::audio(explicit, "Seven", src, 0, L / 2, L);
    c.take = Some(7);
    let tr = s.track_mut(a).unwrap();
    tr.playlists.push(transit_model::Playlist::new("A.03"));
    tr.playlists[2].clips.push(c);
    let placed = place_recording_take(&mut e, &plan(0, None, L), vec![take(&dir, a, 1, L)], true);
    for (id, n) in &derived {
        assert_eq!(of(&e, &[*id]), [Some(*n)], "clip {id:?} keeps its derived take {n}");
    }
    assert!(ids.iter().all(|id| e.session().all_clips().any(|c| c.id == *id)));
    assert_eq!(of(&e, &[explicit]), [Some(7)]);
    assert_eq!(of(&e, &placed), [Some(8)]);
}

/// The leftover autosave of a pass that crashed while recording audio on `a` and MIDI on `m` in
/// two laps, the session before it `s`: written as the host writes it.
fn crashed_pass(root: &Path, s: &transit_model::Session, a: TrackId, m: TrackId) -> crate::autosave::Leftover {
    let takes = root.join(crate::io::sanitize_name(&s.name)).join("Audio Files");
    let audio = takes.join("A_01.wav");
    write_take(&audio, 2 * L);
    let journal = takes.join("Song_1.midijournal");
    let plan = Recording {
        takes: vec![crate::io::Take { track: a, path: audio, channels: 1 }],
        midi_journal: Some(journal.clone()),
        end: None,
        ..plan(0, Some(L), 2 * L)
    };
    let latch = crate::midi_journal::Latch { output_frame: 10_000, position: 0, device_rate: 48_000, session_rate: 48_000 };
    let header = crate::midi_journal::Header::new(latch, &plan, None, vec![m]);
    let mut writer = crate::midi_journal::Writer::new(journal);
    let records: Vec<crate::midi_journal::Record> = notes(m, &[0, 1], 1_000)
        .iter()
        .map(|r| crate::midi_journal::Record {
            frame: u64::try_from(10_000 + r.offset).unwrap(),
            track: m,
            channel: 0,
            approximate: false,
            msg: r.msg,
        })
        .collect();
    writer.append(&header, &records, records.len()).unwrap();
    writer.flush().unwrap();
    let w = crate::autosave::Autosaver::new(root.to_path_buf());
    w.write(std::sync::Arc::new(s.clone()), None, Some(plan));
    drop(w);
    let mut left = crate::autosave::leftovers(root);
    assert_eq!(left.len(), 1);
    left.remove(0)
}

/// B.5: crash recovery numbers a pass as live placement numbers it, one number per lap on the
/// audio and the MIDI track.
#[test]
fn crash_recovery_numbers_a_pass_as_placement_does() {
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    stack(&mut e, m, &[Some(1), Some(2)], true);
    let session = e.session().clone();
    let root = transit_test_support::TestDir::new("pass-recovery");
    let left = crashed_pass(&root, &session, a, m);
    let mut r = Engine::default();
    let rec = crate::autosave::recover_pass(&mut r, &left).unwrap();
    assert!(rec.refused.is_none() && rec.midi.as_ref().unwrap().clips.len() == 2, "{rec:?}");
    // The same pass placed live, from the same session.
    let dir = transit_test_support::TestDir::new("pass-recovery-live");
    let events = notes(m, &[0, 1], 1_000);
    let p = plan(0, Some(L), 2 * L);
    place_pass(&mut e, &p, vec![take(&dir, a, 1, 2 * L)], true, Some(MidiPass { plan: &p, events: &events, stop: 2 * L, wrap: None }));
    assert_eq!(numbers(&r, a), [Some(3), Some(4)], "recovered audio");
    assert_eq!(numbers(&r, m), [Some(1), Some(2), Some(3), Some(4)], "recovered MIDI");
    assert_eq!((numbers(&r, a), numbers(&r, m)), (numbers(&e, a), numbers(&e, m)), "as placement numbers it");
}

/// B.5: recovery places the audio first, but the MIDI takes the number prepared from the session
/// before either was placed, never one derived from the audio just recovered.
#[test]
fn recovery_audio_then_midi_uses_one_preplacement_number() {
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    stack(&mut e, a, &[Some(4), Some(5)], false);
    let root = transit_test_support::TestDir::new("pass-recovery-order");
    let left = crashed_pass(&root, &e.session().clone(), a, m);
    let mut r = Engine::default();
    let rec = crate::autosave::recover_pass(&mut r, &left).unwrap();
    let ids = rec.midi.unwrap().clips;
    assert_eq!(of(&r, &ids), [Some(6), Some(7)], "the MIDI laps take the pass's numbers");
    let new_audio: Vec<Option<u32>> = numbers(&r, a).into_iter().filter(|n| *n > Some(5)).collect();
    assert_eq!(new_audio, [Some(6), Some(7)]);
}
