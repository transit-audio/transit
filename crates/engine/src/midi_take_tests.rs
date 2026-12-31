//! The MIDI take builder's own unit tests (moved out of `midi_take.rs` as a pure move for the
//! file-size budget).
#![allow(clippy::unwrap_used)]
use super::*;
use serde_json::json;
use transit_time::TICKS_PER_QUARTER;

const T: TrackId = TrackId(1);

// The default session: 120 bpm, 4/4, 48 kHz, so a quarter note is 24,000 samples and
// 960 ticks.
fn ev(offset: Samples, msg: Msg) -> RecEvent {
    RecEvent { track: T, channel: 0, offset, tempo_shift: 0, msg }
}
fn on(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, Msg::NoteOn { pitch, velocity: 90 })
}
fn off(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, Msg::NoteOff { pitch, velocity: 0 })
}
fn tempo() -> (TempoMap, SampleRate) {
    let s = transit_model::Session::default();
    (s.tempo.clone(), s.sample_rate)
}
fn cut(start: Samples, stop: Samples) -> Cut {
    Cut { start, pass: None, punch: None, stop, count_in: Some(0) }
}
/// A pass latched at `start` after a count-in of `n` samples.
fn cut_in(start: Samples, stop: Samples, n: Samples) -> Cut {
    Cut { count_in: Some(n), ..cut(start, stop) }
}

#[test]
fn notes_pair_and_convert_to_ticks_from_the_latch() {
    let (tempo, sr) = tempo();
    let events = [on(0, 60), off(24_000, 60), on(24_000, 64), off(60_000, 64)];
    let built = build(&tempo, sr, &events, &cut(96_000, 96_000));
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(96_000, 192_000));
    let q = TICKS_PER_QUARTER;
    let notes: Vec<_> = built[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length, n.velocity, n.release_velocity)).collect();
    assert_eq!(notes, vec![(60, 0, q, 90, 64), (64, q, q * 3 / 2, 90, 64)]);
}

#[test]
fn a_note_held_at_stop_ends_at_the_stop_sample_and_a_stray_release_is_ignored() {
    let (tempo, sr) = tempo();
    let events = [off(100, 50), on(48_000, 60)];
    let built = build(&tempo, sr, &events, &cut(0, 72_000));
    let n = built[0].sequence.notes[0];
    assert_eq!((n.start, n.length), (TICKS_PER_QUARTER * 2, TICKS_PER_QUARTER));
    assert_eq!(built[0].sequence.notes.len(), 1);
}

/// A release and a note-on of the same key at one offset keep their captured order (the sort is
/// stable): the release closes only what was held before it, and the new note runs to its own
/// release, whether the release had a note-on in the take or not.
#[test]
fn a_release_then_a_note_on_at_one_offset_leaves_the_new_note_whole() {
    let (tempo, sr) = tempo();
    let q = TICKS_PER_QUARTER;
    for (events, expected) in [
        (vec![off(12_000, 60), on(12_000, 60), off(36_000, 60)], vec![(60, q / 2, q)]),
        (vec![on(0, 60), off(12_000, 60), on(12_000, 60), off(36_000, 60)], vec![(60, 0, q / 2), (60, q / 2, q)]),
    ] {
        let built = build(&tempo, sr, &events, &cut(0, 48_000));
        let notes: Vec<_> = built.iter().flat_map(|b| b.sequence.notes.iter().map(|n| (n.pitch, n.start, n.length))).collect();
        assert_eq!(notes, expected, "{events:?}");
    }
}

/// Two tracks recording the same keyboard, each given the release of a key pressed before the
/// take (no note-on of it in the take) and then the same key played: on each track the stray
/// release is ignored, makes no note, and does not close the note played after it.
#[test]
fn a_stray_release_is_ignored_per_track_and_never_closes_a_later_note() {
    let (tempo, sr) = tempo();
    let u = TrackId(2);
    let mut events = Vec::new();
    for track in [T, u] {
        for e in [off(0, 60), on(12_000, 60), off(36_000, 60), off(40_000, 62)] {
            events.push(RecEvent { track, ..e });
        }
    }
    events.sort_by_key(|e| e.offset);
    let built = build(&tempo, sr, &events, &cut(0, 48_000));
    let notes = |t: TrackId| -> Vec<(u8, i64, i64)> {
        built.iter().filter(|b| b.track == t).flat_map(|b| b.sequence.notes.iter().map(|n| (n.pitch, n.start, n.length))).collect()
    };
    let q = TICKS_PER_QUARTER;
    for t in [T, u] {
        assert_eq!(notes(t), vec![(60, q / 2, q)], "{t:?}: the played note whole, nothing of the stray releases");
    }
}

#[test]
fn controllers_are_kept_with_or_without_notes_and_nothing_played_makes_nothing() {
    let (tempo, sr) = tempo();
    let events = [
        ev(0, Msg::Cc { cc: 64, value: 127 }),
        on(12_000, 60),
        ev(18_000, Msg::PitchBend { value: 8192 + 100 }),
        ev(20_000, Msg::Cc { cc: 123, value: 0 }),
        off(24_000, 60),
        ev(24_000, Msg::Cc { cc: 64, value: 0 }),
    ];
    let built = build(&tempo, sr, &events, &cut(0, 48_000));
    let kinds: Vec<_> = built[0].sequence.ctrls.iter().map(|c| (c.tick, c.kind, c.value)).collect();
    assert_eq!(
        kinds,
        vec![(0, CtrlKind::Cc(64), 127), (TICKS_PER_QUARTER * 3 / 4, CtrlKind::PitchBend, 100), (TICKS_PER_QUARTER, CtrlKind::Cc(64), 0)]
    );
    let pedal = build(&tempo, sr, &[ev(0, Msg::Cc { cc: 64, value: 127 })], &cut(0, 48_000));
    assert_eq!(pedal.len(), 1);
    assert!(pedal[0].sequence.notes.is_empty());
    assert_eq!(pedal[0].sequence.ctrls, vec![CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Cc(64), value: 127 }]);
    assert!(build(&tempo, sr, &[], &cut(0, 48_000)).is_empty());
}

#[test]
fn loop_passes_split_by_the_loop_length_and_a_note_crossing_the_wrap_continues() {
    let (tempo, sr) = tempo();
    // Loop of two beats (48,000 samples) starting at 96,000; two passes.
    let events = [on(0, 60), off(24_000, 60), on(40_000, 62), off(60_000, 62), on(60_000, 64), off(72_000, 64)];
    let c = Cut { start: 96_000, pass: Some(48_000), punch: None, stop: 0, count_in: None };
    let built = build(&tempo, sr, &events, &c);
    assert_eq!(built.iter().map(|b| (b.pass, b.range)).collect::<Vec<_>>(), vec![(0, Range::new(96_000, 144_000)), (1, Range::new(96_000, 144_000))]);
    let first: Vec<_> = built[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
    assert_eq!(
        first,
        vec![(60, 0, TICKS_PER_QUARTER), (62, TICKS_PER_QUARTER * 40_000 / 24_000, TICKS_PER_QUARTER * 2 - TICKS_PER_QUARTER * 40_000 / 24_000)]
    );
    let second: Vec<_> = built[1].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
    assert_eq!(second, vec![(62, 0, TICKS_PER_QUARTER / 2), (64, TICKS_PER_QUARTER / 2, TICKS_PER_QUARTER / 2)]);
}

fn assert_held_note_laps(release: Samples, expected: &[(i64, i64)]) {
    let (tempo, sr) = tempo();
    let events = [ev(36_000, Msg::NoteOn { pitch: 67, velocity: 103 }), off(release, 67)];
    // Exercise both explicit loop recording and ordinary recording across transport wraps.
    for pass in [Some(48_000), None] {
        let c = Cut { start: 96_000, pass, punch: None, stop: 0, count_in: None };
        let built = build_wrapping(&tempo, sr, &events, &c, Some(Range::new(96_000, 144_000)));
        assert_eq!(built.len(), expected.len(), "pass={pass:?}, release={release}");
        for (k, (b, &(start, length))) in built.iter().zip(expected).enumerate() {
            assert_eq!((b.track, b.pass, b.range), (T, k, Range::new(96_000, 144_000)));
            assert_eq!(b.sequence.notes.len(), 1);
            let n = b.sequence.notes[0];
            assert_eq!((n.pitch, n.velocity, n.channel, n.start, n.length), (67, 103, 0, start, length));
        }
    }
}

#[test]
fn a_note_held_across_one_wrap_resumes_at_zero_in_the_next_lap() {
    let q = TICKS_PER_QUARTER;
    assert_held_note_laps(60_000, &[(q * 3 / 2, q / 2), (0, q / 2)]);
}

#[test]
fn a_note_held_across_two_wraps_resumes_in_both_following_laps() {
    let q = TICKS_PER_QUARTER;
    assert_held_note_laps(108_000, &[(q * 3 / 2, q / 2), (0, q * 2), (0, q / 2)]);
}

#[test]
fn a_note_released_exactly_at_a_loop_end_has_no_remainder() {
    let q = TICKS_PER_QUARTER;
    assert_held_note_laps(48_000, &[(q * 3 / 2, q / 2)]);
    assert_held_note_laps(96_000, &[(q * 3 / 2, q / 2), (0, q * 2)]);
}

#[test]
fn journal_recovery_resumes_a_held_note_across_two_wraps() {
    use crate::midi_journal::{Header, Latch, Record, Writer, recover};

    for pass in [Some(48_000), None] {
        let (mut e, t) = midi_engine();
        let range = Range::new(96_000, 144_000);
        e.session_mut().edit.loop_playback = true;
        e.session_mut().edit.loop_range = range;
        let latch = Latch { output_frame: 10_000, position: range.start, device_rate: 48_000, session_rate: 48_000 };
        let header = Header::new(latch, &plan(range.start, pass), Some(range), vec![t]);
        let path = transit_test_support::TestDir::file("midi-wrap", "midijournal");
        let mut writer = Writer::new(path.to_path_buf());
        let records = [
            Record {
                frame: 46_000,
                track: t,
                channel: 2,
                approximate: false,
                msg: Msg::NoteOn { pitch: 67, velocity: 103 },
                lead: 0,
                tempo_shift: 0,
                unmapped: false,
                press: false,
            },
            Record {
                frame: 118_000,
                track: t,
                channel: 2,
                approximate: false,
                msg: Msg::NoteOff { pitch: 67, velocity: 75 },
                lead: 0,
                tempo_shift: 0,
                unmapped: false,
                press: false,
            },
        ];
        writer.append(&header, &records, records.len()).unwrap();
        writer.flush().unwrap();
        let ids = recover(&mut e, &path).unwrap();
        writer.discard();
        assert_eq!(ids.len(), 3);
        let q = TICKS_PER_QUARTER;
        for (id, (start, length, release)) in ids.iter().zip([(q * 3 / 2, q / 2, 64), (0, q * 2, 64), (0, q / 2, 75)]) {
            let clip = e.session().track(t).unwrap().playlists.iter().flat_map(|p| &p.clips).find(|c| c.id == *id).unwrap();
            assert_eq!(clip.range(), range);
            let ClipContent::Midi { sequence } = &clip.content else { panic!("not MIDI") };
            assert_eq!(sequence.notes.len(), 1);
            let n = sequence.notes[0];
            assert_eq!((n.pitch, n.velocity, n.channel, n.start, n.length, n.release_velocity), (67, 103, 2, start, length, release));
        }
    }
}

#[test]
fn a_punch_keeps_only_its_range() {
    let (tempo, sr) = tempo();
    let events = [on(0, 60), off(24_000, 60), on(30_000, 62), off(40_000, 62), on(60_000, 64), off(66_000, 64)];
    let c = Cut { start: 0, pass: None, punch: Some(Range::new(24_000, 48_000)), stop: 72_000, count_in: None };
    let built = build(&tempo, sr, &events, &c);
    assert_eq!(built[0].range, Range::new(24_000, 48_000));
    assert_eq!(built[0].sequence.notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![62]);
}

fn midi_engine() -> (Engine, TrackId) {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "midi"})).unwrap();
    let t = e.session().tracks[0].id;
    (e, t)
}
fn plan(start: Samples, pass: Option<Samples>) -> Recording {
    Recording {
        start,
        pass,
        punch: None,
        rate: 48_000,
        takes: Vec::new(),
        midi_journal: None,
        midi_placed: false,
        cycle: None,
        end: None,
        count_in: None,
        pass_id: None,
        punch_in: false,
        press: None,
        latch_id: None,
        press_format: false,
        midi_expected: false,
        midi_tracks: Vec::new(),
        unplaced: None,
        followed: None,
    }
}
fn two_notes(t: TrackId) -> Vec<RecEvent> {
    let mut v = vec![on(0, 60), off(24_000, 60), on(24_000, 64), off(48_000, 64)];
    for e in &mut v {
        e.track = t;
    }
    v
}
fn notes_of(e: &Engine, id: ClipId) -> Vec<(u8, i64, i64)> {
    let clip = e.session().tracks.iter().flat_map(|t| t.playlists.iter()).flat_map(|p| p.clips.iter()).find(|c| c.id == id).unwrap();
    match &clip.content {
        ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect(),
        _ => panic!("not a MIDI clip"),
    }
}

#[test]
fn two_played_notes_become_one_clip_in_one_undo_step_that_survives_undo_redo_and_save() {
    let (mut e, t) = midi_engine();
    let undo = e.undo_history().len();
    let ids = place_midi_recording(&mut e, &plan(96_000, None), &two_notes(t), 96_000);
    assert_eq!(ids.len(), 1);
    let clip = e.session().find_clip(ids[0]).unwrap().1.clone();
    assert_eq!((clip.start, clip.length), (96_000, 96_000));
    assert!(clip.name.ends_with("_01"), "{}", clip.name);
    let q = TICKS_PER_QUARTER;
    assert_eq!(notes_of(&e, ids[0]), vec![(60, 0, q), (64, q, q)]);
    assert_eq!(e.undo_history().len(), undo + 1);
    assert_eq!(e.undo_history().last().map(String::as_str), Some("Record"));
    // Saved and loaded again, the clip is the same.
    let json = serde_json::to_string(e.session()).unwrap();
    let loaded: transit_model::Session = serde_json::from_str(&json).unwrap();
    assert_eq!(loaded.find_clip(ids[0]).unwrap().1, &clip);
    e.undo();
    assert!(e.session().track(t).unwrap().clips().is_empty(), "undo removes the clip");
    e.redo();
    assert_eq!(notes_of(&e, ids[0]).len(), 2);
}

#[test]
fn nothing_played_places_nothing_and_adds_no_undo_step() {
    let (mut e, t) = midi_engine();
    let undo = e.undo_history().len();
    assert!(place_midi_recording(&mut e, &plan(0, None), &[], 96_000).is_empty());
    let ignored_mode = [RecEvent { track: t, ..ev(0, Msg::Cc { cc: 123, value: 0 }) }];
    assert!(place_midi_recording(&mut e, &plan(0, None), &ignored_mode, 96_000).is_empty());
    assert_eq!(e.undo_history().len(), undo);
    assert!(e.session().track(t).unwrap().clips().is_empty());
}

#[test]
fn overdub_merges_into_the_clip_under_the_take_as_one_undo_step() {
    let (mut e, t) = midi_engine();
    let first = place_midi_recording(&mut e, &plan(0, None), &two_notes(t), 192_000)[0];
    let undo = e.undo_history().len();
    // Played again from the third beat, inside the same clip.
    let ids = place_midi_recording(&mut e, &plan(48_000, None), &two_notes(t), 96_000);
    assert_eq!(ids, vec![first]);
    assert_eq!(e.session().track(t).unwrap().clips().len(), 1);
    let q = TICKS_PER_QUARTER;
    assert_eq!(notes_of(&e, first), vec![(60, 0, q), (64, q, q), (60, 2 * q, q), (64, 3 * q, q)]);
    assert_eq!(e.undo_history().len(), undo + 1);
    e.undo();
    assert_eq!(notes_of(&e, first).len(), 2, "undo takes only the overdub back");
}

/// An overdub never writes into an edit-locked clip (#819, ADR 0039 S.12): the pass is not
/// placed and the reason names the lock. A time-locked clip takes the overdub.
#[test]
fn an_overdub_into_an_edit_locked_clip_is_refused_and_a_time_locked_one_takes_it() {
    for edit_lock in [false, true] {
        let (mut e, t) = midi_engine();
        let first = place_midi_recording(&mut e, &plan(0, None), &two_notes(t), 192_000)[0];
        let name = e.session().track(t).unwrap().name.clone();
        let c = e.session_mut().find_clip_mut(first).unwrap();
        (c.edit_locked, c.time_locked) = (edit_lock, !edit_lock);
        let mark = e.message_pushes();
        let ids = place_midi_recording(&mut e, &plan(48_000, None), &two_notes(t), 96_000);
        if edit_lock {
            assert!(ids.is_empty(), "not placed");
            assert_eq!(notes_of(&e, first).len(), 2, "the edit-locked clip keeps its notes");
            let said = format!("{name} has a locked clip where this pass recorded");
            assert!(e.messages_since(mark).iter().any(|m| m.contains(&said)), "{:?}", e.messages_since(mark));
        } else {
            assert_eq!(ids, vec![first]);
            assert_eq!(notes_of(&e, first).len(), 4, "a time-locked clip takes the overdub");
        }
    }
}

#[test]
fn overdub_before_and_past_the_clip_grows_it_and_keeps_the_old_notes_in_place() {
    let (mut e, t) = midi_engine();
    let first = place_midi_recording(&mut e, &plan(48_000, None), &two_notes(t), 48_000)[0];
    // From one beat before the clip, running a beat past its end.
    let ids = place_midi_recording(&mut e, &plan(24_000, None), &two_notes(t), 96_000);
    assert_eq!(ids, vec![first]);
    let clip = e.session().find_clip(first).unwrap().1.clone();
    assert_eq!((clip.start, clip.end()), (24_000, 120_000));
    let q = TICKS_PER_QUARTER;
    // The old notes sit a beat later in the grown clip; the new ones start at its start.
    assert_eq!(notes_of(&e, first), vec![(60, 0, q), (60, q, q), (64, q, q), (64, 2 * q, q)]);
}

#[test]
fn a_take_across_several_clips_keeps_them_as_the_previous_take_on_a_duplicated_playlist() {
    let (mut e, t) = midi_engine();
    let a = place_midi_recording(&mut e, &plan(0, None), &two_notes(t), 48_000)[0];
    let b = place_midi_recording(&mut e, &plan(96_000, None), &two_notes(t), 48_000)[0];
    let undo = e.undo_history().len();
    let ids = place_midi_recording(&mut e, &plan(0, None), &two_notes(t), 144_000);
    assert_eq!(ids.len(), 1);
    assert!(ids[0] != a && ids[0] != b);
    assert_eq!(e.undo_history().len(), undo + 1, "the duplicate and the placement are one step");
    let tr = e.session().track(t).unwrap();
    assert_eq!(tr.playlists.len(), 2);
    assert_eq!(tr.clips().len(), 1);
    assert_eq!(tr.playlists[0].clips.len(), 2, "the old clips stay as the previous take");
}

#[test]
fn loop_recording_makes_each_pass_a_take_on_its_own_playlist() {
    let (mut e, t) = midi_engine();
    let mut events = vec![on(0, 60), off(12_000, 60), on(48_000 + 24_000, 62), off(48_000 + 36_000, 62)];
    for ev in &mut events {
        ev.track = t;
    }
    let undo = e.undo_history().len();
    let ids = place_midi_recording(&mut e, &plan(96_000, Some(48_000)), &events, 0);
    assert_eq!(ids.len(), 2);
    let tr = e.session().track(t).unwrap();
    assert_eq!(tr.playlists.len(), 2);
    // The newest pass plays, on the playlist the track played before (#25).
    assert_eq!(tr.active_playlist, 0);
    assert_eq!(tr.playlists[0].clips[0].id, ids[1]);
    assert_eq!(tr.playlists[1].clips[0].id, ids[0]);
    assert_eq!(tr.playlists[0].clips[0].range(), Range::new(96_000, 144_000));
    assert_eq!(tr.playlists[1].clips[0].range(), Range::new(96_000, 144_000));
    assert_eq!(tr.take_stacks()[0].active(), Some(2));
    assert_eq!(e.undo_history().len(), undo + 1);
    assert_eq!(notes_of(&e, ids[0]), vec![(60, 0, TICKS_PER_QUARTER / 2)]);
    assert_eq!(notes_of(&e, ids[1]), vec![(62, TICKS_PER_QUARTER, TICKS_PER_QUARTER / 2)]);
}

fn on_track(t: TrackId, mut v: Vec<RecEvent>) -> Vec<RecEvent> {
    for e in &mut v {
        e.track = t;
    }
    v
}

/// Issue #18: Record pressed while the transport cycles. The position at Stop is back inside
/// the loop, so the stop sample is behind the events; the notes of every pass must survive.
#[test]
fn recording_across_a_transport_wrap_commits_each_pass_as_a_take_and_never_discards() {
    let (mut e, t) = midi_engine();
    e.session_mut().edit.loop_playback = true;
    e.session_mut().edit.loop_range = Range::new(96_000, 144_000);
    // Started at 120,000 (inside the loop): 24,000 samples to the loop end, then whole passes.
    let events = on_track(
        t,
        vec![
            on(0, 60),
            off(12_000, 60),
            on(24_000 + 12_000, 62),
            off(24_000 + 24_000, 62),
            on(24_000 + 48_000 + 6_000, 64),
            off(24_000 + 48_000 + 12_000, 64),
        ],
    );
    // Stop reports a position behind the events (the playhead wrapped), here 0.
    let ids = place_midi_recording(&mut e, &plan(120_000, None), &events, 0);
    assert_eq!(ids.len(), 3, "one take per pass, the partial last pass included");
    let tr = e.session().track(t).unwrap();
    assert_eq!(tr.playlists.len(), 3);
    // The last pass plays; the partial first pass and the second are the other takes (#25).
    assert_eq!(tr.playlists[0].clips[0].range(), Range::new(96_000, 144_000));
    assert_eq!(tr.playlists[1].clips[0].range(), Range::new(120_000, 144_000));
    assert_eq!(tr.playlists[2].clips[0].range(), Range::new(96_000, 144_000));
    assert_eq!(tr.playlists[0].clips[0].id, ids[2]);
    assert_eq!(notes_of(&e, ids[0]), vec![(60, 0, TICKS_PER_QUARTER / 2)]);
    assert_eq!(notes_of(&e, ids[1]), vec![(62, TICKS_PER_QUARTER / 2, TICKS_PER_QUARTER / 2)]);
    assert_eq!(notes_of(&e, ids[2]), vec![(64, TICKS_PER_QUARTER / 4, TICKS_PER_QUARTER / 4)]);
}

/// B3 (#819): the MIDI pass latched inside the loop places its second lap over the whole loop,
/// over a locked clip before the latch: settle refuses to make it play, the pass is rolled back
/// and the take kept.
#[test]
fn a_cycle_pass_latched_inside_the_loop_over_a_locked_clip_is_refused() {
    for edit_lock in [false, true] {
        let (mut e, t) = midi_engine();
        e.session_mut().edit.loop_playback = true;
        e.session_mut().edit.loop_range = Range::new(96_000, 144_000);
        let id = e.session_mut().new_clip_id();
        let mut l = Clip::midi(id, "Locked", 96_000, 12_000, transit_midi::Sequence::default());
        (l.edit_locked, l.time_locked) = (edit_lock, !edit_lock);
        e.session_mut().track_mut(t).unwrap().playlists[0].clips.push(l);
        let before = e.session().track(t).unwrap().clone();
        let events = on_track(t, vec![on(0, 60), off(12_000, 60), on(24_000 + 12_000, 62), off(24_000 + 24_000, 62)]);
        // A refused MIDI pass is kept through its journal, listed as an unplaced take (A.4).
        let journal = std::path::PathBuf::from(format!("locked-cycle-{edit_lock}.midi-journal"));
        let commands = e.journal.len();
        let ids = place_midi_recording(&mut e, &Recording { midi_journal: Some(journal), ..plan(120_000, None) }, &events, 0);
        assert!(ids.is_empty(), "nothing placed: {ids:?}");
        assert_eq!(e.journal.len(), commands, "no playlist copy was journaled");
        assert_eq!(e.session().track(t).unwrap(), &before, "the track is as it was");
        assert_eq!(e.session().unplaced_takes.len(), 1, "the take is kept");
        assert!(e.messages.iter().any(|m| m.contains("has a locked clip where this pass recorded")), "{:?}", e.messages);
    }
}

/// Record on the fly with the playhead before the loop: the player wraps at the loop end all
/// the same, so the second lap's notes belong at the loop start, not past the loop end.
#[test]
fn a_take_latched_before_the_loop_still_splits_at_the_wrap() {
    let (mut e, t) = midi_engine();
    e.session_mut().edit.loop_playback = true;
    e.session_mut().edit.loop_range = Range::new(96_000, 144_000);
    let events = on_track(t, vec![on(10_000, 60), off(11_000, 60), on(108_000, 62), off(109_000, 62)]);
    let ids = place_midi_recording(&mut e, &plan(48_000, None), &events, 0);
    assert_eq!(ids.len(), 2, "the lap before the wrap and the lap after it");
    let tr = e.session().track(t).unwrap();
    // The second lap plays over the loop, the first lap before it; the first lap's part in
    // the loop is the other take (#25, Live's main lane).
    let played: Vec<(ClipId, Range)> = tr.playlists[0].clips.iter().map(|c| (c.id, c.range())).collect();
    assert_eq!(played, vec![(ids[0], Range::new(48_000, 96_000)), (ids[1], Range::new(96_000, 144_000))]);
    assert_eq!(tr.playlists[1].clips[0].range(), Range::new(96_000, 144_000));
    let tick = |samples: Samples| e.session().tempo.samples_to_ticks(samples, e.session().sample_rate);
    assert_eq!(notes_of(&e, ids[1])[0].1, tick(96_000 + 12_000) - tick(96_000), "the second note sits 12,000 samples into the loop");
}

#[test]
fn stopping_mid_pass_of_a_wrapped_recording_commits_the_partial_pass() {
    let (mut e, t) = midi_engine();
    e.session_mut().edit.loop_playback = true;
    e.session_mut().edit.loop_range = Range::new(0, 48_000);
    let events = on_track(t, vec![on(1_000, 60), off(2_000, 60), on(48_000 + 1_000, 62)]);
    let ids = place_midi_recording(&mut e, &plan(0, None), &events, 5_000);
    assert_eq!(ids.len(), 2);
    assert_eq!(notes_of(&e, ids[0]).len(), 1);
    assert_eq!(notes_of(&e, ids[1]).len(), 1, "the note held at Stop is closed, not dropped");
}

/// The transport halts at a punch end before Stop is pressed, leaving the position behind
/// the captured events; the notes are still the user's.
#[test]
fn a_stop_position_behind_the_captured_events_never_discards_them() {
    let (mut e, t) = midi_engine();
    let ids = place_midi_recording(&mut e, &plan(10_000, None), &two_notes(t), 0);
    assert_eq!(ids.len(), 1);
    assert_eq!(notes_of(&e, ids[0]).len(), 2);
}

#[test]
fn without_a_wrap_the_loop_region_changes_nothing() {
    let (mut e, t) = midi_engine();
    e.session_mut().edit.loop_playback = true;
    e.session_mut().edit.loop_range = Range::new(0, 480_000);
    let ids = place_midi_recording(&mut e, &plan(0, None), &two_notes(t), 48_000);
    assert_eq!(ids.len(), 1);
    assert_eq!(e.session().track(t).unwrap().playlists.len(), 1);
}

/// ADR 0052 decision 8: a note-on played over the count-in opens the clip to the count-in
/// start, wherever the record start is; every note keeps its absolute position. A journal
/// written before the count-in was recorded starts the clip at the pickup, as #327 did.
#[test]
fn a_pickup_before_the_latch_starts_the_clip_at_the_count_in_start_with_every_note_where_it_was_played() {
    let (tempo, sr) = tempo();
    let q = TICKS_PER_QUARTER;
    // A stray release from before the pickup, the pickup a beat early, the downbeat note.
    let events = [off(-30_000, 50), on(-24_000, 59), off(-12_000, 59), on(0, 60), off(24_000, 60)];
    let built = build(&tempo, sr, &events, &cut_in(96_000, 48_000, 48_000));
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(48_000, 144_000), "the clip covers the whole two-beat count-in");
    let notes: Vec<_> = built[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
    assert_eq!(notes, vec![(59, q, q / 2), (60, 2 * q, q)]);
    let legacy = build(&tempo, sr, &events, &Cut { count_in: None, ..cut(96_000, 48_000) });
    assert_eq!(legacy[0].range, Range::new(72_000, 144_000), "no recorded count-in: from the pickup");
    let notes: Vec<_> = legacy[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
    assert_eq!(notes, vec![(59, 0, q / 2), (60, q, q)]);
}

/// Decision 8, Events kept: without a pickup the clip starts at the latch with the same
/// audible notes, and a controller from the count-in stays hidden before the left edge.
#[test]
fn without_a_pickup_nothing_before_the_latch_is_kept_and_the_clip_starts_at_the_latch() {
    let (tempo, sr) = tempo();
    let plain = build(&tempo, sr, &[on(0, 60), off(24_000, 60)], &cut_in(96_000, 48_000, 24_000));
    // Releases and controllers before the latch are not pickups.
    let stray = [ev(-500, Msg::Cc { cc: 64, value: 127 }), off(-200, 48), on(0, 60), off(24_000, 60)];
    let built = build(&tempo, sr, &stray, &cut_in(96_000, 48_000, 24_000));
    assert_eq!(plain[0].range, Range::new(96_000, 144_000));
    assert_eq!((built[0].range, &built[0].sequence.notes), (plain[0].range, &plain[0].sequence.notes));
    // 500 samples before the latch is 20 ticks before it.
    assert_eq!(built[0].sequence.ctrls, vec![CtrlEvent { tick: -20, channel: 0, kind: CtrlKind::Cc(64), value: 127 }]);
}

/// The pickup of a take latched 1,000 samples into the session lands before bar 1, where it
/// was played (it used to be clamped at sample 0).
#[test]
fn a_pickup_before_bar_1_is_placed_in_the_zone_where_it_was_played() {
    let (tempo, sr) = tempo();
    let events = [on(-4_800, 59), off(500, 59), on(1_000, 60), off(2_000, 60)];
    let built = build(&tempo, sr, &events, &cut_in(1_000, 2_000, 9_600));
    assert_eq!(built[0].range, Range::new(-8_600, 3_000), "the clip starts at the count-in start, before bar 1");
    let notes: Vec<_> = built[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
    // 25 samples a tick: the pickup at sample -3,800 is 192 ticks into the clip.
    assert_eq!(notes, vec![(59, 192, 212), (60, 424, 40)]);
}

/// The count-in of a take recorded from the session start (the latch at sample 0, a one-bar
/// count-in of 96,000 samples), as the capture delivers it: two notes played and released in
/// the count-in, one held across bar 1 (released half a beat in), two after.
fn count_in_at_the_session_start(t: TrackId) -> Vec<RecEvent> {
    on_track(
        t,
        vec![
            on(-90_000, 55),
            off(-80_000, 55),
            on(-60_000, 57),
            off(-50_000, 57),
            on(-30_000, 59),
            off(12_000, 59),
            on(24_000, 60),
            off(48_000, 60),
            on(48_000, 62),
            off(60_000, 62),
        ],
    )
}

/// Recorded from the session start, every count-in note is in the take before bar 1 with its
/// full length (#440's stopgap left the two released ones out).
#[test]
fn count_in_notes_played_wholly_before_bar_1_are_kept_with_their_lengths() {
    let (tempo, sr) = tempo();
    let built = build(&tempo, sr, &count_in_at_the_session_start(T), &cut_in(0, 72_000, 96_000));
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(-96_000, 72_000));
    let notes: Vec<_> = built[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
    assert_eq!(notes, vec![(55, 240, 400), (57, 1_440, 400), (59, 2_640, 1_680), (60, 4_800, 960), (62, 5_760, 480)]);
}

/// Loop recording from the session start: the count-in notes are in the first lap, which
/// starts at the count-in start; the second lap is one loop as before.
#[test]
fn loop_recording_from_the_session_start_puts_every_count_in_note_in_the_first_lap() {
    let (tempo, sr) = tempo();
    let mut events = count_in_at_the_session_start(T);
    events.extend([on(48_000 + 24_000, 64), off(48_000 + 36_000, 64)]);
    let c = Cut { start: 0, pass: Some(48_000), punch: None, stop: 0, count_in: Some(96_000) };
    let built = build(&tempo, sr, &events, &c);
    let laps: Vec<_> =
        built.iter().map(|b| (b.pass, b.range, b.sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect::<Vec<_>>())).collect();
    assert_eq!(
        laps,
        vec![
            (0, Range::new(-96_000, 48_000), vec![(55, 240, 400), (57, 1_440, 400), (59, 2_640, 1_680), (60, 4_800, 960)]),
            (1, Range::new(0, 48_000), vec![(62, 0, 480), (64, 960, 480)])
        ]
    );
}

/// Journal recovery of the same count-in, with the count-in in its header, gives the clip the
/// live take gives, before bar 1.
#[test]
fn journal_recovery_places_the_same_count_in_notes_as_the_live_take() {
    use crate::midi_journal::{Header, Latch, Record, Writer, recover};
    let counted = Recording { count_in: Some(96_000), ..plan(0, None) };
    let (mut live, t) = midi_engine();
    let ids = place_midi_recording(&mut live, &counted, &count_in_at_the_session_start(t), 72_000);
    let (mut e, t2) = midi_engine();
    assert_eq!(t, t2);
    // The latch at device frame 100,000 is the session start; the count-in is the bar before it.
    let latch = Latch { output_frame: 100_000, position: 0, device_rate: 48_000, session_rate: 48_000 };
    let header = Header::new(latch, &counted, None, vec![t]);
    assert_eq!(header.count_in, Some(96_000));
    let path = transit_test_support::TestDir::file("midi-zone", "midijournal");
    let mut writer = Writer::new(path.to_path_buf());
    let records: Vec<Record> = count_in_at_the_session_start(t)
        .iter()
        .map(|r| Record {
            frame: u64::try_from(100_000 + r.offset).unwrap(),
            track: t,
            channel: 0,
            approximate: false,
            msg: r.msg,
            lead: 0,
            tempo_shift: 0,
            unmapped: false,
            press: false,
        })
        .collect();
    writer.append(&header, &records, records.len()).unwrap();
    writer.flush().unwrap();
    let recovered = recover(&mut e, &path).unwrap();
    writer.discard();
    assert_eq!((ids.len(), recovered.len()), (1, 1));
    let content = |e: &Engine, id: ClipId| {
        let (_, c) = e.session().find_clip(id).unwrap();
        (c.start, c.content.clone())
    };
    assert_eq!(content(&e, recovered[0]), content(&live, ids[0]), "the recovered clip is the live one");
    assert_eq!(content(&e, recovered[0]).0, -96_000);
    assert_eq!(notes_of(&e, recovered[0]).len(), 5);
}

#[test]
fn pickups_join_the_first_lap_only_and_later_laps_are_unchanged() {
    let (tempo, sr) = tempo();
    let q = TICKS_PER_QUARTER;
    let lap = Range::new(96_000, 144_000);
    // A one-beat count-in with a pickup in its second half, then a note in each of two laps.
    let events = [on(-12_000, 59), off(-6_000, 59), on(0, 60), off(12_000, 60), on(48_000 + 24_000, 62), off(48_000 + 36_000, 62)];
    // Loop recording after a count-in (the pass starts at the cycle start), and a wrapped one.
    for pass in [Some(48_000), None] {
        let c = Cut { start: 96_000, pass, punch: None, stop: 0, count_in: Some(24_000) };
        let built = build_wrapping(&tempo, sr, &events, &c, Some(lap));
        assert_eq!(built.iter().map(|b| (b.pass, b.range)).collect::<Vec<_>>(), vec![(0, Range::new(72_000, 144_000)), (1, lap)], "{pass:?}");
        let first: Vec<_> = built[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
        assert_eq!(first, vec![(59, q / 2, q / 4), (60, q, q / 2)]);
        let second: Vec<_> = built[1].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
        assert_eq!(second, vec![(62, q, q / 2)]);
    }
}

#[test]
fn a_punch_keeps_its_range_and_takes_no_pickup() {
    let (tempo, sr) = tempo();
    for count_in in [None, Some(24_000)] {
        let c = Cut { start: 96_000, pass: None, punch: Some(Range::new(96_000, 144_000)), stop: 48_000, count_in };
        let built = build(&tempo, sr, &[on(-12_000, 59), off(-6_000, 59), on(0, 60), off(12_000, 60)], &c);
        assert_eq!(built[0].range, Range::new(96_000, 144_000));
        assert_eq!(built[0].sequence.notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![60]);
    }
}

/// ADR 0071 C1: a take that recorded a note, then a modulation value and a program change on
/// the same sample plays them back program first, then the controller, then the note.
#[test]
fn a_recorded_controller_and_note_on_one_tick_play_the_controllers_first() {
    let (tempo, sr) = tempo();
    let events = [on(12_000, 60), ev(12_000, Msg::Cc { cc: 1, value: 80 }), ev(12_000, Msg::Program { program: 4 }), off(24_000, 60)];
    let built = build(&tempo, sr, &events, &cut(0, 48_000));
    assert_eq!(built.len(), 1);
    let mut s = transit_model::Session::default();
    let t = s.add_track(transit_model::TrackKind::Midi, transit_model::ChannelFormat::Mono, None);
    let cid = s.new_clip_id();
    let range = built[0].range;
    let clip = transit_model::Clip::midi(cid, "take", range.start, range.len(), built[0].sequence.clone());
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips.push(clip);
    track.midi_output = transit_model::MidiOutput::External {
        port: transit_model::MidiOutPort::default(),
        channel: transit_model::MidiOutChannel::AsRecorded,
        offset_ms: 0.0,
    };
    // The note sounds 12,000 samples after the latch: offset 224 of the block below.
    let block = range.start + 12_000 - 224;
    let mut got = Vec::new();
    transit_mix::external_midi_events(&s, s.track(t).unwrap(), block, 512, false, |e| got.push((e.offset, e.message().to_vec())));
    assert_eq!(got, [(224, vec![0xC0, 4]), (224, vec![0xB0, 1, 80]), (224, vec![0x90, 60, 90])]);
}
