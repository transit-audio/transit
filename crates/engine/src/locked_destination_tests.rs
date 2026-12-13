//! A placement never cuts, splits or removes a time- or edit-locked clip (#819): where any clip of
//! a move, copy or paste would land on one, the whole operation is refused, nothing changes, and
//! the refusal names the track.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::edit::{self, LockedDestination, PasteRefused};
use transit_model::{ChannelFormat, Clip, ClipId, Session, SourceId, TrackId, TrackKind};
use transit_time::Range;

/// Track "Gtr": a locked clip L at [1000, 5000) and free clips A at [6000, 7000) and B at
/// [8000, 9000). `edit_lock` picks the lock.
fn rig(edit_lock: bool) -> (Session, TrackId, [ClipId; 3]) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
    let ids = [s.new_clip_id(), s.new_clip_id(), s.new_clip_id()];
    let mut l = Clip::audio(ids[0], "L", SourceId(1), 1000, 1000, 4000);
    if edit_lock {
        l.edit_locked = true;
    } else {
        l.time_locked = true;
    }
    let pl = s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap();
    pl.clips = vec![l, Clip::audio(ids[1], "A", SourceId(1), 0, 6000, 1000), Clip::audio(ids[2], "B", SourceId(1), 0, 8000, 1000)];
    (s, t, ids)
}

fn spans(s: &Session, t: TrackId) -> Vec<(u64, i64, i64)> {
    s.track(t).unwrap().clips().iter().map(|c| (c.id.0, c.start, c.length)).collect()
}

fn refusal(t: TrackId, clip: ClipId) -> LockedDestination {
    LockedDestination { track: t, track_name: "Gtr".into(), clip }
}

#[test]
fn a_move_of_several_clips_is_refused_whole_when_one_would_land_on_a_locked_clip() {
    for edit_lock in [false, true] {
        let (mut s, t, [l, a, b]) = rig(edit_lock);
        let before = spans(&s, t);
        // A lands at [3500, 4500) on L; B at [5500, 6500) would be free.
        assert_eq!(edit::try_move_clips(&mut s, &[a, b], -2500, &[]), Err(refusal(t, l)));
        assert_eq!(spans(&s, t), before, "nothing moved");
        // B alone (edit lock {edit_lock}) moves over the free space where A was.
        assert_eq!(edit::try_move_clips(&mut s, &[b], -2500, &[]), Ok(1));
    }
}

#[test]
fn a_clip_that_only_touches_a_locked_clip_lands() {
    let (mut s, t, [l, a, _]) = rig(false);
    // A ends exactly where L starts, then starts exactly where L ends.
    assert_eq!(edit::try_move_clips(&mut s, &[a], -6000, &[]), Ok(1));
    assert_eq!(edit::try_move_clips(&mut s, &[a], 5000, &[]), Ok(1));
    assert_eq!(spans(&s, t)[..2], [(l.0, 1000, 4000), (a.0, 5000, 1000)]);
}

#[test]
fn a_locked_clip_in_the_moving_set_stays_and_still_protects_its_place() {
    let (mut s, t, [l, a, _]) = rig(true);
    // L does not move; A would land on L's place: refused.
    assert_eq!(edit::try_move_clips(&mut s, &[l, a], -4000, &[]), Err(refusal(t, l)));
    // Clear of it, A moves and L stays.
    assert_eq!(edit::try_move_clips(&mut s, &[l, a], 500, &[]), Ok(1));
    assert_eq!(spans(&s, t)[..2], [(l.0, 1000, 4000), (a.0, 6500, 1000)]);
}

#[test]
fn a_move_to_another_track_is_refused_by_a_locked_clip_there() {
    let (mut s, t, [l, a, _]) = rig(false);
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Keys"));
    let free = s.new_clip_id();
    s.track_mut(other).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::audio(free, "F", SourceId(1), 0, 6000, 1000));
    // F goes to Gtr at [1500, 2500), on L.
    assert_eq!(edit::move_refusal(&s, &[free], -4500, &[(other, t)]), Some(refusal(t, l)));
    assert_eq!(edit::try_move_clips(&mut s, &[free], -4500, &[(other, t)]), Err(refusal(t, l)));
    assert_eq!(spans(&s, other), vec![(free.0, 6000, 1000)]);
    // And A from Gtr onto a locked clip on Keys names Keys.
    s.find_clip_mut(free).unwrap().time_locked = true;
    let why = edit::try_move_clips(&mut s, &[a], 0, &[(t, other)]).unwrap_err();
    assert_eq!((why.track, why.track_name.as_str(), why.clip), (other, "Keys", free));
}

#[test]
fn a_paste_is_refused_whole_and_names_the_track() {
    let (mut s, t, [l, a, _]) = rig(true);
    let before = spans(&s, t);
    let src = s.find_clip(a).unwrap().1.clone();
    // Two clips: the first at [9500, 10500) is free, the second at [10500 - 6000, ...) hits L.
    let clips = [Clip { start: 6000, ..src.clone() }, Clip { start: 0, ..src }];
    let r = edit::paste(&mut s, t, 4500, &clips, 7000, false);
    assert_eq!(r, Err(PasteRefused::Locked(refusal(t, l))));
    assert_eq!(spans(&s, t), before, "nothing pasted");
    assert_eq!(r.unwrap_err().to_string(), "Gtr has a locked clip where this would land");
}

#[test]
fn place_all_checks_every_clip_before_placing_any() {
    let (mut s, t, [l, a, _]) = rig(false);
    let src = s.find_clip(a).unwrap().1.clone();
    let free = Clip { id: ClipId(90), start: 10_000, ..src.clone() };
    let onto = Clip { id: ClipId(91), start: 4500, ..src };
    let before = spans(&s, t);
    assert_eq!(edit::place_all(&mut s, vec![(t, free), (t, onto)]), Err(refusal(t, l)));
    assert_eq!(spans(&s, t), before);
}

#[test]
fn consolidating_midi_over_a_locked_clip_is_refused() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Keys"));
    let (m, n) = (s.new_clip_id(), s.new_clip_id());
    let mut locked = Clip::midi(n, "n", 2000, 1000, transit_midi::Sequence::default());
    locked.edit_locked = true;
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips = vec![Clip::midi(m, "m", 0, 1000, transit_midi::Sequence::default()), locked];
    let why = edit::consolidate_midi(&mut s, t, Range::new(0, 4000)).unwrap_err();
    assert_eq!(why.to_string(), "Keys has a locked clip where this would land");
    assert_eq!(s.track(t).unwrap().clips().len(), 2);
    assert_eq!(edit::consolidate_midi(&mut s, t, Range::new(0, 2000)), Ok(true));
}

/// An engine on track "Gtr": C at [0, 1000), the locked L at [1000, 5000), A at [6000, 7000).
fn engine(edit_lock: bool) -> (crate::Engine, TrackId, [ClipId; 3]) {
    let (mut s, t, [l, a, b]) = rig(edit_lock);
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.retain(|c| c.id != b);
    let c = s.new_clip_id();
    let pl = s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap();
    pl.clips.push(Clip::audio(c, "C", SourceId(1), 0, 0, 1000));
    pl.sort();
    (crate::Engine::new(s), t, [c, l, a])
}

const NOTICE: &str = "Gtr has a locked clip where this would land";

/// Every command that moves, copies or pastes clips: landing on L is refused with the notice,
/// the document is unchanged, and no undo step is added.
#[test]
fn every_placing_command_refuses_with_the_notice_and_changes_nothing() {
    use serde_json::json;
    for edit_lock in [false, true] {
        let (probe, t, [c, l, a]) = engine(edit_lock);
        let step = {
            let s = probe.session();
            s.edit.nudge.step_samples(s.edit.selection.start, s.sample_rate, &s.tempo, s.frame_rate)
        };
        let cases: Vec<(&str, serde_json::Value, Option<(&str, serde_json::Value)>)> = vec![
            ("edit.move_clips", json!({"clips": [a.0], "by": -2000}), None),
            ("edit.move_clips", json!({"clips": [c.0, a.0], "by": 1500}), None),
            ("edit.copy_clips", json!({"clips": [a.0], "by": -2000}), None),
            ("edit.shift", json!({"clips": [a.0], "by": 2000, "later": false}), None),
            // A is first moved one nudge step past [4500, 5500), then nudged back onto L.
            ("edit.nudge", json!({"clips": [a.0], "direction": -1}), Some(("edit.move_clips", json!({"clips": [a.0], "by": step - 1500})))),
            ("edit.paste", json!({"tracks": [t.0], "at": 4500}), Some(("edit.copy", json!({"tracks": [t.0], "start": 6000, "end": 7000})))),
            ("edit.duplicate", json!({"tracks": [t.0], "start": 0, "end": 1000}), None),
            ("edit.repeat", json!({"tracks": [t.0], "start": 0, "end": 1000, "count": 1}), None),
            (
                "edit.paste_repeat_to_fill",
                json!({"tracks": [t.0], "start": 1000, "end": 3000}),
                Some(("edit.copy", json!({"tracks": [t.0], "start": 0, "end": 1000}))),
            ),
            ("clip.loop", json!({"clips": [c.0], "count": 2}), None),
            ("clip.loop_to", json!({"clip": c.0, "to": 3000, "independent": true}), None),
        ];
        let mut wrong = Vec::new();
        for (id, p, before) in cases {
            let (mut e, _, _) = engine(edit_lock);
            if let Some((b, bp)) = before {
                e.execute(b, &bp).unwrap();
            }
            let doc = spans(e.session(), t);
            let undo = e.undo_label().map(str::to_string);
            let r = e.execute(id, &p);
            let intact = e.session().find_clip(l).is_some_and(|(_, x)| (x.start, x.length) == (1000, 4000));
            let same = spans(e.session(), t) == doc && e.undo_label().map(str::to_string) == undo;
            if r != Err(crate::EngineError::Refused(NOTICE.into())) || !intact || !same {
                wrong.push(format!("{id} {p} (edit lock {edit_lock}): {r:?}, L intact {intact}, unchanged {same}, {:?}", spans(e.session(), t)));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join(" | "));
    }
}

/// Consolidating audio over a locked clip and a new MIDI clip over one are refused the same way.
#[test]
fn consolidate_and_a_new_midi_clip_refuse_over_a_locked_clip() {
    use serde_json::json;
    let (mut e, t, _) = engine(true);
    let doc = spans(e.session(), t);
    let err = e.execute("edit.consolidate", &json!({"tracks": [t.0], "start": 0, "end": 2000})).unwrap_err();
    assert_eq!(err, crate::EngineError::Refused(NOTICE.into()));
    assert_eq!(spans(e.session(), t), doc);
    let mut s = Session::default();
    let k = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
    let id = s.new_clip_id();
    let mut m = Clip::midi(id, "m", 48_000, 48_000, transit_midi::Sequence::default());
    m.time_locked = true;
    s.track_mut(k).and_then(|t| t.playlist_mut()).unwrap().clips.push(m);
    let mut e = crate::Engine::new(s);
    let err = e.execute("midi.new_clip", &json!({"track": k.0, "start": 0, "end": 96_000})).unwrap_err();
    assert_eq!(err, crate::EngineError::Refused("Keys has a locked clip where this would land".into()));
    assert_eq!(e.session().track(k).unwrap().clips().len(), 1);
}

/// A refused move adds no undo step: undo takes back the last move that happened, and redo
/// restores it.
#[test]
fn a_refused_multi_clip_move_leaves_the_undo_history_as_it_was() {
    use serde_json::json;
    let (mut e, t, [c, _, a]) = engine(false);
    let doc = spans(e.session(), t);
    // C and A move together by 500: both land free, one undo step puts both back.
    e.execute("edit.move_clips", &json!({"clips": [c.0, a.0], "by": 500})).unwrap_err();
    assert_eq!(spans(e.session(), t), doc, "C lands on L at [500, 1500): refused, A stays too");
    e.execute("edit.move_clips", &json!({"clips": [a.0], "by": 500})).unwrap();
    let moved = spans(e.session(), t);
    assert_ne!(moved, doc);
    e.execute("edit.move_clips", &json!({"clips": [c.0, a.0], "by": 4000})).unwrap_err();
    assert_eq!(spans(e.session(), t), moved);
    e.run("edit.undo").unwrap();
    assert_eq!(spans(e.session(), t), doc, "one undo takes back the one move that happened");
    e.run("edit.redo").unwrap();
    assert_eq!(spans(e.session(), t), moved);
}

/// Explicit removal is not a placement and is NOT changed by #819: Cut, Clear, Cut Time and Slip's
/// Insert Silence over a range that covers a locked clip remove what is in the range, lock or
/// not, and Clear of a selected locked clip removes it. This pins today's behavior until the
/// decision listed on the issue; it is not a ruling.
#[test]
fn explicit_cut_clear_and_delete_still_remove_locked_material_today() {
    use serde_json::json;
    let ranges = |e: &crate::Engine, t: TrackId| e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>();
    let cut_out = vec![(0, 1000), (1000, 1000), (3000, 2000), (6000, 1000)];
    for edit_lock in [false, true] {
        let cases: Vec<(&str, serde_json::Value, Vec<(i64, i64)>)> = vec![
            ("edit.cut", json!({"start": 2000, "end": 3000}), cut_out.clone()),
            ("edit.clear", json!({"start": 2000, "end": 3000}), cut_out.clone()),
            ("edit.insert_silence", json!({"start": 2000, "end": 3000}), cut_out.clone()),
            // Later material closes up, the locked clip's tail with it.
            ("event.cut_time", json!({"start": 2000, "end": 3000}), vec![(0, 1000), (1000, 1000), (2000, 2000), (5000, 1000)]),
        ];
        for (id, mut p, want) in cases {
            let (mut e, t, _) = engine(edit_lock);
            e.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
            p["tracks"] = json!([t.0]);
            e.execute(id, &p).unwrap_or_else(|err| panic!("{id}: {err}"));
            assert_eq!(ranges(&e, t), want, "{id} (edit lock {edit_lock})");
        }
        let (mut e, t, [_, l, _]) = engine(edit_lock);
        e.execute("edit.clear", &json!({"tracks": [t.0], "clips": [l.0], "start": 0, "end": 0})).unwrap();
        assert_eq!(ranges(&e, t), vec![(0, 1000), (6000, 1000)], "a selected locked clip is cleared (edit lock {edit_lock})");
    }
}
