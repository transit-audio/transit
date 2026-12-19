//! Mixed selections (#819, the maintainer's ruling: "preserve the locked clips and clearly report
//! which operations were prevented"): every command that edits clips one by one applies to the
//! clips it may change, keeps the edit-locked ones, says so in one undo step, and is refused when
//! only edit-locked clips are left. An edit made across clips together (a crossfade, a heal) with
//! an edit-locked one among them is refused whole. The table is in `locks`' module docs.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Engine, EngineError};
use serde_json::{Value, json};
use transit_audio_io::{AudioBuffer, FileFormat};
use transit_model::{ChannelFormat, Clip, ClipId, Fade, FadeShape, Session, TrackId, TrackKind};

const LEN: i64 = 96_000;

/// Two seconds of audio with a click every quarter second, so transients are found.
fn clicks(s: &mut Session) -> transit_model::SourceId {
    let mut ch = vec![0.0_f32; LEN as usize];
    for k in (0..LEN as usize).step_by(12_000) {
        for (i, x) in ch.iter_mut().skip(k).take(200).enumerate() {
            *x = if i % 2 == 0 { 0.9 } else { -0.9 };
        }
    }
    crate::io::add_source(s, "clicks", AudioBuffer { sample_rate: 48_000, channels: vec![ch] }, None, FileFormat::Wav)
}

/// The locked track holds edit-locked clips, the free track the same clips unlocked.
struct Rig {
    e: Engine,
    locked: TrackId,
    free: TrackId,
    /// The first clip of each track.
    clips: [ClipId; 2],
    /// The locked track's name.
    name: &'static str,
}

/// Audio: "Gtr" holds the edit-locked L and "Bass" the free B, both over [0, LEN) with a short
/// fade in; or, with `pieces`, each track holds two touching pieces of one recording, split at the
/// middle (both of Gtr's edit-locked).
fn audio(pieces: bool) -> Rig {
    let mut s = Session::default();
    let src = clicks(&mut s);
    let locked = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
    let free = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Bass"));
    let mut ids = Vec::new();
    for t in [locked, free] {
        let id = s.new_clip_id();
        let mut cs = if pieces {
            let next = s.new_clip_id();
            vec![Clip::audio(id, "P1", src, 0, 0, LEN / 2), Clip::audio(next, "P2", src, LEN / 2, LEN / 2, LEN / 2)]
        } else {
            vec![Clip::audio(id, "A", src, 0, 0, LEN)]
        };
        for c in &mut cs {
            c.fade_in = Fade { len: 1_000, shape: FadeShape::EqualPower, curvature: 0.0 };
            c.edit_locked = t == locked;
        }
        ids.push(id);
        s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips = cs;
    }
    let mut e = Engine::new(s);
    e.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
    Rig { e, locked, free, clips: [ids[0], ids[1]], name: "Gtr" }
}

/// MIDI: "Keys" holds the edit-locked M and "Lead" the free N, each with two notes off the grid;
/// with `flattened`, each also has a stored performance one semitone higher (for Restore).
fn midi(flattened: bool) -> Rig {
    let mut s = Session::default();
    let locked = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Keys"));
    let free = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Lead"));
    let mut ids = Vec::new();
    for t in [locked, free] {
        let id = s.new_clip_id();
        let seq = |pitch| {
            let note = |start| transit_midi::Note { pitch, velocity: 90, release_velocity: 64, channel: 0, start, length: 200 };
            transit_midi::Sequence { notes: vec![note(17), note(497)].into(), ctrls: vec![] }
        };
        let mut c = Clip::midi(id, "M", 0, LEN, seq(60));
        c.edit_locked = t == locked;
        if flattened {
            s.midi_originals.insert(id.0, seq(61));
        }
        ids.push(id);
        s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.push(c);
    }
    Rig { e: Engine::new(s), locked, free, clips: [ids[0], ids[1]], name: "Keys" }
}

/// The clips of `t`, every playlist.
fn clips(e: &Engine, t: TrackId) -> Vec<Clip> {
    e.session().track(t).unwrap().playlists.iter().flat_map(|p| p.clips.clone()).collect()
}

/// How a command names its targets: tracks with a range or point, or the clips themselves.
#[derive(Clone, Copy)]
enum Targets {
    Tracks,
    Clips,
}

type Row = (&'static str, fn() -> Rig, Value, Targets, &'static str);

/// Each command that edits clips one by one, the rig it runs on, its parameters, how it names
/// its targets, and the verb its notice uses.
fn independent() -> Vec<Row> {
    let a: fn() -> Rig = || audio(false);
    let p: fn() -> Rig = || audio(true);
    let m: fn() -> Rig = || midi(false);
    let f: fn() -> Rig = || midi(true);
    use Targets::{Clips, Tracks};
    vec![
        ("edit.separate", a, json!({"at": 48_000}), Tracks, "separate"),
        ("edit.separate_on_grid", a, json!({"start": 0, "end": LEN}), Tracks, "separate"),
        ("edit.separate_at_transients", a, json!({"start": 0, "end": LEN, "sensitivity": 0.5}), Tracks, "separate"),
        ("edit.trim_to_selection", a, json!({"start": 24_000, "end": 72_000}), Tracks, "trim"),
        ("edit.trim_start_to_insertion", a, json!({"at": 24_000}), Tracks, "trim"),
        ("edit.trim_end_to_insertion", a, json!({"at": 72_000}), Tracks, "trim"),
        ("edit.fades_create", a, json!({"start": 0, "end": 24_000}), Tracks, "fade"),
        ("edit.fades_delete", a, json!({"start": 0, "end": 24_000}), Tracks, "fade"),
        ("edit.fade_to_start", a, json!({}), Tracks, "fade"),
        ("edit.fade_to_end", a, json!({}), Tracks, "fade"),
        ("edit.heal", p, json!({"start": 47_000, "end": 49_000}), Tracks, "heal"),
        ("audiosuite.process", a, json!({"process": "invert"}), Clips, "process"),
        ("edit.trim_to_fill_selection", a, json!({"start": 24_000, "end": 72_000}), Clips, "change"),
        ("event.transpose", m, json!({"semitones": 2}), Clips, "change"),
        ("event.quantize", m, json!({}), Clips, "change"),
        ("event.change_velocity", m, json!({"set": 50}), Clips, "change"),
        ("event.change_duration", m, json!({"add": 10}), Clips, "change"),
        ("event.flatten_performance", m, json!({}), Clips, "change"),
        ("event.restore_performance", f, json!({}), Clips, "change"),
    ]
}

/// Runs `id` on the targets `on` (0 the locked track's first clip, 1 the free one's), with the
/// selection a point at the middle for the commands that read it.
fn run(r: &mut Rig, id: &str, p: &Value, how: Targets, on: &[usize]) -> Result<Value, EngineError> {
    let tracks: Vec<u64> = on.iter().map(|i| [r.locked, r.free][*i].0).collect();
    let ids: Vec<u64> = on.iter().map(|i| r.clips[*i].0).collect();
    r.e.execute("edit.select", &json!({"tracks": tracks, "start": 48_000, "end": 48_000})).unwrap();
    let mut p = p.clone();
    match how {
        Targets::Tracks => p["tracks"] = json!(tracks),
        Targets::Clips => p["clips"] = json!(ids),
    }
    r.e.execute(id, &p)
}

/// The commands that name tracks and a range or point.
#[test]
fn a_mixed_range_edit_applies_to_the_free_clips_and_an_edit_locked_one_alone_is_refused() {
    check(independent().into_iter().filter(|r| matches!(r.3, Targets::Tracks)).collect());
}

/// The commands that name clips.
#[test]
fn a_mixed_clip_edit_applies_to_the_free_clips_and_an_edit_locked_one_alone_is_refused() {
    check(independent().into_iter().filter(|r| matches!(r.3, Targets::Clips)).collect());
}

/// For each row: a mixed selection applies to the free clip and keeps the edit-locked one with the
/// notice, in one undo step; the edit-locked clip alone is refused and nothing changes.
fn check(rows: Vec<Row>) {
    assert!(rows.len() > 5, "the rows were selected");
    for (id, rig, p, how, verb) in rows {
        // Mixed: the free clip changes, the edit-locked clip stays, the notice names it, and one
        // undo step takes the change back.
        let mut r = rig();
        let (locked, free) = (clips(&r.e, r.locked), clips(&r.e, r.free));
        let originals = r.e.session().midi_originals.clone();
        let v = run(&mut r, id, &p, how, &[0, 1]).unwrap_or_else(|e| panic!("{id}: {e}"));
        let track = r.name;
        let n = if matches!(how, Targets::Clips) { 1 } else { locked.len() };
        let kept = if n == 1 {
            format!("Kept 1 edit-locked clip on {track}: unlock it to {verb} it")
        } else {
            format!("Kept {n} edit-locked clips on {track}: unlock them to {verb} them")
        };
        assert_eq!(v["notice"], json!(kept), "{id}: {v}");
        assert_eq!(v["kept_locked"], json!(true), "{id}");
        assert_eq!(clips(&r.e, r.locked), locked, "{id}: the edit-locked clip changed");
        let lock_id = r.clips[0].0;
        assert_eq!(r.e.session().midi_originals.get(&lock_id), originals.get(&lock_id), "{id}: the edit-locked clip's stored performance changed");
        let changed = clips(&r.e, r.free) != free || r.e.session().midi_originals != originals;
        assert!(changed, "{id}: the free clip was not changed");
        let undo = r.e.undo_label().map(str::to_string);
        r.e.run("edit.undo").unwrap();
        assert_eq!(clips(&r.e, r.free), free, "{id}: one undo step ({undo:?}) takes it back");
        assert_eq!(r.e.session().midi_originals, originals, "{id}: one undo step takes the stored performance back");
        // The edit-locked clip alone: refused, nothing changes, no undo step.
        let mut r = rig();
        let (doc, undo) = (r.e.session().clone(), r.e.undo_history());
        let refusal = if n == 1 {
            format!("{track} has an edit-locked clip: unlock it to {verb} it")
        } else {
            format!("{track} has edit-locked clips: unlock them to {verb} them")
        };
        let got = run(&mut r, id, &p, how, &[0]);
        assert_eq!(got, Err(EngineError::Refused(refusal)), "{id}");
        assert!(r.e.session().tracks == doc.tracks && r.e.session().midi_originals == doc.midi_originals, "{id}: the document changed");
        assert_eq!(r.e.undo_history(), undo, "{id}: an undo step was added");
    }
}

/// An edit made across clips together, one of them edit-locked, is refused whole: applying it to
/// the free clip alone would give a different result from the one asked for.
#[test]
fn an_edit_across_a_free_and_an_edit_locked_clip_is_refused_whole() {
    let refusal = |verb: &str| {
        Err(EngineError::Refused(format!(
            "Gtr has an edit-locked clip this would {verb} together with other clips: unlock it to {verb} them together"
        )))
    };
    // Gtr: a free piece [0, LEN/2) and an edit-locked piece after it, touching.
    let mut r = audio(true);
    let t = r.locked;
    for c in &mut r.e.session_mut().track_mut(t).unwrap().playlists[0].clips {
        c.edit_locked = c.start > 0;
    }
    let doc = r.e.session().clone();
    // A crossfade over the boundary.
    assert_eq!(r.e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 47_000, "end": 49_000})), refusal("fade"));
    assert!(*r.e.session() == doc, "the crossfade changed nothing");
    // A heal of the free piece with the edit-locked piece.
    assert_eq!(r.e.execute("edit.heal", &json!({"tracks": [t.0], "start": 47_000, "end": 49_000})), refusal("heal"));
    assert!(*r.e.session() == doc, "the heal changed nothing");
    // The same crossfade when the free piece reads the end of its file: with no handle to extend
    // into, its half of the crossfade equals the fade out it would get alone, so only the named
    // crossfade check tells the two apart.
    let free = r.e.session().track(t).unwrap().clips().iter().find(|c| c.start == 0).unwrap().id;
    let c = r.e.session_mut().find_clip_mut(free).unwrap();
    c.content = transit_model::ClipContent::Audio { source: c.source().unwrap(), offset: LEN / 2, anchor: 0 };
    let doc = r.e.session().clone();
    assert_eq!(r.e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 47_000, "end": 49_000})), refusal("fade"));
    assert!(*r.e.session() == doc, "the crossfade changed nothing");
    // Transients found in the mix of a track: holding the edit-locked piece out changes where the
    // free piece on the same track would be separated, so the result depends on it.
    let mut r = audio(true);
    let t = r.locked;
    for c in &mut r.e.session_mut().track_mut(t).unwrap().playlists[0].clips {
        c.edit_locked = c.start > 0;
        if c.start > 0 {
            // Overlapping the free piece, so its clicks are mixed into the free piece's span.
            (c.start, c.length) = (12_000, LEN - 12_000);
        }
    }
    let doc = r.e.session().clone();
    let p = json!({"tracks": [t.0], "start": 0, "end": LEN, "sensitivity": 0.5});
    assert_eq!(r.e.execute("edit.separate_at_transients", &p), refusal("separate"));
    assert!(*r.e.session() == doc, "the separate changed nothing");
}

/// The second run of a mixed edit has no effect outside the document: the clips the edit makes
/// take exactly the ids the same edit takes with the edit-locked clip not among its targets, and
/// the clipboard and staged imports are untouched.
#[test]
fn a_mixed_edit_allocates_the_ids_of_the_free_edit_alone_and_touches_nothing_outside_the_document() {
    let ids_after = |on: &[usize]| {
        let mut r = audio(false);
        run(&mut r, "edit.separate", &json!({"at": 48_000}), Targets::Tracks, on).unwrap();
        let made: Vec<ClipId> = clips(&r.e, r.free).iter().map(|c| c.id).filter(|c| *c != r.clips[1]).collect();
        (made, r.e.session().next_id)
    };
    let (mixed, alone) = (ids_after(&[0, 1]), ids_after(&[1]));
    assert_eq!(mixed, alone, "the mixed Separate numbers its pieces as the Separate of the free track alone");
    assert_eq!(mixed.0.len(), 1, "one new piece");
    // The clipboard and the staged imports.
    let mut r = audio(false);
    r.e.execute("edit.copy", &json!({"tracks": [r.free.0], "start": 0, "end": 1_000})).unwrap();
    let held = r.e.clipboard.clone();
    assert_eq!(held.tracks.iter().flatten().count(), 1, "the clipboard holds a copy");
    let staged = r.e.imports.all();
    let v = run(&mut r, "edit.separate", &json!({"at": 48_000}), Targets::Tracks, &[0, 1]).unwrap();
    assert_eq!(v["kept_locked"], json!(true));
    assert!(r.e.clipboard == held, "the clipboard changed");
    assert_eq!(r.e.imports.all(), staged, "the staged imports changed");
}

/// #848: a free clip A before an edit-locked clip B on one track. A Separate over a range that
/// starts inside A and ends inside B splits A into two pieces, and B is kept whole: the kept clip
/// goes back where its start places it, after both pieces of A, not between them.
#[test]
fn a_kept_edit_locked_clip_stays_in_time_order_after_a_free_clip_is_split_ahead_of_it() {
    let mut s = Session::default();
    let src = clicks(&mut s);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Bass"));
    let (a, b) = (s.new_clip_id(), s.new_clip_id());
    let mut cs = vec![Clip::audio(a, "A", src, 0, 0, LEN / 2), Clip::audio(b, "B", src, LEN / 2, LEN / 2, LEN / 2)];
    cs[1].edit_locked = true;
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips = cs;
    let mut e = Engine::new(s);
    e.execute("edit.select", &json!({"tracks": [t.0], "start": 48_000, "end": 48_000})).unwrap();
    let v = e.execute("edit.separate", &json!({"tracks": [t.0], "start": 24_000, "end": 60_000})).unwrap();
    assert_eq!(v["kept_locked"], json!(true));
    let starts: Vec<i64> = clips(&e, t).iter().map(|c| c.start).collect();
    assert_eq!(starts, vec![0, 24_000, LEN / 2], "the clips are out of time order: {starts:?}");
}
