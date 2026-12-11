//! Poly aftertouch and the other controller data through the note edits (#676).

use super::*;
use transit_midi::{CtrlEvent, CtrlKind};
use transit_model::{ChannelFormat, TrackKind};

fn poly(tick: i64, key: u8, value: i32) -> CtrlEvent {
    CtrlEvent { tick, channel: 0, kind: CtrlKind::PolyPressure(key), value }
}

/// Notes 60 (0..480), 64 (0..480) and 60 again (960..1440, a second note on the same key), with
/// aftertouch on each, one event no note owns (key 72) and one after note 60's first span.
fn fixture() -> (Engine, u64) {
    let mut e = Engine::default();
    let track = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let clip = e.execute("midi.new_clip", &json!({"track": track.0})).unwrap()["clip"].as_u64().unwrap();
    for (pitch, start) in [(60, 0), (64, 0), (60, 960)] {
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": 480})).unwrap();
    }
    let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
    seq.ctrls = vec![poly(100, 60, 10), poly(100, 64, 20), poly(200, 72, 50), poly(700, 60, 30), poly(1000, 60, 40)];
    (e, clip)
}

fn keys(e: &mut Engine, clip: u64) -> Vec<(i64, CtrlKind)> {
    seq_mut(e, ClipId(clip), "test").unwrap().ctrls.iter().map(|c| (c.tick, c.kind)).collect()
}

#[test]
fn event_transpose_moves_poly_pressure_with_its_notes_and_leaves_the_orphans() {
    let (mut e, clip) = fixture();
    e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
    e.execute("event.transpose", &json!({"semitones": 2})).unwrap();
    assert_eq!(
        keys(&mut e, clip),
        vec![
            (100, CtrlKind::PolyPressure(62)),
            (100, CtrlKind::PolyPressure(66)),
            (200, CtrlKind::PolyPressure(72)),
            // After the first note ended: no owner until the second note starts, so it stays.
            (700, CtrlKind::PolyPressure(60)),
            (1000, CtrlKind::PolyPressure(62)),
        ]
    );
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(keys(&mut e, clip).iter().all(|(_, k)| matches!(k, CtrlKind::PolyPressure(60 | 64 | 72))));
}

#[test]
fn event_transpose_clamps_pressure_at_the_edge_like_its_note() {
    let (mut e, clip) = fixture();
    e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
    e.execute("event.transpose", &json!({"semitones": 100})).unwrap();
    // 64 + 100 and 60 + 100 both clamp to 127, for the notes and for the pressure alike.
    assert_eq!(keys(&mut e, clip)[1], (100, CtrlKind::PolyPressure(127)));
    assert_eq!(keys(&mut e, clip)[0], (100, CtrlKind::PolyPressure(127)));
}

#[test]
fn transposing_some_notes_moves_only_the_pressure_those_notes_own() {
    let (mut e, clip) = fixture();
    // Index 0 is the note at (start 0, pitch 60); the others stay.
    e.execute("midi.notes_transpose", &json!({"clip": clip, "indices": [0], "semitones": 5})).unwrap();
    assert_eq!(
        keys(&mut e, clip),
        vec![
            (100, CtrlKind::PolyPressure(65)),
            (100, CtrlKind::PolyPressure(64)),
            (200, CtrlKind::PolyPressure(72)),
            (700, CtrlKind::PolyPressure(60)),
            (1000, CtrlKind::PolyPressure(60)),
        ]
    );
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(keys(&mut e, clip)[0], (100, CtrlKind::PolyPressure(60)));
}

#[test]
fn constrain_moves_pressure_with_the_notes_it_snaps() {
    let (mut e, clip) = fixture();
    // A scale that does not hold E (64): the note moves, and its aftertouch moves to the same key.
    e.execute("midi.notes_constrain", &json!({"clip": clip, "indices": [0, 1, 2], "root": 0, "scale": "minor"})).unwrap();
    let snapped = seq_mut(&mut e, ClipId(clip), "test").unwrap().notes.iter().find(|n| n.start == 0 && n.pitch != 60).unwrap().pitch;
    assert_ne!(snapped, 64);
    assert_eq!(keys(&mut e, clip)[1], (100, CtrlKind::PolyPressure(snapped)));
    assert_eq!(keys(&mut e, clip)[0], (100, CtrlKind::PolyPressure(60)));
}
