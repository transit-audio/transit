//! Audio clips in the pre-count zone (ADR 0052 decision 18.1, slice 8): an audio clip's start trim
//! reaches its file start, into the zone too, and stops at an earlier clip's end; moves, pastes and
//! copies of audio stop at the session start, as MIDI's do, and never grow the zone;
//! `clip.place_source` keeps its floor at bar 1. Every edit goes through the real command.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::Engine;
use crate::edit::start_trim_floor;
use serde_json::{Value, json};
use transit_midi::Sequence;
use transit_model::{ChannelFormat, Clip, ClipId, EditMode, Session, Source, SourceId, TrackId, TrackKind};
use transit_time::Samples;

/// One bar of 4/4 at 120 BPM and 48 kHz.
const BAR: Samples = 96_000;
/// Far enough left that only a floor or a bound stops a trim back.
const FAR: Samples = -10 * BAR;

fn run(e: &mut Engine, id: &str, p: Value) -> Value {
    e.execute_with_mode(id, &p, EditMode::Slip).unwrap_or_else(|err| panic!("{id} {p}: {err}"))
}

/// A ten-second mono file at the session rate (its audio is not read here).
fn source() -> Source {
    Source {
        id: SourceId(7),
        name: "take".into(),
        path: "take.wav".into(),
        channels: 1,
        frames: 480_000,
        sample_rate: 48_000,
        format: transit_audio_io::FileFormat::Wav,
        time_reference: 0,
        unsaved: false,
        disk: false,
    }
}

/// A session with the file of [`source`] and one audio track.
fn session() -> (Session, TrackId) {
    let mut s = Session::default();
    s.sources.push(source());
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    (s, t)
}

/// An audio clip of the file on `t`: `offset` frames in, at `start`, `length` long.
fn audio(s: &mut Session, t: TrackId, offset: Samples, start: Samples, length: Samples) -> ClipId {
    let id = s.new_clip_id();
    assert!(crate::edit::place_clip(s, t, Clip::audio(id, "take", SourceId(7), offset, start, length)));
    id
}

/// A MIDI track with an empty clip at `start`, which sets the session start when before bar 1.
fn midi(s: &mut Session, start: Samples, length: Samples) -> ClipId {
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let id = s.new_clip_id();
    assert!(crate::edit::place_clip(s, t, Clip::midi(id, "m", start, length, Sequence::default())));
    id
}

fn clip(e: &Engine, id: ClipId) -> &Clip {
    e.session().find_clip(id).expect("clip").1
}

fn trim(e: &mut Engine, id: ClipId, start: Samples) {
    run(e, "edit.trim_clip", json!({"clip": id.0, "start": start}));
}

// ---- the start trim reaches the file start ------------------------------------------------------

/// The slice's gate: a take cut at bar 1 a quarter second into its file (what `from_bar_one` made
/// of a take latched at -24,000) reveals that quarter second before bar 1.
#[test]
fn an_audio_clip_at_bar_1_with_offset_24000_floors_at_minus_24000_and_trims_there_and_back() {
    let (mut s, t) = session();
    let id = audio(&mut s, t, 24_000, 0, BAR);
    let mut e = Engine::new(s);
    let original = clip(&e, id).clone();
    assert_eq!(start_trim_floor(e.session(), &original), -24_000, "the file start, before bar 1");
    trim(&mut e, id, FAR);
    let c = clip(&e, id);
    assert_eq!((c.start, c.source_offset(), c.length), (-24_000, 0, BAR + 24_000), "revealed to the file start");
    assert_eq!(e.session().start(), -24_000, "the trim grew the zone");
    assert!(e.session().needs().contains(&"audio_pre_count"));
    trim(&mut e, id, 0);
    let c = clip(&e, id);
    assert_eq!((c.start, c.source_offset(), c.length), (original.start, original.source_offset(), original.length));
    assert_eq!(c, &original);
    assert_eq!(e.session().start(), 0, "the zone is gone again");
    assert!(!e.session().needs().contains(&"audio_pre_count"));
}

/// With a zone already present the floor is still the material, not the zone's old start
/// (ADR 0052 decision 18.1: the earlier of the two, then bounded by the file).
#[test]
fn with_a_zone_the_floor_is_the_earlier_of_the_session_start_and_the_file_start() {
    let (mut s, t) = session();
    midi(&mut s, -BAR / 8, 1_000);
    let deep = audio(&mut s, t, 24_000, 0, BAR / 2);
    let mut e = Engine::new(s);
    assert_eq!(start_trim_floor(e.session(), clip(&e, deep)), -24_000, "the file reaches past the zone's start of -12,000");
    trim(&mut e, deep, FAR);
    assert_eq!(clip(&e, deep).start, -24_000);
    assert_eq!(e.session().start(), -24_000);
    // A clip whose file starts after the zone's start: the floor is the zone, the file bounds it.
    let (mut s, t) = session();
    midi(&mut s, -BAR, 1_000);
    let shallow = audio(&mut s, t, 6_000, 0, BAR / 2);
    let mut e = Engine::new(s);
    assert_eq!(start_trim_floor(e.session(), clip(&e, shallow)), -BAR);
    trim(&mut e, shallow, FAR);
    let c = clip(&e, shallow);
    assert_eq!((c.start, c.source_offset()), (-6_000, 0), "the file start bounds the trim");
}

/// An ordinary clip whose file starts after bar 1, in a session without a zone, trims exactly as
/// before: its file start bounds it. (A clip whose file starts before bar 1 now reaches the file
/// start, into the zone: the first test.)
#[test]
fn a_trim_of_a_clip_after_bar_1_is_bounded_by_its_file_as_before() {
    let (mut s, t) = session();
    let later = audio(&mut s, t, 24_000, 2 * BAR, BAR);
    let mut e = Engine::new(s);
    trim(&mut e, later, FAR);
    let c = clip(&e, later);
    assert_eq!((c.start, c.source_offset()), (2 * BAR - 24_000, 0));
    assert_eq!(e.session().start(), 0);
}

#[test]
fn the_trim_back_stops_at_an_earlier_clips_end() {
    let (mut s, t) = session();
    let earlier = audio(&mut s, t, 0, -BAR, BAR / 2);
    let id = audio(&mut s, t, BAR, 0, BAR);
    let mut e = Engine::new(s);
    trim(&mut e, id, FAR);
    let c = clip(&e, id);
    assert_eq!((c.start, c.source_offset()), (-BAR / 2, BAR / 2), "stopped at the zone clip's end, half a bar before bar 1");
    assert_eq!(clip(&e, earlier).end(), -BAR / 2, "the earlier clip is untouched");
}

// ---- moves, copies and placement -------------------------------------------------------------

#[test]
fn a_zone_audio_clip_moved_by_less_than_its_distance_to_bar_1_stays_in_the_zone() {
    let (mut s, t) = session();
    let id = audio(&mut s, t, 0, -BAR, BAR / 4);
    let mut e = Engine::new(s);
    run(&mut e, "edit.move_clips", json!({"clips": [id.0], "by": BAR / 2}));
    assert_eq!(clip(&e, id).start, -BAR / 2, "not lifted to bar 1");
    assert_eq!(clip(&e, id).source_offset(), 0);
    assert_eq!(e.session().start(), -BAR / 2, "the zone shrinks with its clip");
}

#[test]
fn an_audio_move_earlier_stops_at_the_session_start_and_never_grows_the_zone() {
    let (mut s, t) = session();
    let id = audio(&mut s, t, 0, BAR, BAR / 4);
    midi(&mut s, -BAR / 2, 1_000);
    let mut e = Engine::new(s);
    run(&mut e, "edit.move_clips", json!({"clips": [id.0], "by": -3 * BAR}));
    assert_eq!(clip(&e, id).start, -BAR / 2);
    assert_eq!(e.session().start(), -BAR / 2);
    // Without a zone, bar 1, as before.
    let (mut s, t) = session();
    let id = audio(&mut s, t, 0, BAR, BAR / 4);
    let mut e = Engine::new(s);
    run(&mut e, "edit.move_clips", json!({"clips": [id.0], "by": -3 * BAR}));
    assert_eq!(clip(&e, id).start, 0);
}

#[test]
fn a_mixed_move_stops_when_the_first_clip_reaches_the_session_start() {
    let (mut s, t) = session();
    midi(&mut s, -BAR, BAR / 4);
    let m = midi(&mut s, 10_000, 5_000);
    let a = audio(&mut s, t, 0, 30_000, 5_000);
    let mut e = Engine::new(s);
    run(&mut e, "edit.move_clips", json!({"clips": [m.0, a.0], "by": -50_000}));
    assert_eq!((clip(&e, m).start, clip(&e, a).start), (-40_000, -20_000), "the audio clip moves into the zone");
    run(&mut e, "edit.undo", json!({}));
    run(&mut e, "edit.move_clips", json!({"clips": [m.0, a.0], "by": -3 * BAR}));
    assert_eq!((clip(&e, m).start, clip(&e, a).start), (-BAR, -BAR + 20_000), "stopped together, spacing kept");
}

#[test]
fn a_copy_of_an_audio_clip_stops_at_the_session_start() {
    let (mut s, t) = session();
    midi(&mut s, -BAR / 2, 1_000);
    let id = audio(&mut s, t, 0, 20_000, 1_000);
    let mut e = Engine::new(s);
    let out = run(&mut e, "edit.copy_clips", json!({"clips": [id.0], "by": -BAR}));
    assert_eq!(out["by"], -BAR / 2 - 20_000, "stopped at the session start, not at bar 1");
    let copy = ClipId(out["clips"][0].as_u64().unwrap());
    assert_eq!(clip(&e, copy).start, -BAR / 2);
    assert_eq!(e.session().start(), -BAR / 2, "a copy never grows the zone");
}

#[test]
fn place_source_at_a_negative_position_still_lands_at_bar_1() {
    let (mut s, t) = session();
    midi(&mut s, -BAR, 1_000);
    let mut e = Engine::new(s);
    let out = run(&mut e, "clip.place_source", json!({"source": 7, "track": t.0, "at": -BAR / 2}));
    let id = ClipId(out["clip"].as_u64().unwrap());
    assert_eq!(clip(&e, id).start, 0, "placing a file keeps its floor at bar 1 (ADR 0052 decision 18.1)");
}
