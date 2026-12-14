//! A placement refused by a locked clip (#819) is refused before anything renders: a bounce onto
//! a destination track and a generated clip check the destination first.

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
