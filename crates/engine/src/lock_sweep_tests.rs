//! The guard against the next unlisted command (#819): every command in the registry, run with
//! plausible arguments over a small session holding edit-locked and time-locked clips on two
//! playlists, either is refused (any error) or leaves the locks intact by an oracle written here
//! apart from the engine's own check (`locks.rs`):
//! - every edit-locked clip is still on the playlist of the same name on its track, its JSON equal
//!   but for the take number and its name, color and rating, its settings outside the clip unchanged, and no unmuted clip
//!   overlaps it on its playlist that did not overlap it before (which playlist plays is the
//!   track's choice, not the clip's);
//! - every time-locked clip still there keeps its material where it was (start less source offset)
//!   on the playlist it was on (unless a render gave it a new source).
//!
//! Commands not driven here, with the reason, are in [`SKIPPED`].

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::Engine;
use serde_json::{Value, json};
use transit_model::{ChannelFormat, Clip, ClipId, Playlist, Session, SourceId, TrackId, TrackKind};
use transit_time::Range;

/// Not driven generically, by prefix or id, with the reason.
const SKIPPED: &[(&str, &str)] = &[
    ("session.", "replaces or closes the document: no edit of it"),
    ("app.", "quits or reports on the app"),
    ("file.", "reads or writes files by path (import and export placements have their own lock tests)"),
    ("help.", "opens help"),
    ("edit.undo", "ordinary history: exempt by ruling 7c (tested in lock_table_tests)"),
    ("edit.redo", "ordinary history: exempt by ruling 7c"),
    ("clip.edit_lock", "the lock toggle itself: unlocking is its purpose"),
    ("clip.time_lock", "the lock toggle itself"),
];

struct Fixture {
    e: Engine,
    gtr: TrackId,
    keys: TrackId,
    ids: Vec<ClipId>,
}

/// "Gtr" (audio): playlist "Gtr" plays C [0, 1000), the edit-locked L [1000, 5000), the
/// time-locked T [6000, 7000) and A [8000, 9000); playlist "Gtr.02" holds the edit-locked L2
/// [1000, 5000) and X [6000, 7000). "Keys" (MIDI, samples timebase): the edit-locked M
/// [0, 48000) and the time-locked N [48000, 96000), one note each.
fn fixture() -> Fixture {
    let mut s = Session::default();
    let gtr = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
    let keys = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Keys"));
    let ids: Vec<ClipId> = (0..8).map(|_| s.new_clip_id()).collect();
    let audio = |i: usize, at: i64, len: i64| Clip::audio(ids[i], format!("c{i}"), SourceId(1), at, at, len);
    let (mut l, mut t, mut l2) = (audio(1, 1000, 4000), audio(2, 6000, 1000), audio(4, 1000, 4000));
    (l.edit_locked, t.time_locked, l2.edit_locked) = (true, true, true);
    let tr = s.track_mut(gtr).unwrap();
    tr.playlists[0].clips = vec![audio(0, 0, 1000), l, t, audio(3, 8000, 1000)];
    tr.playlists.push(Playlist { name: "Gtr.02".into(), clips: vec![l2, audio(5, 6000, 1000)] });
    let note = transit_midi::Sequence {
        notes: vec![transit_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 480 }].into(),
        ctrls: vec![],
    };
    let (mut m, mut n) = (Clip::midi(ids[6], "M", 0, 48_000, note.clone()), Clip::midi(ids[7], "N", 48_000, 48_000, note));
    (m.edit_locked, n.time_locked) = (true, true);
    let tr = s.track_mut(keys).unwrap();
    tr.ticks_timebase = false;
    tr.playlists[0].clips = vec![m, n];
    Fixture { e: Engine::new(s), gtr, keys, ids }
}

/// The parameter sets each command is run with: named clips (locked, time-locked, mixed), a
/// range over the locked clips, a point inside one, and the selection alone.
fn variants(f: &Fixture) -> Vec<(&'static str, Value)> {
    let [c, l, t, a, l2, x, m, n] = f.ids[..] else { panic!() };
    let base = json!({
        "tracks": [f.gtr.0, f.keys.0], "track": f.gtr.0, "start": 0, "end": 10_000, "at": 3_000, "by": 500, "to": 2_000,
        "bpm": 60, "db": -3.0, "name": "x", "color": [1, 2, 3], "value": true, "take": 1, "stack": 0, "index": 1,
        "count": 2, "length": 2_000, "pitch": 62, "start_ticks": 0, "amount": 1, "ratio": 2.0, "separate": true,
        "set_tempo": true,
    });
    let with = |extra: Value| {
        let mut p = base.clone();
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    };
    vec![
        ("edit-locked", with(json!({"clip": l.0, "clips": [l.0, m.0, l2.0]}))),
        ("time-locked", with(json!({"clip": t.0, "clips": [t.0, n.0]}))),
        ("mixed", with(json!({"clip": c.0, "clips": [c.0, l.0, t.0, a.0, x.0, m.0, n.0]}))),
        ("point", with(json!({"start": 3_000, "end": 3_000, "clip": x.0, "clips": [x.0]}))),
        ("selection", json!({})),
    ]
}

/// Where a clip is: (playlist name, clip as JSON without its take number).
fn locate(s: &Session, id: ClipId) -> Option<(String, bool, Clip)> {
    s.tracks
        .iter()
        .find_map(|t| t.playlists.iter().enumerate().find_map(|(i, p)| p.clip(id).map(|c| (p.name.clone(), i == t.active_playlist, c.clone()))))
}

/// The clip as JSON without what the edit lock does not hold: its take number and its descriptive
/// metadata (name, color, rating: rulings 1a to 1c).
fn json_of(c: &Clip) -> Value {
    let mut v = serde_json::to_value(c).unwrap();
    for k in ["take", "name", "color", "rating"] {
        v.as_object_mut().unwrap().remove(k);
    }
    v
}

/// Every setting stored under the clip's id outside the clip: edit values and flags whose key
/// names the id as its second segment (`clip_fx.3.gain`, `elastic.3.ratio`) or as the last of three
/// (`clip.bpm.3`, `clip_fx.bypass.3`), and the stored performance.
fn owned(s: &Session, id: ClipId) -> Vec<String> {
    let n = id.0.to_string();
    let names_it = |k: &str| {
        let seg: Vec<&str> = k.split('.').collect();
        (k.starts_with("clip") || k.starts_with("elastic.")) && (seg.get(1) == Some(&n.as_str()) || (seg.len() == 3 && seg[2] == n))
    };
    let mut out: Vec<String> = s.edit.values.iter().filter(|(k, _)| names_it(k)).map(|(k, v)| format!("{k}={v}")).collect();
    out.extend(s.edit.flags.iter().filter(|k| names_it(k)).cloned());
    out.extend(s.midi_originals.get(&id.0).map(|p| format!("performance={}", serde_json::to_string(p).unwrap())));
    out
}

/// The unmuted clips overlapping `r` on playlist `name` of the track holding `id`, other than `id`.
fn heard_over(s: &Session, id: ClipId, name: &str, r: Range) -> Vec<(ClipId, Range)> {
    let t = s.tracks.iter().find(|t| t.playlists.iter().any(|p| p.clip(id).is_some())).unwrap();
    let p = t.playlists.iter().find(|p| p.name == name).unwrap();
    p.clips.iter().filter(|c| c.id != id && !c.muted).filter_map(|c| c.range().intersect(&r).map(|o| (c.id, o))).collect()
}

/// What breaks the locks between `before` and `after`, if anything.
fn broken(before: &Session, after: &Session) -> Option<String> {
    for (bt, b) in before.tracks.iter().flat_map(|t| t.playlists.iter().flat_map(move |p| p.clips.iter().map(move |c| (t, c)))) {
        let was = locate(before, b.id).unwrap();
        if b.edit_locked {
            let Some(now) = locate(after, b.id) else { return Some(format!("edit-locked {} on {} is gone", b.name, bt.name)) };
            if now.0 != was.0 {
                return Some(format!("edit-locked {} moved from playlist {} to {}", b.name, was.0, now.0));
            }
            if json_of(&now.2) != json_of(b) {
                return Some(format!("edit-locked {} changed: {} -> {}", b.name, json_of(b), json_of(&now.2)));
            }
            if owned(before, b.id) != owned(after, b.id) {
                return Some(format!("settings of edit-locked {} changed", b.name));
            }
            let (old, new) = (heard_over(before, b.id, &was.0, b.range()), heard_over(after, b.id, &now.0, b.range()));
            if let Some(n) = new.iter().find(|(c, r)| !old.iter().any(|(o, w)| o == c && w.start <= r.start && r.end <= w.end)) {
                return Some(format!("clip {} is newly heard over edit-locked {} at {:?}", n.0.0, b.name, n.1));
            }
        } else if b.time_locked
            && let Some(now) = locate(after, b.id)
        {
            if now.0 != was.0 {
                return Some(format!("time-locked {} moved from playlist {} to {}", b.name, was.0, now.0));
            }
            let anchor = |c: &Clip| if c.is_audio() { c.start - c.source_offset() } else { c.start };
            // A render gives it a new source at the same place: compared only on the same source.
            if b.is_audio() && now.2.source() == b.source() && anchor(&now.2) != anchor(b) {
                return Some(format!("time-locked {}'s material moved: {} -> {}", b.name, anchor(b), anchor(&now.2)));
            }
        }
    }
    None
}

#[test]
fn every_command_keeps_the_locks_or_is_refused() {
    let skipped = |id: &str| SKIPPED.iter().any(|(k, _)| if k.ends_with('.') { id.starts_with(k) } else { id == *k });
    let (mut ran, mut applied) = (0, 0);
    let mut failures = Vec::new();
    for spec in crate::cmd::command_specs().iter().filter(|c| !skipped(c.id)) {
        for (name, p) in variants(&fixture()) {
            let mut f = fixture();
            {
                let ed = &mut f.e.session_mut().edit;
                ed.selected_tracks = vec![f.gtr, f.keys];
                ed.selected_clips = vec![f.ids[0], f.ids[1], f.ids[2]];
                ed.selection = Range::new(500, 5_500);
            }
            let before = f.e.session().clone();
            ran += 1;
            if f.e.execute(spec.id, &p).is_ok() {
                applied += 1;
                if let Some(why) = broken(&before, f.e.session()) {
                    failures.push(format!("{} ({name}): {why}", spec.id));
                }
            }
        }
    }
    println!("{ran} runs, {applied} applied");
    assert!(ran > 1_000 && applied > 300, "the registry was driven: {ran} runs, {applied} applied");
    assert!(failures.is_empty(), "{} commands broke a lock:\n{}", failures.len(), failures.join("\n"));
}
