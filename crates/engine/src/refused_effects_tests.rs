//! A refused command leaves what it touched outside the document as it was (#819): the clipboard
//! a Cut would have filled. A frozen track is the refusal here: it comes from the checks after the
//! command ran, so the command has already done its work by then. (A staged import:
//! tests/async_import.rs.)

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Engine, EngineError};
use serde_json::json;
use transit_model::{ChannelFormat, Clip, ClipId, Frozen, Session, SourceId, TrackId, TrackKind};

/// Track "Gtr": A [0, 1000) at -6 dB, B [2000, 3000), C [4000, 5000); the clipboard holds a copy of
/// B; the track is frozen.
fn frozen_with_a_clipboard() -> (Engine, TrackId, [ClipId; 3]) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
    let ids = [s.new_clip_id(), s.new_clip_id(), s.new_clip_id()];
    let mut a = Clip::audio(ids[0], "A", SourceId(1), 0, 0, 1000);
    a.gain_db = -6.0;
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips =
        vec![a, Clip::audio(ids[1], "B", SourceId(1), 0, 2000, 1000), Clip::audio(ids[2], "C", SourceId(1), 0, 4000, 1000)];
    let mut e = Engine::new(s);
    e.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
    e.execute("edit.copy", &json!({"tracks": [t.0], "start": 2000, "end": 3000})).unwrap();
    e.session_mut().track_mut(t).unwrap().freeze = Some(Frozen { source: SourceId(999), start: 0, length: 10, hash: 0, revision: 0, latency: 0 });
    (e, t, ids)
}

#[test]
#[ignore = "#819: a refused Cut replaces the clipboard"]
fn a_refused_cut_leaves_the_clipboard_as_it_was() {
    for named in [false, true] {
        let (mut e, t, [a, ..]) = frozen_with_a_clipboard();
        let held = e.clipboard.clone();
        assert_eq!(held.tracks.iter().flatten().count(), 1, "the clipboard holds the copy of B");
        let mut p = json!({"tracks": [t.0], "start": 0, "end": 1000});
        if named {
            p["clips"] = json!([a.0]);
        }
        assert_eq!(e.execute("edit.cut", &p), Err(EngineError::TrackFrozen), "{p}");
        assert!(e.clipboard == held, "{p}: the clipboard changed: {:?}", e.clipboard.tracks);
    }
}

#[test]
#[ignore = "#819: a refused Cut replaces the clipboard"]
fn a_refused_cut_of_clip_gain_leaves_the_clipboard_as_it_was() {
    let (mut e, t, [a, ..]) = frozen_with_a_clipboard();
    let held = e.clipboard.clone();
    let p = json!({"tracks": [t.0], "clips": [a.0], "start": 0, "end": 1000});
    assert_eq!(e.execute("edit.cut_clip_gain", &p), Err(EngineError::TrackFrozen));
    assert!(e.clipboard == held, "the clipboard changed: {:?}", e.clipboard.clip_gain);
}
