//! A range edit that keeps an edit-locked clip on a track whose free clips it splits, heals or
//! trims (`locks::sparing`'s second run) leaves the track's clips in time order: the kept clip
//! goes back where its start places it among the edited clips, not at its old index (#848).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::Engine;
use serde_json::json;
use transit_audio_io::{AudioBuffer, FileFormat};
use transit_model::{ChannelFormat, Clip, Session, TrackId, TrackKind};

const LEN: i64 = 96_000;

/// One track "Gtr" holding `clips` (name, start, length, edit-locked), each cut from one
/// recording at its own start, so touching pieces heal.
fn track(clips: &[(&str, i64, i64, bool)]) -> (Engine, TrackId) {
    let mut s = Session::default();
    let src = crate::io::add_source(
        &mut s,
        "tone",
        AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4 * LEN as usize]] },
        None,
        FileFormat::Wav,
    );
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
    let mut cs = Vec::new();
    for &(name, start, len, locked) in clips {
        let mut c = Clip::audio(s.new_clip_id(), name, src, start, start, len);
        c.edit_locked = locked;
        cs.push(c);
    }
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips = cs;
    let mut e = Engine::new(s);
    e.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
    (e, t)
}

/// The track's clips in playlist order, as (name, start, end, edit-locked).
fn layout(e: &Engine, t: TrackId) -> Vec<(String, i64, i64, bool)> {
    e.session().track(t).unwrap().clips().iter().map(|c| (c.name.clone(), c.start, c.end(), c.edit_locked)).collect()
}

fn row(name: &str, start: i64, end: i64, locked: bool) -> (String, i64, i64, bool) {
    (name.to_string(), start, end, locked)
}

/// The random-edit case: a Separate over a range that splits a free clip before an edit-locked
/// one and would split the edit-locked one too. The free clip is separated, the edit-locked clip
/// is kept whole with the notice, and the track's clips stay in time order.
#[test]
fn a_separate_that_keeps_an_edit_locked_clip_leaves_the_clips_in_time_order() {
    let (mut e, t) = track(&[("F", 0, LEN, false), ("L", LEN, LEN, true)]);
    let v = e.execute("edit.separate", &json!({"tracks": [t.0], "start": LEN / 2, "end": LEN + LEN / 2})).unwrap();
    assert_eq!(v["notice"], json!("Kept 1 edit-locked clip on Gtr: unlock it to separate it"), "{v}");
    let got = layout(&e, t);
    assert_eq!(got[0], row("F", 0, LEN / 2, false));
    assert_eq!((got[1].1, got[1].2, got[1].3), (LEN / 2, LEN, false), "the free clip's right piece: {got:?}");
    assert_eq!(got[2], row("L", LEN, 2 * LEN, true));
    assert_eq!(got.len(), 3, "{got:?}");
}

/// A Heal that joins two free pieces before two edit-locked pieces (a gap between) keeps the edit-locked pair
/// apart, and in its order, after the healed clip.
#[test]
fn a_heal_that_keeps_edit_locked_pieces_leaves_the_clips_in_time_order() {
    let h = LEN / 2;
    let (mut e, t) = track(&[("A1", 0, h, false), ("A2", h, h, false), ("L1", 2 * LEN, h, true), ("L2", 2 * LEN + h, h, true)]);
    let v = e.execute("edit.heal", &json!({"tracks": [t.0], "start": 0, "end": 3 * LEN})).unwrap();
    assert_eq!(v["notice"], json!("Kept 2 edit-locked clips on Gtr: unlock them to heal them"), "{v}");
    assert_eq!(layout(&e, t), vec![row("A1", 0, LEN, false), row("L1", 2 * LEN, 2 * LEN + h, true), row("L2", 2 * LEN + h, 3 * LEN, true)]);
}

/// A Trim to Selection that moves a free clip's start past an edit-locked clip it covers keeps
/// the edit-locked clip whole, and the trimmed clip now sorts after it.
#[test]
fn a_trim_that_keeps_an_edit_locked_clip_leaves_the_clips_in_time_order() {
    let (mut e, t) = track(&[("F", 0, LEN, false), ("L", LEN / 2, LEN / 2, true)]);
    let v = e.execute("edit.trim_to_selection", &json!({"tracks": [t.0], "start": 3 * LEN / 4, "end": LEN})).unwrap();
    assert_eq!(v["notice"], json!("Kept 1 edit-locked clip on Gtr: unlock it to trim it"), "{v}");
    assert_eq!(layout(&e, t), vec![row("L", LEN / 2, LEN, true), row("F", 3 * LEN / 4, LEN, false)]);
}
