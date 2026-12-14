//! The edit-lock invariant (#819, round 3): the review's four holes (B1 to B4) and the
//! container rulings (3a, 3b), each from the review's or the judge's own example. Every
//! refusal leaves the document as it was and adds no undo step.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Engine, EngineError};
use serde_json::{Value, json};
use transit_model::{ChannelFormat, Clip, ClipId, Playlist, Session, SourceId, TrackId, TrackKind};

fn refused(text: &str) -> Result<Value, EngineError> {
    Err(EngineError::Refused(text.into()))
}

/// Runs `id` expecting the refusal `text`; nothing changes and no undo step is added.
fn refuses(e: &mut Engine, id: &str, p: Value, text: &str) {
    let (doc, undo) = (e.session().clone(), e.undo_history());
    assert_eq!(e.execute(id, &p), refused(text), "{id} {p}");
    assert!(*e.session() == doc, "{id}: the document changed");
    assert_eq!(e.undo_history(), undo, "{id}: an undo step was added");
}

const GTR: &str = "Gtr has an edit-locked clip: unlock it to change it";
const COMP: &str = "Gtr has a locked clip in the comp edit";

/// B1, the review's first path: Beat Detective with Separate and Set Tempo split an edit-locked
/// audio clip, because the tempo change waived the left piece's new length.
#[test]
fn beat_detective_with_separate_and_set_tempo_does_not_split_an_edit_locked_clip() {
    let mut e = crate::demo::demo_engine();
    let kick = e.session().track_by_name("Kick").unwrap().clone();
    let c = kick.clips()[0].clone();
    e.execute("clip.edit_lock", &json!({"clips": [c.id.0]})).unwrap();
    let p = json!({"tracks": [kick.id.0], "start": c.start, "end": c.start + 48_000 * 8, "separate": true, "set_tempo": true});
    refuses(&mut e, "event.beat_detective", p, "Kick has an edit-locked clip: unlock it to change it");
}

/// An audio track whose clips follow the bars, holding `clips` on its one playlist.
fn ticks_audio(clips: Vec<Clip>) -> (Engine, TrackId) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
    let tr = s.track_mut(t).unwrap();
    tr.ticks_timebase = true;
    tr.playlists[0].clips = clips;
    (Engine::new(s), t)
}

/// B1, the judge's example: two adjacent one-bar audio clips at 120 BPM, the first edit-locked;
/// at 240 BPM the second starts half way into the first, and the retime would trim the first.
#[test]
fn a_tempo_change_that_would_trim_an_edit_locked_clip_against_its_neighbor_is_refused_whole() {
    let mut l = Clip::audio(ClipId(1), "L", SourceId(1), 0, 0, 96_000);
    l.edit_locked = true;
    let (mut e, _) = ticks_audio(vec![l, Clip::audio(ClipId(2), "N", SourceId(1), 0, 96_000, 96_000)]);
    refuses(&mut e, "event.tempo", json!({"bpm": 240, "at": 0}), GTR);
    // The review's example: the edit-locked clip moves later under a slower tempo and runs into a
    // time-locked clip, which keeps its samples.
    let mut l = Clip::audio(ClipId(1), "L", SourceId(1), 0, 40_000, 48_000);
    l.edit_locked = true;
    let mut t = Clip::audio(ClipId(2), "T", SourceId(1), 0, 96_000, 48_000);
    t.time_locked = true;
    let (mut e, _) = ticks_audio(vec![l, t]);
    refuses(&mut e, "event.tempo", json!({"bpm": 60, "at": 0}), GTR);
}

/// B1's false refusal: a tempo change moves an edit-locked MIDI clip with its bars, fades, gain
/// breakpoints and sync point included (a faithful conversion, ruling 7a).
#[test]
fn a_tempo_change_moves_an_edit_locked_midi_clip_with_its_fades_envelope_and_sync_point() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Keys"));
    let mut m = Clip::midi(ClipId(1), "M", 48_000, 96_000, transit_midi::Sequence::default());
    (m.fade_in.len, m.fade_out.len, m.sync_point, m.gain_env, m.edit_locked) = (4_800, 4_800, 4_800, vec![(9_600, -3.0)], true);
    s.track_mut(t).unwrap().playlists[0].clips.push(m);
    let mut e = Engine::new(s);
    e.execute("event.tempo", &json!({"bpm": 60, "at": 0})).unwrap();
    let m = e.session().track(t).unwrap().clips()[0].clone();
    assert_eq!(
        (m.start, m.length, m.fade_in.len, m.fade_out.len, m.sync_point, m.gain_env),
        (96_000, 192_000, 9_600, 9_600, 9_600, vec![(19_200, -3.0)])
    );
}

/// Track "Gtr": the active playlist holds `active`, a second playlist "Gtr.02" holds `take`.
fn comp(active: Vec<Clip>, take: Vec<Clip>) -> (Engine, TrackId) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
    let tr = s.track_mut(t).unwrap();
    tr.playlists[0].clips = active;
    tr.playlists.push(Playlist { name: "Gtr.02".into(), clips: take });
    (Engine::new(s), t)
}

/// B2: a take chosen over a locked clip that lies wholly inside the take's range moved the clip,
/// unchanged, onto the take's playlist; the take then played over it. Either lock refuses the
/// comp edit whole, with the comp wording (ruling 4).
#[test]
fn a_comp_edit_over_a_locked_clip_wholly_inside_the_take_is_refused() {
    for edit_lock in [false, true] {
        let mut l = Clip::audio(ClipId(1), "L", SourceId(1), 0, 200, 400);
        (l.edit_locked, l.time_locked) = (edit_lock, !edit_lock);
        let (mut e, t) = comp(vec![l], vec![Clip::audio(ClipId(2), "T", SourceId(2), 0, 0, 1_000)]);
        refuses(&mut e, "takes.set_active", json!({"track": t.0, "clip": 2}), COMP);
    }
}

/// B3's second line: a recording's new take that cannot be made to play over a locked clip
/// refuses the pass instead of staying silently on its own playlist.
#[test]
fn settling_a_new_take_over_a_locked_clip_is_refused() {
    let mut l = Clip::audio(ClipId(1), "L", SourceId(1), 0, 200, 400);
    l.time_locked = true;
    let (e, t) = comp(vec![l], vec![Clip::audio(ClipId(2), "T", SourceId(2), 0, 0, 1_000)]);
    let mut s = e.session().clone();
    let r = crate::takes::settle_new_takes(&mut s, t, 0, &[(ClipId(2), Some(2))]);
    assert_eq!(r, Err(crate::takes::Refusal::Locked(COMP.into())));
}

/// Track "Gtr", three playlists: Gtr (active) A [0, 1000) and K [5000, 6000); Gtr.02 the
/// edit-locked L [0, 1000) and M [5000, 6000); Gtr.03 N [0, 1000). Stack 0 is {A, L, N}.
fn three_playlists() -> (Engine, TrackId) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
    let audio = |id: u64, at: i64| Clip::audio(ClipId(id), format!("c{id}"), SourceId(1), 0, at, 1_000);
    let mut l = audio(3, 0);
    l.edit_locked = true;
    let tr = s.track_mut(t).unwrap();
    tr.playlists[0].clips = vec![audio(1, 0), audio(2, 5_000)];
    tr.playlists.push(Playlist { name: "Gtr.02".into(), clips: vec![l, audio(4, 5_000)] });
    tr.playlists.push(Playlist { name: "Gtr.03".into(), clips: vec![audio(5, 0)] });
    (Engine::new(s), t)
}

/// B4 and ruling 3b: Flatten and Delete Take removed an edit-locked clip from a playlist that
/// stays, because another playlist of the track was dropped in the same edit.
#[test]
fn flatten_or_delete_take_that_would_remove_an_edit_locked_clip_is_refused() {
    let deleted = "Gtr has an edit-locked clip: unlock it to delete it";
    let (mut e, t) = three_playlists();
    refuses(&mut e, "takes.flatten", json!({"tracks": [t.0], "stack": 0}), deleted);
    let stacks = e.session().track(t).unwrap().take_stacks();
    let number = stacks[0].takes.iter().find(|k| k.clips.iter().any(|(_, c)| *c == ClipId(3))).unwrap().number;
    refuses(&mut e, "takes.delete", json!({"track": t.0, "take": number, "stack": 0}), deleted);
}

/// Ruling 3a: a track or playlist that holds an edit-locked clip is not deleted with it.
#[test]
fn deleting_a_track_or_playlist_that_holds_an_edit_locked_clip_is_refused() {
    let (mut e, t) = three_playlists();
    refuses(&mut e, "track.delete", json!({"tracks": [t.0]}), "Gtr has an edit-locked clip: unlock it to delete the track");
    refuses(&mut e, "track.playlist_delete_unused", json!({"tracks": [t.0]}), "Gtr has an edit-locked clip: unlock it to delete the playlist");
}

/// Flatten Performance stores a MIDI clip's performance under its id (`Session::midi_originals`),
/// a setting the clip owns outside itself: on an edit-locked clip it is refused and nothing is
/// stored.
#[test]
#[ignore = "#819: fails until the invariant compares the settings a clip owns outside the edit values"]
fn flatten_performance_of_an_edit_locked_clip_is_refused() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Keys"));
    let note = transit_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 480 };
    let mut m = Clip::midi(ClipId(1), "M", 0, 48_000, transit_midi::Sequence { notes: vec![note].into(), ctrls: vec![] });
    m.edit_locked = true;
    s.track_mut(t).unwrap().playlists[0].clips.push(m);
    let mut e = Engine::new(s);
    refuses(&mut e, "event.flatten_performance", json!({"clips": [1]}), "Keys has an edit-locked clip: unlock it to change it");
    assert!(e.session().midi_originals.is_empty(), "no performance stored");
}

/// The playlist ruling: a copy of a locked clip keeps both locks, and the copied clips keep the
/// settings stored outside the clip (clip effects, elastic settings) under their new ids, through
/// Duplicate Playlist and Copy to New Playlist. Copy to New Playlist says the copy now plays.
#[test]
fn playlist_copies_keep_both_locks_and_the_clip_settings() {
    for (id, p) in
        [("track.playlist_duplicate", json!({"tracks": [1]})), ("edit.copy_to_new_playlist", json!({"tracks": [1], "start": 0, "end": 2_000}))]
    {
        let mut l = Clip::audio(ClipId(1), "L", SourceId(1), 0, 0, 1_000);
        (l.edit_locked, l.time_locked) = (true, true);
        let (mut e, t) = ticks_audio(vec![l]);
        assert_eq!(t.0, 1);
        e.session_mut().edit.values.insert("clip_fx.1.gain".into(), -3.0);
        e.session_mut().edit.values.insert("elastic.1.ratio".into(), 2.0);
        e.session_mut().edit.set_flag("clip_fx.bypass.1", true);
        let v = e.execute(id, &p).unwrap();
        let s = e.session();
        let copy = s.track(t).unwrap().clips()[0].clone();
        assert_ne!(copy.id, ClipId(1), "{id}: the copy plays");
        assert!(copy.edit_locked && copy.time_locked, "{id}: the copy keeps both locks");
        let c = copy.id.0;
        assert_eq!(s.edit.values.get(&format!("clip_fx.{c}.gain")), Some(&-3.0), "{id}: clip effects copied");
        assert_eq!(s.edit.values.get(&format!("elastic.{c}.ratio")), Some(&2.0), "{id}: elastic settings copied");
        assert!(s.edit.flag(&format!("clip_fx.bypass.{c}")), "{id}: the bypass copied");
        if id == "edit.copy_to_new_playlist" {
            assert_eq!(v["notice"], "Copied selection to Gtr.02. Gtr.02 is now playing.");
        }
    }
}

/// A playlist copy carries every setting the clip owns outside itself, the conform reference and
/// the stored performance included, so the copy restores and conforms as the original does.
#[test]
#[ignore = "#819: fails until the copies carry every setting a clip owns outside itself"]
fn playlist_copies_keep_the_conform_reference_and_the_stored_performance() {
    for (id, p) in
        [("track.playlist_duplicate", json!({"tracks": [1]})), ("edit.copy_to_new_playlist", json!({"tracks": [1], "start": 0, "end": 2_000}))]
    {
        let (mut e, t) = ticks_audio(vec![Clip::audio(ClipId(1), "A", SourceId(1), 0, 0, 1_000)]);
        e.session_mut().edit.values.insert("clip.bpm.1".into(), 90.0);
        e.session_mut().edit.values.insert("clip.len0.1".into(), 1_000.0);
        e.session_mut().midi_originals.insert(1, transit_midi::Sequence::default());
        e.execute(id, &p).unwrap();
        let s = e.session();
        let c = s.track(t).unwrap().clips()[0].id.0;
        assert_ne!(c, 1, "{id}: the copy plays");
        assert_eq!(s.edit.values.get(&format!("clip.bpm.{c}")), Some(&90.0), "{id}: the conform reference copied");
        assert_eq!(s.edit.values.get(&format!("clip.len0.{c}")), Some(&1_000.0), "{id}: the conform length copied");
        assert!(s.midi_originals.contains_key(&c), "{id}: the stored performance copied");
    }
}

/// The invariant itself, on documents built by hand: what a future command might do.
mod backstop {
    use super::*;
    use crate::locks::edit_lock_violation;

    fn violates(before: &Session, after: &Session) -> bool {
        edit_lock_violation("test.edit", before, after, None).is_some()
    }

    fn doc() -> Session {
        three_playlists().0.session().clone()
    }

    fn pl(s: &mut Session, i: usize) -> &mut Playlist {
        &mut s.tracks[0].playlists[i]
    }

    #[test]
    fn a_locked_clip_moved_unchanged_to_another_playlist_breaks_it() {
        let before = doc();
        let mut after = before.clone();
        let l = pl(&mut after, 1).clips.remove(0);
        pl(&mut after, 2).clips.insert(0, l);
        assert!(violates(&before, &after));
    }

    #[test]
    fn a_playlist_removed_before_the_locked_clips_own_keeps_it() {
        let before = doc();
        let mut after = before.clone();
        // Gtr.02 holds L; removing Gtr.03 (after it) and then the first (when not active) shifts it.
        after.tracks[0].playlists.remove(2);
        assert!(!violates(&before, &after));
        let mut before = doc();
        before.tracks[0].active_playlist = 2;
        let mut after = before.clone();
        after.tracks[0].playlists.remove(0);
        after.tracks[0].active_playlist = 1;
        assert!(!violates(&before, &after), "Gtr.02 is now at index 0, still inactive");
    }

    #[test]
    fn switching_or_duplicating_the_playing_playlist_keeps_it() {
        // The playlist ruling: the track's choice of playlist is not the clip's.
        let before = doc();
        let mut after = before.clone();
        after.tracks[0].active_playlist = 1;
        assert!(!violates(&before, &after), "its playlist starts playing");
        let mut after = before.clone();
        after.tracks[0].playlists.push(Playlist::new("Gtr.04"));
        after.tracks[0].active_playlist = 3;
        assert!(!violates(&before, &after), "a new empty playlist plays");
        // Duplicate Playlist: the copy plays, the original stays whole where it was.
        let mut before = doc();
        before.tracks[0].active_playlist = 1;
        let mut after = before.clone();
        let mut copy = after.tracks[0].playlists[1].clone();
        copy.name = "Gtr.04".into();
        copy.clips.iter_mut().zip(10..).for_each(|(c, id)| c.id = ClipId(id));
        after.tracks[0].playlists.push(copy);
        after.tracks[0].active_playlist = 3;
        assert!(!violates(&before, &after), "its playlist stops playing");
    }

    /// B2's shape, as `activate_clip` left it before the comp check: the locked clip, unchanged,
    /// moved onto the take's playlist and the take onto the playing one. Caught by (i).
    #[test]
    fn a_comp_swap_that_moves_it_to_the_takes_playlist_breaks_it() {
        let mut before = doc();
        before.tracks[0].active_playlist = 1;
        let mut after = before.clone();
        let l = pl(&mut after, 1).clips.remove(0);
        let n = pl(&mut after, 2).clips.remove(0);
        pl(&mut after, 1).clips.insert(0, n);
        pl(&mut after, 2).clips.push(l);
        assert!(violates(&before, &after));
    }

    /// B3's shape: a lap placed over it on its own (playing) playlist. Caught by (iii).
    #[test]
    fn a_lap_landing_over_it_on_its_playlist_breaks_it() {
        let mut before = doc();
        before.tracks[0].active_playlist = 1;
        let mut after = before.clone();
        pl(&mut after, 1).clips.push(Clip::audio(ClipId(9), "lap", SourceId(2), 0, 0, 4_000));
        assert!(violates(&before, &after));
    }

    #[test]
    fn a_clip_newly_heard_over_it_breaks_it_and_one_already_there_does_not() {
        let before = doc();
        // A new clip over L on its playlist.
        let mut after = before.clone();
        pl(&mut after, 1).clips.push(Clip::audio(ClipId(9), "X", SourceId(1), 0, 500, 1_000));
        assert!(violates(&before, &after));
        // An existing neighbor that grows over it.
        let mut after = before.clone();
        let m = pl(&mut after, 1).clips.iter_mut().find(|c| c.id == ClipId(4)).unwrap();
        (m.start, m.length) = (900, 5_100);
        assert!(violates(&before, &after));
        // A muted clip over it that is unmuted.
        let mut before = doc();
        let mut x = Clip::audio(ClipId(9), "X", SourceId(1), 0, 500, 1_000);
        x.muted = true;
        pl(&mut before, 1).clips.push(x);
        let mut after = before.clone();
        pl(&mut after, 1).clips.iter_mut().find(|c| c.id == ClipId(9)).unwrap().muted = false;
        assert!(violates(&before, &after));
        // An overlapping neighbor already heard there may shrink, or change its own gain.
        let mut before = doc();
        pl(&mut before, 1).clips.push(Clip::audio(ClipId(9), "X", SourceId(1), 0, 500, 1_000));
        let mut after = before.clone();
        let x = pl(&mut after, 1).clips.iter_mut().find(|c| c.id == ClipId(9)).unwrap();
        (x.start, x.length, x.gain_db) = (700, 800, -6.0);
        assert!(!violates(&before, &after));
    }

    /// Every setting stored outside the clip under its id is the clip's (the class, not the case):
    /// the conform and pitch references in the edit values and the stored performance of Flatten
    /// Performance (`Session::midi_originals`).
    #[test]
    #[ignore = "#819: fails until the invariant compares every setting a clip owns outside itself"]
    fn every_setting_stored_under_its_id_is_compared() {
        let before = doc();
        for key in ["clip.bpm.3", "clip.len0.3", "clip.pitch.3"] {
            let mut after = before.clone();
            after.edit.values.insert(key.into(), 1.5);
            assert!(violates(&before, &after), "{key}: a conform or pitch reference stored outside the clip");
        }
        let mut after = before.clone();
        after.edit.values.insert("clip.bpm.31".into(), 1.5);
        assert!(!violates(&before, &after), "another clip's reference");
        let mut after = before.clone();
        after.midi_originals.insert(3, transit_midi::Sequence::default());
        assert!(violates(&before, &after), "a stored performance (Flatten Performance)");
        let mut after = before.clone();
        after.midi_originals.insert(31, transit_midi::Sequence::default());
        assert!(!violates(&before, &after), "another clip's stored performance");
    }

    #[test]
    fn every_field_its_track_and_its_own_settings_are_compared() {
        let before = doc();
        let mut after = before.clone();
        after.tracks.clear();
        assert!(violates(&before, &after), "the track is gone");
        let mut after = before.clone();
        pl(&mut after, 1).clips[0].time_locked = true;
        assert!(violates(&before, &after), "a lock flag changed by an ordinary command");
        assert!(edit_lock_violation("clip.time_lock", &before, &after, None).is_none(), "the lock toggle itself");
        let mut after = before.clone();
        after.edit.values.insert("clip_fx.3.gain".into(), -3.0);
        assert!(violates(&before, &after), "a clip effect stored outside the clip");
        let mut after = before.clone();
        after.edit.set_flag("clip_fx.bypass.3", true);
        assert!(violates(&before, &after), "a clip effect bypass stored outside the clip");
        let mut after = before.clone();
        after.edit.values.insert("elastic.3.ratio".into(), 2.0);
        assert!(violates(&before, &after), "an elastic setting stored outside the clip");
        let mut after = before.clone();
        after.edit.values.insert("elastic.31.ratio".into(), 2.0);
        assert!(!violates(&before, &after), "another clip's setting");
        for id in ["edit.undo", "edit.redo"] {
            let mut after = before.clone();
            after.tracks.clear();
            assert!(edit_lock_violation(id, &before, &after, None).is_none(), "{id} moves through the history");
        }
    }
}
