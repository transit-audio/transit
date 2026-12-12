//! Poly aftertouch and the other controller data through the note edits (#676).

use super::*;
use transit_midi::{CtrlEvent, CtrlKind};
use transit_model::{ChannelFormat, TrackKind};

fn poly(tick: i64, key: u8, value: i32) -> CtrlEvent {
    CtrlEvent { tick, channel: 0, kind: CtrlKind::PolyPressure(key), value }
}

fn chan(tick: i64, kind: CtrlKind, value: i32) -> CtrlEvent {
    CtrlEvent { tick, channel: 0, kind, value }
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
    let before = seq_mut(&mut e, ClipId(clip), "test").unwrap().clone();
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
    assert_eq!(*seq_mut(&mut e, ClipId(clip), "test").unwrap(), before, "undo restores the whole sequence");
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

fn split_fixture() -> (Engine, u64) {
    let (mut e, clip) = fixture();
    let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
    seq.ctrls.push(chan(0, CtrlKind::Program, 5));
    seq.ctrls.push(chan(50, CtrlKind::PitchBend, 4000));
    seq.ctrls.push(chan(60, CtrlKind::ChannelPressure, 70));
    seq.ctrls.push(chan(70, CtrlKind::Cc(64), 127));
    (e, clip)
}

#[test]
fn select_split_copies_channel_wide_controllers_and_moves_poly_pressure() {
    let (mut e, clip) = split_fixture();
    e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
    e.execute("event.select_split_notes", &json!({"pitch_from": 64, "pitch_to": 127, "action": "split"})).unwrap();
    let new_clip = e.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.id.0 != clip).unwrap().clone();
    let ClipContent::Midi { sequence: moved } = &new_clip.content else { panic!() };
    let is_chan = |c: &&CtrlEvent| !matches!(c.kind, CtrlKind::PolyPressure(_));
    assert_eq!(moved.ctrls.iter().filter(is_chan).count(), 4, "{:?}", moved.ctrls);
    let mut got: Vec<_> = moved.ctrls.iter().filter_map(|c| matches!(c.kind, CtrlKind::PolyPressure(_)).then_some((c.tick, c.kind))).collect();
    got.sort_by_key(|(t, _)| *t);
    // Keys 64 and 72 moved with the notes; key 72 had no note, but its pitch is in the range.
    assert_eq!(got, vec![(100, CtrlKind::PolyPressure(64)), (200, CtrlKind::PolyPressure(72))]);
    let source = seq_mut(&mut e, ClipId(clip), "test").unwrap().ctrls.clone();
    assert_eq!(source.iter().filter(is_chan).count(), 4, "channel-wide data stays in the source");
    assert!(source.iter().all(|c| !matches!(c.kind, CtrlKind::PolyPressure(64 | 72))));
    assert_eq!(source.iter().filter(|c| matches!(c.kind, CtrlKind::PolyPressure(60))).count(), 3);
}

#[test]
fn select_split_undo_restores_both_clips_exactly() {
    let (mut e, clip) = split_fixture();
    let before = seq_mut(&mut e, ClipId(clip), "test").unwrap().clone();
    e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
    e.execute("event.select_split_notes", &json!({"pitch_from": 64, "pitch_to": 127, "action": "split"})).unwrap();
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(*seq_mut(&mut e, ClipId(clip), "test").unwrap(), before);
    assert_eq!(e.session().tracks.iter().flat_map(|t| t.clips()).count(), 1);
}

// ---- every other pitch-changing command goes through `ops::edit_notes` (#676 review A1) --------

/// `(tick, key)` of each poly aftertouch event, in order.
fn pressure(e: &mut Engine, clip: u64) -> Vec<(i64, u8)> {
    keys(e, clip).into_iter().filter_map(|(t, k)| if let CtrlKind::PolyPressure(key) = k { Some((t, key)) } else { None }).collect()
}

/// The piano roll's drag up or down and its arrow keys (`midi.notes_move` with `semitones`).
/// Fails before: the notes moved, the pressure stayed on 60 and 64.
/// Negative control: in `notes_move`, edit `seq.notes` directly instead of through `edit_notes`.
#[test]
fn moving_notes_up_moves_their_pressure_and_undo_restores_it() {
    let (mut e, clip) = fixture();
    let before = seq_mut(&mut e, ClipId(clip), "test").unwrap().clone();
    e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1], "semitones": 3, "ticks": 0})).unwrap();
    assert_eq!(pressure(&mut e, clip), vec![(100, 63), (100, 67), (200, 72), (700, 60), (1000, 60)]);
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(*seq_mut(&mut e, ClipId(clip), "test").unwrap(), before);
}

/// Scale-mode moves, Ctrl+Up/Down with Scale mode on included (`midi.notes_move` with `pitches`).
/// Fails before: the pressure stayed. Negative control: in `notes_move_to`, write the notes
/// directly instead of through `edit_notes`.
#[test]
fn a_scale_move_to_new_pitches_moves_their_pressure() {
    let (mut e, clip) = fixture();
    e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 2], "pitches": [62, 59]})).unwrap();
    assert_eq!(pressure(&mut e, clip), vec![(100, 62), (100, 64), (200, 72), (700, 60), (1000, 59)]);
}

/// A note edit with a pitch (the piano roll's note inspector and its pitch field).
/// Fails before: the pressure stayed. Negative control: in `note_edit`, write the note directly.
#[test]
fn editing_a_notes_pitch_moves_its_pressure() {
    let (mut e, clip) = fixture();
    e.execute("midi.note_edit", &json!({"clip": clip, "index": 1, "pitch": 70})).unwrap();
    assert_eq!(pressure(&mut e, clip), vec![(100, 60), (100, 70), (200, 72), (700, 60), (1000, 60)]);
    // A note edit without a pitch moves no pressure.
    e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "velocity": 3})).unwrap();
    assert_eq!(pressure(&mut e, clip), vec![(100, 60), (100, 70), (200, 72), (700, 60), (1000, 60)]);
}

/// Writing the track's MIDI real-time properties bakes its Transpose into the notes: the
/// aftertouch keys go with them, as playback transposed them (crates/mix `PolyPressure` + transpose).
/// Fails before: the pressure stayed on the untransposed keys, which then sounded on keys no note
/// held. Negative control: in `write_rtp`, edit the notes directly.
#[test]
fn writing_the_tracks_transpose_into_the_notes_moves_their_pressure() {
    let (mut e, clip) = fixture();
    let track = e.session().find_clip(ClipId(clip)).unwrap().0;
    e.session_mut().edit.values.insert(crate::cmd::more_util::track_key("rtp", track, "transpose"), -12.0);
    e.execute("track.write_midi_rtp", &json!({"tracks": [track.0]})).unwrap();
    assert_eq!(pressure(&mut e, clip), vec![(100, 48), (100, 52), (200, 72), (700, 60), (1000, 48)]);
}

/// Writing the track's Delay into the clip moves every controller event with the notes, as
/// playback delayed them (crates/mix: notes and the controller walk both add the delay): pitch bend,
/// sustain and other CC, channel pressure, program changes and poly aftertouch. Fails before: the
/// notes moved and the channel data stayed, so after the bake sustain and bends sounded early.
/// Negative control: drop the `sequence.retime(..)` call in `write_rtp` (and put the start shift back
/// on the notes).
#[test]
fn writing_the_tracks_delay_moves_every_controller_with_the_notes() {
    let (mut e, clip) = fixture();
    let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
    seq.ctrls = vec![
        chan(0, CtrlKind::Program, 5),
        chan(50, CtrlKind::PitchBend, 4000),
        chan(60, CtrlKind::ChannelPressure, 70),
        chan(70, CtrlKind::Cc(64), 127),
        poly(100, 60, 10),
    ];
    let notes_before: Vec<i64> = seq.notes.iter().map(|n| n.start).collect();
    let track = e.session().find_clip(ClipId(clip)).unwrap().0;
    e.session_mut().edit.values.insert(crate::cmd::more_util::track_key("rtp", track, "delay"), 120.0);
    e.execute("track.write_midi_rtp", &json!({"tracks": [track.0]})).unwrap();
    let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
    assert_eq!(seq.notes.iter().map(|n| n.start).collect::<Vec<_>>(), notes_before.iter().map(|s| s + 120).collect::<Vec<_>>());
    assert_eq!(
        seq.ctrls.iter().map(|c| (c.tick, c.kind)).collect::<Vec<_>>(),
        vec![
            (120, CtrlKind::Program),
            (170, CtrlKind::PitchBend),
            (180, CtrlKind::ChannelPressure),
            (190, CtrlKind::Cc(64)),
            (220, CtrlKind::PolyPressure(60)),
        ]
    );
}

/// A negative Delay bakes earlier, with playback's clamp: controller events (the clip does not
/// loop) stop at tick 0, notes move by the delay unless the clip's left edge hides them, where they
/// stop at 0 too (as `played_note` plays them).
/// Negative control: drop the `sequence.retime(..)` call in `write_rtp` (the controllers stay).
#[test]
fn writing_a_negative_delay_moves_controllers_earlier_with_playbacks_clamp() {
    let (mut e, clip) = fixture();
    let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
    seq.ctrls = vec![chan(0, CtrlKind::Program, 5), chan(50, CtrlKind::PitchBend, 4000), chan(70, CtrlKind::Cc(64), 127), poly(100, 60, 10)];
    let notes_before: Vec<i64> = seq.notes.iter().map(|n| n.start).collect();
    let (track, hides) = {
        let (t, c) = e.session().find_clip(ClipId(clip)).unwrap();
        (t, transit_mix::left_edge_hides(c))
    };
    e.session_mut().edit.values.insert(crate::cmd::more_util::track_key("rtp", track, "delay"), -60.0);
    e.execute("track.write_midi_rtp", &json!({"tracks": [track.0]})).unwrap();
    let seq = seq_mut(&mut e, ClipId(clip), "test").unwrap();
    let want: Vec<i64> = notes_before.iter().map(|s| if hides { (s - 60).max(0) } else { s - 60 }).collect();
    assert_eq!(seq.notes.iter().map(|n| n.start).collect::<Vec<_>>(), want);
    assert_eq!(
        seq.ctrls.iter().map(|c| (c.tick, c.kind)).collect::<Vec<_>>(),
        vec![(0, CtrlKind::Program), (0, CtrlKind::PitchBend), (10, CtrlKind::Cc(64)), (40, CtrlKind::PolyPressure(60))]
    );
}
