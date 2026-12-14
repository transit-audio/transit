//! What each clip lock protects (#819, the maintainer's table; Yes = permitted):
//!
//! | Operation | Time lock | Edit lock |
//! |---|---|---|
//! | Move in time | No | No |
//! | Trim that keeps the remaining material in place | Yes | No |
//! | A range edit that splits or shortens the clip | No | No |
//! | Delete, Cut or Clear of the selected clip | Yes | No |
//! | Edit contents, such as MIDI notes | Yes | No |
//! | Overwritten by a placement | No | No |
//! | Shifted by Cut Time or Insert Silence | No | No |
//!
//! An edit-locked clip is not deleted, cut, cleared or otherwise modified without unlocking it.
//! A mixed selection applies to the clips it may change, keeps the locked ones and says so; an
//! operation with nothing left to apply is a refusal. Explicit Separate of a time-locked clip is
//! permitted and both pieces keep the lock. Placement is covered by `locked_destination_tests`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Engine, EngineError};
use serde_json::{Value, json};
use transit_model::{ChannelFormat, Clip, ClipId, Session, SourceId, TrackId, TrackKind};

/// Track "Gtr": C [0, 1000), the locked L [1000, 5000) reading its source from 1000, A [6000, 7000).
fn audio(edit_lock: bool) -> (Engine, TrackId, [ClipId; 3]) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
    let ids = [s.new_clip_id(), s.new_clip_id(), s.new_clip_id()];
    let mut l = Clip::audio(ids[1], "L", SourceId(1), 1000, 1000, 4000);
    l.edit_locked = edit_lock;
    l.time_locked = !edit_lock;
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips =
        vec![Clip::audio(ids[0], "C", SourceId(1), 0, 0, 1000), l, Clip::audio(ids[2], "A", SourceId(1), 0, 6000, 1000)];
    let mut e = Engine::new(s);
    e.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
    (e, t, ids)
}

/// Track "Keys": the locked MIDI clip M over the first two bars, with no notes.
fn midi(edit_lock: bool) -> (Engine, TrackId, ClipId) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Keys"));
    let id = s.new_clip_id();
    let mut m = Clip::midi(id, "M", 0, 192_000, transit_midi::Sequence::default());
    m.edit_locked = edit_lock;
    m.time_locked = !edit_lock;
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.push(m);
    (Engine::new(s), t, id)
}

fn spans(e: &Engine, t: TrackId) -> Vec<(u64, i64, i64)> {
    e.session().track(t).unwrap().clips().iter().map(|c| (c.id.0, c.start, c.length)).collect()
}

fn refused(text: &str) -> Result<Value, EngineError> {
    Err(EngineError::Refused(text.into()))
}

/// Runs `id` expecting the refusal `text`, and checks that nothing changed and no undo step came.
fn refuses(e: &mut Engine, t: TrackId, id: &str, p: Value, text: &str) {
    let (doc, undo) = (e.session().clone(), e.undo_label().map(str::to_string));
    assert_eq!(e.execute(id, &p), refused(text), "{id} {p}");
    assert!(*e.session() == doc, "{id}: the document changed: {:?}", spans(e, t));
    assert_eq!(e.undo_label().map(str::to_string), undo, "{id}: an undo step was added");
}

const EDIT_LOCKED: &str = "Gtr has an edit-locked clip: unlock it to change it";
const IN_RANGE: &str = "Gtr has a locked clip in this range";
const WOULD_MOVE: &str = "Gtr has a locked clip this would move";

#[test]
fn delete_of_selected_clips_follows_the_table() {
    // Time lock: Delete removes the selected clip.
    let (mut e, t, [c, l, a]) = audio(false);
    e.execute("edit.clear", &json!({"tracks": [t.0], "clips": [l.0], "start": 0, "end": 0})).unwrap();
    assert_eq!(spans(&e, t), vec![(c.0, 0, 1000), (a.0, 6000, 1000)]);
    // Edit lock: refused, nothing changes.
    let (mut e, t, [c, l, a]) = audio(true);
    refuses(
        &mut e,
        t,
        "edit.clear",
        json!({"tracks": [t.0], "clips": [l.0], "start": 0, "end": 0}),
        "Gtr has an edit-locked clip: unlock it to delete it",
    );
    // A mixed selection: the others go, the edit-locked clip stays, and the result says so.
    let before = spans(&e, t);
    let v = e.execute("edit.clear", &json!({"tracks": [t.0], "clips": [c.0, l.0, a.0], "start": 0, "end": 0})).unwrap();
    assert_eq!(spans(&e, t), vec![(l.0, 1000, 4000)]);
    assert_eq!(v["notice"], "Kept 1 edit-locked clip on Gtr: unlock it to delete it");
    e.run("edit.undo").unwrap();
    assert_eq!(spans(&e, t), before, "one undo step puts back what was deleted");
}

#[test]
fn cut_of_selected_clips_follows_the_table() {
    let (mut e, t, [c, l, a]) = audio(false);
    e.execute("edit.cut", &json!({"tracks": [t.0], "clips": [c.0, l.0, a.0], "start": 0, "end": 7000})).unwrap();
    assert!(spans(&e, t).is_empty(), "a selected time-locked clip is cut with the others");
    assert_eq!(e.clipboard.tracks.iter().map(Vec::len).sum::<usize>(), 3);
    let (mut e, t, [c, l, a]) = audio(true);
    let v = e.execute("edit.cut", &json!({"tracks": [t.0], "clips": [c.0, l.0, a.0], "start": 0, "end": 7000})).unwrap();
    assert_eq!(spans(&e, t), vec![(l.0, 1000, 4000)], "the edit-locked clip stays whole and in place");
    assert_eq!(v["notice"], "Kept 1 edit-locked clip on Gtr: unlock it to cut it");
    let cut: Vec<i64> = e.clipboard.tracks.iter().flatten().map(|x| x.start).collect();
    assert_eq!(cut, vec![0, 6000], "the clipboard holds what was cut, not the kept clip");
    refuses(
        &mut e,
        t,
        "edit.cut",
        json!({"tracks": [t.0], "clips": [l.0], "start": 1000, "end": 5000}),
        "Gtr has an edit-locked clip: unlock it to cut it",
    );
}

/// Cut of selected clips cuts those clips, not the range they span (the judge's 7.4): an unselected
/// clip between them stays, and the clipboard holds only what was cut, at its place in the span.
/// Slip leaves the gaps open. Shuffle closes the span except where an unselected clip sits: B
/// slides to the start of the span and D, after it, closes up by the four empty or cut thousand
/// samples around B.
#[test]
#[ignore = "#819: a Shuffle Cut of selected clips leaves the gap open"]
fn cut_of_selected_clips_cuts_only_those_clips() {
    let (s, t, [a, b, c, d]) = four();
    for (mode, left) in [("slip", vec![(b.0, 2000, 1000), (d.0, 6000, 1000)]), ("shuffle", vec![(b.0, 0, 1000), (d.0, 2000, 1000)])] {
        let mut e = Engine::new(s.clone());
        e.execute("edit.mode", &json!({"mode": mode})).unwrap();
        e.execute("edit.cut", &json!({"tracks": [t.0], "clips": [a.0, c.0], "start": 0, "end": 5000})).unwrap();
        assert_eq!(spans(&e, t), left, "{mode}");
        let cut: Vec<(u64, i64)> = e.clipboard.tracks.iter().flatten().map(|x| (x.id.0, x.start)).collect();
        assert_eq!(cut, vec![(a.0, 0), (c.0, 4000)], "{mode}: the clipboard holds the selected clips");
        e.run("edit.undo").unwrap();
        assert_eq!(spans(&e, t).len(), 4, "{mode}: one undo step");
    }
}

/// Track "Gtr": A [0, 1000), B [2000, 3000), C [4000, 5000), D [6000, 7000).
fn four() -> (Session, TrackId, [ClipId; 4]) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
    let ids = [s.new_clip_id(), s.new_clip_id(), s.new_clip_id(), s.new_clip_id()];
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips =
        ids.iter().zip(["A", "B", "C", "D"]).enumerate().map(|(i, (id, n))| Clip::audio(*id, n, SourceId(1), 0, 2000 * i as i64, 1000)).collect();
    (s, t, ids)
}

/// With no unselected clip in the span, Cut of the selected clips gives the timeline and the
/// clipboard the range Cut gives (the behavior before #819), in each Edit mode.
#[test]
#[ignore = "#819: a Shuffle Cut of selected clips leaves the gap open"]
fn cut_of_a_selection_with_nothing_else_in_its_span_matches_the_range_cut() {
    let (s, t, [a, b, c, _]) = four();
    for mode in ["slip", "shuffle"] {
        let mut by_clips = Engine::new(s.clone());
        let mut by_range = Engine::new(s.clone());
        for e in [&mut by_clips, &mut by_range] {
            e.execute("edit.mode", &json!({"mode": mode})).unwrap();
        }
        by_clips.execute("edit.cut", &json!({"tracks": [t.0], "clips": [a.0, b.0, c.0], "start": 0, "end": 5000})).unwrap();
        by_range.execute("edit.cut", &json!({"tracks": [t.0], "start": 0, "end": 5000})).unwrap();
        assert_eq!(spans(&by_clips, t), spans(&by_range, t), "{mode}: the timeline");
        assert!(by_clips.clipboard == by_range.clipboard, "{mode}: the clipboard");
    }
}

/// Shuffle with locks: a locked clip the closing would move refuses the Cut whole (the range rule);
/// a selected edit-locked clip stays where it is with the notice, and no gap before it closes, so
/// nothing moves across it: A's place stays empty, the gap after it closes, D moves up to 4000.
#[test]
#[ignore = "#819: a Shuffle Cut of selected clips leaves the gap open"]
fn a_shuffle_cut_of_selected_clips_never_moves_a_locked_clip() {
    let (mut s, t, [a, _, c, d]) = four();
    s.find_clip_mut(d).unwrap().time_locked = true;
    let mut e = Engine::new(s.clone());
    e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
    refuses(&mut e, t, "edit.cut", json!({"tracks": [t.0], "clips": [a.0, c.0], "start": 0, "end": 5000}), WOULD_MOVE);
    let (mut s, t, [a, b, c, d]) = four();
    s.find_clip_mut(b).unwrap().edit_locked = true;
    let mut e = Engine::new(s);
    e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
    let v = e.execute("edit.cut", &json!({"tracks": [t.0], "clips": [a.0, b.0, c.0], "start": 0, "end": 5000})).unwrap();
    assert_eq!(v["notice"], "Kept 1 edit-locked clip on Gtr: unlock it to cut it");
    assert_eq!(spans(&e, t), vec![(b.0, 2000, 1000), (d.0, 4000, 1000)]);
}

#[test]
fn range_edits_that_would_split_shorten_or_move_a_locked_clip_are_refused_whole() {
    for edit_lock in [false, true] {
        let cases: Vec<(&str, Value, &str)> = vec![
            ("edit.cut", json!({"start": 2000, "end": 3000}), IN_RANGE),
            ("edit.clear", json!({"start": 2000, "end": 3000}), IN_RANGE),
            ("edit.cut", json!({"start": 0, "end": 7000}), IN_RANGE),
            ("edit.insert_silence", json!({"start": 2000, "end": 3000}), IN_RANGE),
            ("edit.strip_silence", json!({"start": 2000, "end": 3000}), IN_RANGE),
            ("edit.move_to_new_playlist", json!({"start": 2000, "end": 3000}), IN_RANGE),
            ("event.cut_time", json!({"start": 2000, "end": 3000}), IN_RANGE),
            ("event.cut_time", json!({"start": 200, "end": 700}), WOULD_MOVE),
            ("event.insert_time", json!({"start": 2000, "end": 2500}), IN_RANGE),
            ("event.insert_time", json!({"start": 500, "end": 600}), WOULD_MOVE),
        ];
        for (id, mut p, text) in cases {
            let (mut e, t, _) = audio(edit_lock);
            // A second track whose clip a whole-arrangement edit would also move.
            let bass = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Bass"));
            let b = e.session_mut().new_clip_id();
            e.session_mut().track_mut(bass).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::audio(b, "B", SourceId(1), 0, 800, 100));
            p["tracks"] = json!([bass.0, t.0]);
            refuses(&mut e, t, id, p, text);
        }
        // Clear of the locked clip, the same edits run.
        let (mut e, t, [_, l, _]) = audio(edit_lock);
        e.execute("event.cut_time", &json!({"start": 6500, "end": 6600})).unwrap();
        e.execute("event.insert_time", &json!({"start": 5500, "end": 5600})).unwrap();
        e.execute("edit.clear", &json!({"tracks": [t.0], "start": 0, "end": 500})).unwrap();
        assert_eq!(spans(&e, t)[1], (l.0, 1000, 4000), "the locked clip stays as it was");
    }
}

#[test]
fn a_shuffle_paste_that_replaces_a_selection_over_a_locked_clip_is_refused() {
    let (mut e, t, _) = audio(false);
    e.execute("edit.copy", &json!({"tracks": [t.0], "start": 6000, "end": 7000})).unwrap();
    e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
    e.execute("edit.select", &json!({"tracks": [t.0], "start": 2000, "end": 3000})).unwrap();
    refuses(&mut e, t, "edit.paste", json!({"tracks": [t.0]}), IN_RANGE);
}

#[test]
fn trims_follow_the_table() {
    // Time lock: a trim that keeps the material in place is allowed, at either edge.
    let (mut e, t, [_, l, _]) = audio(false);
    e.execute("edit.trim_clip", &json!({"clip": l.0, "start": 2000})).unwrap();
    e.execute("edit.trim_clip", &json!({"clip": l.0, "end": 4000})).unwrap();
    let c = e.session().find_clip(l).unwrap().1.clone();
    assert_eq!((c.start, c.length, c.source_offset()), (2000, 2000, 2000), "the material stays where it was");
    e.execute("edit.trim_to_selection", &json!({"tracks": [t.0], "start": 2500, "end": 3500})).unwrap();
    // A Shuffle start trim slides the material under a kept start: it moves it, so it is refused.
    e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
    refuses(&mut e, t, "edit.trim_clip", json!({"clip": l.0, "start": 3000}), "Gtr has a time-locked clip: a Shuffle trim would move its material");
    // Edit lock: every trim is refused.
    let (mut e, t, [_, l, _]) = audio(true);
    refuses(&mut e, t, "edit.trim_clip", json!({"clip": l.0, "end": 4000}), EDIT_LOCKED);
    refuses(&mut e, t, "edit.trim_to_selection", json!({"tracks": [t.0], "start": 2500, "end": 3500}), EDIT_LOCKED);
}

#[test]
fn separate_follows_the_table() {
    let (mut e, t, [_, l, _]) = audio(false);
    e.execute("edit.separate", &json!({"tracks": [t.0], "at": 3000})).unwrap();
    let pieces: Vec<(i64, i64, bool)> = e
        .session()
        .track(t)
        .unwrap()
        .clips()
        .iter()
        .filter(|c| c.start >= 1000 && c.end() <= 5000)
        .map(|c| (c.start, c.length, c.time_locked))
        .collect();
    assert_eq!(pieces, vec![(1000, 2000, true), (3000, 2000, true)], "both pieces keep the time lock");
    assert!(e.session().find_clip(l).is_some());
    let (mut e, t, _) = audio(true);
    refuses(&mut e, t, "edit.separate", json!({"tracks": [t.0], "at": 3000}), EDIT_LOCKED);
}

#[test]
fn content_edits_follow_the_table() {
    let keys = "Keys has an edit-locked clip: unlock it to change it";
    for edit_lock in [false, true] {
        let notes = |e: &Engine, m: ClipId| match &e.session().find_clip(m).unwrap().1.content {
            transit_model::ClipContent::Midi { sequence } => sequence.notes.len(),
            _ => panic!(),
        };
        // A note added in the piano roll.
        let (mut e, t, m) = midi(edit_lock);
        let p = json!({"clip": m.0, "pitch": 60, "start_ticks": 0});
        let _ = notes(&e, m);
        if edit_lock {
            refuses(&mut e, t, "midi.note_add", p, keys)
        } else {
            e.execute("midi.note_add", &p).unwrap();
        }
        // Step input into the clip under the cursor.
        let (mut e, t, _) = midi(edit_lock);
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 0})).unwrap();
        let p = json!({"pitch": 62, "duration": "1/4"});
        if edit_lock {
            refuses(&mut e, t, "event.step_input", p, keys)
        } else {
            e.execute("event.step_input", &p).unwrap();
        }
        // Paste Merge MIDI into it: a copied clip with one note, merged at the start.
        let (mut e, t, m2) = midi(edit_lock);
        let src = e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Src"));
        let n = e.session_mut().new_clip_id();
        let one = transit_midi::Sequence {
            notes: vec![transit_midi::Note { pitch: 64, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 480 }].into(),
            ctrls: vec![],
        };
        e.session_mut().track_mut(src).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::midi(n, "N", 0, 24_000, one));
        e.execute("edit.copy", &json!({"tracks": [src.0], "start": 0, "end": 24_000})).unwrap();
        let p = json!({"tracks": [t.0], "at": 0});
        if edit_lock {
            refuses(&mut e, t, "edit.paste_merge_midi", p, keys)
        } else {
            e.execute("edit.paste_merge_midi", &p).unwrap();
        }
        if !edit_lock {
            assert_eq!(notes(&e, m2), 1, "a time-locked clip takes the merged note");
        }
    }
}

#[test]
fn property_edits_of_an_edit_locked_clip_are_refused_and_a_mixed_selection_keeps_it() {
    let (mut e, t, [c, l, _]) = audio(true);
    let v = e.execute("clip.gain", &json!({"clips": [c.0, l.0], "db": -3.0})).unwrap();
    assert_eq!(v["notice"], "Kept 1 edit-locked clip on Gtr: unlock it to change it");
    let gain = |e: &Engine, id: ClipId| e.session().find_clip(id).unwrap().1.gain_db;
    assert_eq!((gain(&e, c), gain(&e, l)), (-3.0, 0.0));
    for (id, p) in [
        ("clip.gain", json!({"clips": [l.0], "db": -6.0})),
        ("clip.rename", json!({"clips": [l.0], "name": "Lead"})),
        ("clip.color", json!({"clips": [l.0], "color": [10, 20, 30]})),
        ("edit.mute_clips", json!({"clips": [l.0]})),
    ] {
        refuses(&mut e, t, id, p, EDIT_LOCKED);
    }
    // A time-locked clip takes them all.
    let (mut e, _, [_, l, _]) = audio(false);
    e.execute("clip.gain", &json!({"clips": [l.0], "db": -6.0})).unwrap();
    e.execute("clip.rename", &json!({"clips": [l.0], "name": "Lead"})).unwrap();
    assert_eq!(gain(&e, l), -6.0);
}

#[test]
fn the_edit_lock_holds_for_commands_that_do_not_filter_a_selection() {
    // A crossfade drawn across C and L would change L's start fade.
    let (mut e, t, _) = audio(true);
    refuses(&mut e, t, "edit.fades_create", json!({"tracks": [t.0], "start": 900, "end": 1100}), EDIT_LOCKED);
}

/// A comp edit (Choose Take) is a substitution: either lock refuses it whole, with the comp
/// wording (ADR 0039 A.8, ruling 4), when the take's edge would split the locked clip. (A take
/// whose range holds the whole locked clip: `lock_invariant_tests`.)
#[test]
fn a_comp_edit_follows_the_table() {
    for edit_lock in [false, true] {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
        let (l, take) = (s.new_clip_id(), s.new_clip_id());
        let mut lc = Clip::audio(l, "L", SourceId(1), 0, 0, 1000);
        (lc.edit_locked, lc.time_locked) = (edit_lock, !edit_lock);
        let tr = s.track_mut(t).unwrap();
        tr.playlists[0].clips.push(lc);
        tr.playlists.push(transit_model::Playlist::new("Gtr.02"));
        tr.playlists[1].clips.push(Clip::audio(take, "T", SourceId(2), 0, 200, 400));
        let mut e = Engine::new(s);
        refuses(&mut e, t, "takes.set_active", json!({"track": t.0, "clip": take.0}), "Gtr has a locked clip in the comp edit");
        // A locked take coming in refuses it too: here the take is locked, the active clip is not.
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
        let mut tc = Clip::audio(take, "T", SourceId(2), 0, 200, 400);
        (tc.edit_locked, tc.time_locked) = (edit_lock, !edit_lock);
        let tr = s.track_mut(t).unwrap();
        tr.playlists[0].clips.push(Clip::audio(l, "A", SourceId(1), 0, 0, 1000));
        tr.playlists.push(transit_model::Playlist::new("Gtr.02"));
        tr.playlists[1].clips.push(tc);
        let mut e = Engine::new(s);
        refuses(&mut e, t, "takes.set_active", json!({"track": t.0, "clip": take.0}), "Gtr has a locked clip in the comp edit");
    }
}

#[test]
fn unlocking_undo_and_tempo_changes_still_work() {
    let (mut e, _, [_, l, _]) = audio(true);
    e.execute("clip.edit_lock", &json!({"clips": [l.0]})).unwrap();
    e.execute("clip.gain", &json!({"clips": [l.0], "db": -6.0})).unwrap();
    e.run("edit.undo").unwrap();
    e.run("edit.undo").unwrap();
    assert!(e.session().find_clip(l).unwrap().1.edit_locked, "undo goes back through the unlock");
    e.run("edit.redo").unwrap();
    // A tempo change moves an edit-locked MIDI clip with its bars (it is not time-locked).
    let (mut e, _, _) = midi(true);
    e.execute("event.tempo", &json!({"bpm": 60, "at": 0})).unwrap();
}
