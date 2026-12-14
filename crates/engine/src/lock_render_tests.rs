//! A placement refused by a locked clip (#819) is refused before anything renders: a bounce onto
//! a destination track and a generated clip check the destination first, and a process in place
//! leaves an edit-locked clip out before anything renders.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Engine, EngineError};
use serde_json::json;
use transit_audio_io::{AudioBuffer, FileFormat};
use transit_model::{ChannelFormat, Clip, TrackId, TrackKind};

/// "Vox" with a second of audio, and "Print" with a time-locked clip at its start.
fn rig() -> (Engine, TrackId, TrackId) {
    let mut e = Engine::default();
    let s = e.session_mut();
    let vox = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    let print = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Print"));
    let src = crate::io::add_source(s, "tone", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 48_000]] }, None, FileFormat::Wav);
    let (a, b) = (s.new_clip_id(), s.new_clip_id());
    s.track_mut(vox).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::audio(a, "a", src, 0, 0, 48_000));
    let mut l = Clip::audio(b, "L", src, 0, 0, 1_000);
    l.time_locked = true;
    s.track_mut(print).and_then(|t| t.playlist_mut()).unwrap().clips.push(l);
    (e, vox, print)
}

const NOTICE: &str = "Print has a locked clip where this would land";

/// Process in place of an edit-locked clip alone is refused before anything renders (nothing
/// rendered); with a free clip beside it, only the free clip renders and the result says the
/// edit-locked one was kept. Its lock alone decides, so no render is needed to know it.
#[test]
#[ignore = "#819: fails until process in place leaves edit-locked clips out before rendering"]
fn a_process_in_place_leaves_edit_locked_clips_out_before_rendering() {
    let (mut e, vox, _) = rig();
    let s = e.session_mut();
    let src = s.track(vox).unwrap().clips()[0].source().unwrap();
    let f = s.new_clip_id();
    s.track_mut(vox).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::audio(f, "f", src, 0, 96_000, 48_000));
    let a = s.track(vox).unwrap().clips()[0].clone();
    s.find_clip_mut(a.id).unwrap().edit_locked = true;
    let doc = e.session().clone();
    let renders = crate::io::PRINTS.with(std::cell::Cell::get);
    let r = e.execute("audiosuite.process", &json!({"process": "invert", "clips": [a.id.0]}));
    assert_eq!(r, Err(EngineError::Refused("Vox has an edit-locked clip: unlock it to process it".into())));
    assert_eq!(crate::io::PRINTS.with(std::cell::Cell::get), renders, "nothing rendered");
    assert!(*e.session() == doc, "nothing changed");
    let v = e.execute("audiosuite.process", &json!({"process": "invert", "clips": [a.id.0, f.0]})).unwrap();
    assert_eq!(v["notice"], "Kept 1 edit-locked clip on Vox: unlock it to process it");
    assert_eq!(crate::io::PRINTS.with(std::cell::Cell::get), renders + 1, "only the free clip rendered");
    assert_eq!(e.session().find_clip(a.id).unwrap().1, &a, "the edit-locked clip is unchanged");
    assert_ne!(e.session().find_clip(f).unwrap().1.source(), Some(src), "the free clip was processed");
}

#[test]
fn a_bounce_onto_a_locked_clip_is_refused_before_anything_renders() {
    let (mut e, vox, print) = rig();
    let before = e.session().clone();
    let prints = crate::io::PRINTS.with(std::cell::Cell::get);
    let r = e.execute("track.bounce", &json!({"tracks": [vox.0], "destination": print.0}));
    assert_eq!(r, Err(EngineError::Refused(NOTICE.into())));
    assert_eq!(crate::io::PRINTS.with(std::cell::Cell::get), prints, "no print ran");
    assert!(*e.session() == before);
}

#[test]
fn a_generated_clip_over_a_locked_clip_is_refused_before_anything_is_generated() {
    let (mut e, _, print) = rig();
    let before = e.session().clone();
    let runs = crate::io::PRINTS.with(std::cell::Cell::get);
    let r = e.execute("audiosuite.process", &json!({"process": "signal_generator", "tracks": [print.0], "start": 0, "end": 2_000}));
    assert_eq!(r, Err(EngineError::Refused(NOTICE.into())));
    assert_eq!(crate::io::PRINTS.with(std::cell::Cell::get), runs, "nothing was generated");
    assert!(*e.session() == before);
}

/// A generator over a range is not a clip edit: an edit-locked clip in the selection does not
/// turn it into a process of the selected clips.
#[test]
fn a_generator_over_a_range_ignores_edit_locked_clips_in_the_selection() {
    let (mut e, vox, print) = rig();
    let s = e.session_mut();
    let l = s.track(print).unwrap().clips()[0].id;
    let a = s.track(vox).unwrap().clips()[0].id;
    s.find_clip_mut(l).unwrap().edit_locked = true;
    s.edit.selected_clips = vec![a, l];
    e.execute("audiosuite.process", &json!({"process": "signal_generator", "tracks": [vox.0], "start": 100_000, "end": 102_000})).unwrap();
    let starts: Vec<i64> = e.session().track(vox).unwrap().clips().iter().map(|c| c.start).collect();
    assert_eq!(starts, vec![0, 100_000], "the generated clip lands in the range; the selected clip is untouched");
}
