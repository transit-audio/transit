//! Notes before a clip's start (#988). A looped clip that was split or start-trimmed inside a cycle
//! keeps the earlier part of the cycle at negative ticks, and every repeat plays it. An edit of such
//! a note changes what the edit names and nothing else, and a move stops where the cycle starts.

use super::*;
use transit_model::{ChannelFormat, ClipLoop, EditMode, TrackKind};
use transit_time::Samples;

const Q: i64 = TICKS_PER_QUARTER;
/// One bar of 4/4 at 120 BPM and 48 kHz.
const BAR: Samples = 96_000;

fn run(e: &mut Engine, id: &str, p: Value) -> Value {
    e.execute_with_mode(id, &p, EditMode::Slip).unwrap_or_else(|err| panic!("{id} {p}: {err}"))
}

/// A one-bar clip of `notes` (pitch, tick) looping `start..BAR` out to four bars, its start then
/// trimmed by `cut` samples with the real command.
fn trimmed(notes: &[(u8, i64)], start: Samples, cut: Samples) -> (Engine, u64) {
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let clip = run(&mut e, "midi.new_clip", json!({"track": t.0, "start": 0, "end": BAR}))["clip"].as_u64().unwrap();
    for (pitch, tick) in notes {
        run(&mut e, "midi.note_add", json!({"clip": clip, "pitch": pitch, "start_ticks": tick, "length_ticks": Q / 2}));
    }
    {
        let c = e.session_mut().find_clip_mut(ClipId(clip)).unwrap();
        c.looping = Some(ClipLoop { start, end: BAR });
        c.length = 4 * BAR;
    }
    run(&mut e, "edit.trim_clip", json!({"clip": clip, "start": cut}));
    (e, clip)
}

/// Trimmed three quarters into bar 2: the cycle runs from -3 to 1 quarters, with a note at its
/// start, one on the quarter before the clip and one after the clip's start.
fn split_loop() -> (Engine, u64) {
    let (e, clip) = trimmed(&[(60, 0), (62, 2 * Q), (64, 3 * Q + Q / 4)], 0, BAR + BAR * 3 / 4);
    assert_eq!(stored(&e, clip), [(60, -3 * Q, Q / 2, 100), (62, -Q, Q / 2, 100), (64, Q / 4, Q / 2, 100)]);
    (e, clip)
}

/// Every stored note as (pitch, start, length, velocity).
fn stored(e: &Engine, clip: u64) -> Vec<(u8, i64, i64, u8)> {
    let ClipContent::Midi { sequence } = &e.session().find_clip(ClipId(clip)).unwrap().1.content else { panic!("a MIDI clip") };
    sequence.notes.iter().map(|n| (n.pitch, n.start, n.length, n.velocity)).collect()
}

#[test]
fn an_edit_of_a_note_before_the_clip_start_changes_only_what_it_names() {
    for (p, want) in [
        (json!({"pitch": 61}), (61, -3 * Q, Q / 2, 100)),
        (json!({"velocity": 30}), (60, -3 * Q, Q / 2, 30)),
        (json!({"length_ticks": Q}), (60, -3 * Q, Q, 100)),
        // As the piano roll sends it: every field, one of them changed.
        (json!({"pitch": 61, "start_ticks": -3 * Q, "length_ticks": Q / 2, "velocity": 100}), (61, -3 * Q, Q / 2, 100)),
        (json!({"start_ticks": -2 * Q}), (60, -2 * Q, Q / 2, 100)),
    ] {
        let (mut e, clip) = split_loop();
        let before = stored(&e, clip);
        let mut edit = p.clone();
        edit["clip"] = json!(clip);
        edit["index"] = json!(0);
        run(&mut e, "midi.note_edit", edit);
        let after = stored(&e, clip);
        assert_eq!(after, [want, before[1], before[2]], "{p}");
        run(&mut e, "edit.undo", json!({}));
        assert_eq!(stored(&e, clip), before, "{p}: undone");
        run(&mut e, "edit.redo", json!({}));
        assert_eq!(stored(&e, clip), after, "{p}: redone");
    }
}

#[test]
fn a_move_of_notes_on_both_sides_of_the_clip_start_keeps_their_distances() {
    for (p, dt, pitches) in [
        (json!({"semitones": 1}), 0, [61, 63, 65]),
        (json!({"ticks": Q / 4}), Q / 4, [60, 62, 64]),
        // Pitches given, as a scale move and a drag send them.
        (json!({"pitches": [61, 63, 65]}), 0, [61, 63, 65]),
        (json!({"pitches": [60, 62, 64], "ticks": Q / 4}), Q / 4, [60, 62, 64]),
    ] {
        let (mut e, clip) = split_loop();
        let before = stored(&e, clip);
        let mut mv = p.clone();
        mv["clip"] = json!(clip);
        mv["indices"] = json!([0, 1, 2]);
        run(&mut e, "midi.notes_move", mv);
        let want: Vec<_> = before.iter().zip(pitches).map(|(n, pitch)| (pitch, n.1 + dt, n.2, n.3)).collect();
        assert_eq!(stored(&e, clip), want, "{p}");
        run(&mut e, "edit.undo", json!({}));
        assert_eq!(stored(&e, clip), before, "{p}: undone");
        run(&mut e, "edit.redo", json!({}));
        assert_eq!(stored(&e, clip), want, "{p}: redone");
    }
}

/// Pitches given with a move to an earlier time, as a scale move and a drag send it: each note goes
/// earlier by what was asked, down to the cycle's first tick.
#[test]
fn a_move_earlier_with_its_pitches_given_goes_as_far_as_asked() {
    let after = |indices: Value, pitches: Value, ticks: i64| {
        let (mut e, clip) = split_loop();
        run(&mut e, "midi.notes_move", json!({"clip": clip, "indices": indices, "pitches": pitches, "ticks": ticks}));
        stored(&e, clip).iter().map(|n| (n.0, n.1)).collect::<Vec<_>>()
    };
    assert_eq!(after(json!([1]), json!([65]), -Q), [(60, -3 * Q), (65, -2 * Q), (64, Q / 4)]);
    assert_eq!(after(json!([1]), json!([65]), -2 * Q), [(60, -3 * Q), (65, -3 * Q), (64, Q / 4)], "to the cycle's first tick");
    assert_eq!(after(json!([1, 2]), json!([65, 67]), -Q), [(60, -3 * Q), (65, -2 * Q), (67, -3 * Q / 4)], "from both sides of the clip's start");
}

/// How early a move may go: the start of the cycle, the first thing a repeat plays.
#[test]
fn a_move_stops_where_the_cycle_starts() {
    let (mut e, clip) = split_loop();
    run(&mut e, "midi.notes_move", json!({"clip": clip, "indices": [1], "ticks": -Q}));
    assert_eq!(stored(&e, clip)[1], (62, -2 * Q, Q / 2, 100), "earlier inside the cycle");
    run(&mut e, "midi.notes_move", json!({"clip": clip, "indices": [1], "ticks": -4 * Q}));
    assert_eq!(stored(&e, clip)[1].1, -3 * Q, "no earlier than the cycle");
    run(&mut e, "midi.note_edit", json!({"clip": clip, "index": 2, "start_ticks": -4 * Q}));
    assert!(stored(&e, clip).iter().all(|n| n.1 == -3 * Q), "{:?}", stored(&e, clip));
    assert!(
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "pitches": [60], "ticks": -1})).is_err(),
        "refused, not moved elsewhere"
    );
    // A clip whose cycle does not start before it keeps its own start as the limit.
    let (mut e, clip) = trimmed(&[(60, Q)], 0, BAR);
    run(&mut e, "midi.notes_move", json!({"clip": clip, "indices": [0], "ticks": -2 * Q}));
    assert_eq!(stored(&e, clip)[0].1, 0);
}

/// A lead-in no repeat plays, left before the cycle by a trim into a later cycle: an edit leaves it
/// where it is stored, and it can move later but not earlier.
#[test]
fn a_note_before_the_cycle_stays_where_it_is_stored() {
    // The second half of the bar loops; the trim lands a quarter into its second pass.
    let (mut e, clip) = trimmed(&[(60, 0), (64, 3 * Q)], BAR / 2, BAR + BAR / 4);
    assert_eq!(stored(&e, clip), [(60, -3 * Q, Q / 2, 100), (64, 0, Q / 2, 100)]);
    run(&mut e, "midi.note_edit", json!({"clip": clip, "index": 0, "pitch": 61, "start_ticks": -3 * Q}));
    assert_eq!(stored(&e, clip)[0], (61, -3 * Q, Q / 2, 100));
    run(&mut e, "midi.notes_move", json!({"clip": clip, "indices": [0], "ticks": -Q}));
    assert_eq!(stored(&e, clip)[0].1, -3 * Q);
    run(&mut e, "midi.notes_move", json!({"clip": clip, "indices": [0], "ticks": Q / 4}));
    assert_eq!(stored(&e, clip)[0].1, -3 * Q + Q / 4);
}

/// A note or chord added before the clip's start goes where it is asked for, no earlier than the
/// cycle; in a clip that plays nothing before its start, to the start.
#[test]
fn a_note_added_before_the_clip_start_goes_where_the_cycle_is() {
    let (mut e, clip) = split_loop();
    let add = |e: &mut Engine, clip: u64, tick: i64| {
        run(e, "midi.note_add", json!({"clip": clip, "pitch": 90, "start_ticks": tick}));
        let start = stored(e, clip).iter().find(|n| n.0 == 90).unwrap().1;
        run(e, "edit.undo", json!({}));
        start
    };
    assert_eq!([-2 * Q, -5 * Q, Q / 2].map(|tick| add(&mut e, clip, tick)), [-2 * Q, -3 * Q, Q / 2]);
    let chord = run(&mut e, "midi.chord_add", json!({"clip": clip, "root": 60, "quality": "maj", "start_ticks": -2 * Q}));
    assert!(chord["notes"].as_array().unwrap().iter().all(|n| n["start"] == -2 * Q), "{chord}");
    let (mut e, clip) = trimmed(&[(60, 0)], 0, BAR);
    assert_eq!(add(&mut e, clip, -Q), 0);
}

/// Controller points before the clip's start follow the same rule: a value edit keeps the time, a
/// move and a new point go where they are asked for, no earlier than the cycle.
#[test]
fn controller_points_before_the_clip_start_are_edited_in_place() {
    let (mut e, clip) = split_loop();
    let points = |e: &Engine| {
        let ClipContent::Midi { sequence } = &e.session().find_clip(ClipId(clip)).unwrap().1.content else { panic!("a MIDI clip") };
        sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect::<Vec<_>>()
    };
    run(&mut e, "midi.cc_add", json!({"clip": clip, "controller": 1, "tick": -2 * Q, "value": 40}));
    assert_eq!(points(&e), [(-2 * Q, 40)]);
    run(&mut e, "midi.cc_edit", json!({"clip": clip, "index": 0, "value": 50}));
    assert_eq!(points(&e), [(-2 * Q, 50)]);
    run(&mut e, "midi.cc_edit", json!({"clip": clip, "index": 0, "tick": -3 * Q, "value": 50}));
    assert_eq!(points(&e), [(-3 * Q, 50)]);
    let early = json!({"clip": clip, "index": 0, "tick": -3 * Q - 1});
    assert!(e.execute("midi.cc_edit", &early).unwrap_err().to_string().contains("-2880"), "earlier than the cycle is refused");
    run(
        &mut e,
        "midi.cc_ramp",
        json!({"clip": clip, "controller": 1, "from_tick": -Q, "to_tick": Q / 2, "from_value": 0, "to_value": 90, "step": Q / 2}),
    );
    assert_eq!(points(&e), [(-3 * Q, 50), (-Q, 0), (-Q / 2, 30), (0, 60), (Q / 2, 90)]);
}

/// A saved session gives back the notes and controller points before the clip's start as they were,
/// and they sound the same.
#[test]
fn notes_before_the_clip_start_are_saved_and_read_back() {
    let dir = transit_test_support::TestDir::new("notes-before-the-start");
    let path = dir.join("Song/Song.transit").to_string_lossy().into_owned();
    let (mut e, clip) = split_loop();
    run(&mut e, "midi.cc_add", json!({"clip": clip, "controller": 1, "tick": -2 * Q, "value": 40}));
    let state = |e: &Engine| {
        let s = e.session();
        let (track, c) = s.find_clip(ClipId(clip)).unwrap();
        let ons = transit_mix::clip_note_ons(s, track, c.start - BAR, (c.length + 2 * BAR) as usize);
        (c.start, c.length, c.looping, c.content.clone(), ons)
    };
    let before = state(&e);
    assert_eq!(before.4.len(), 7, "{:?}", before.4);
    crate::io::save_session(&mut e, &path).unwrap();
    let mut back = Engine::default();
    crate::io::open_session(&mut back, &path).unwrap();
    assert_eq!(state(&back), before);
}

/// How often each key sounds over the whole clip.
fn heard(e: &Engine, clip: u64) -> std::collections::BTreeMap<u8, usize> {
    let s = e.session();
    let (track, c) = s.find_clip(ClipId(clip)).unwrap();
    let mut out = std::collections::BTreeMap::new();
    for (_, key) in transit_mix::clip_note_ons(s, track, c.start - BAR, (c.length + 2 * BAR) as usize) {
        *out.entry(key).or_default() += 1;
    }
    out
}

/// A cycle that starts between grid lines: Quantize takes the note on its first tick no earlier
/// than that tick, and every note is heard as often as before (#991).
#[test]
fn quantize_never_moves_a_note_before_the_cycle() {
    // Trimmed an eighth and a sixteenth past beat 2 of bar 2: the cycle starts at -1 3/4 quarters.
    let start = -7 * Q / 4;
    for (p, want) in [
        (json!({}), (start, Q / 2)),
        (json!({"indices": [0]}), (start, Q / 2)),
        (json!({"strength": 50}), (start, Q / 2)),
        // The end goes to its own line, the start stays at the limit.
        (json!({"quantize_ends": true}), (start, 3 * Q / 4)),
        // A line inside the cycle is taken as before.
        (json!({"grid": "1/8t"}), (-5 * Q / 3, Q / 2)),
    ] {
        let (mut e, clip) = trimmed(&[(60, 0), (62, 2 * Q)], 0, BAR + BAR * 7 / 16);
        assert_eq!(stored(&e, clip), [(60, start, Q / 2, 100), (62, Q / 4, Q / 2, 100)]);
        let before = heard(&e, clip);
        assert!(before[&60] >= 2, "{before:?}");
        let mut edit = p.clone();
        edit["clip"] = json!(clip);
        if edit.get("grid").is_none() {
            edit["grid"] = json!("1/4");
        }
        run(&mut e, "event.quantize", edit);
        let first = stored(&e, clip)[0];
        assert_eq!((first.0, first.1, first.2), (60, want.0, want.1), "{p}");
        assert_eq!(heard(&e, clip), before, "{p}: heard as often as before");
    }
    // A lead-in stored before the cycle goes no earlier than it is, and later as before.
    let (mut e, clip) = trimmed(&[(60, Q / 8), (64, 3 * Q)], BAR / 2, BAR + BAR / 4);
    let lead = stored(&e, clip)[0].1;
    run(&mut e, "event.quantize", json!({"clip": clip, "grid": "1/4"}));
    assert_eq!(stored(&e, clip)[0].1, lead);
    run(&mut e, "event.quantize", json!({"clip": clip, "grid": "1/8t"}));
    assert!(stored(&e, clip)[0].1 >= lead);
}

/// Legato and a change of length keep every note where it starts, before the clip's start too.
#[test]
fn legato_and_length_changes_keep_every_start() {
    for p in [json!({"legato": 0}), json!({"set": Q}), json!({"add": -Q}), json!({"scale": 2.0})] {
        let (mut e, clip) = split_loop();
        let before = heard(&e, clip);
        let mut edit = p.clone();
        edit["clip"] = json!(clip);
        run(&mut e, "event.change_duration", edit);
        assert_eq!(stored(&e, clip).iter().map(|n| n.1).collect::<Vec<_>>(), [-3 * Q, -Q, Q / 4], "{p}");
        assert_eq!(heard(&e, clip), before, "{p}");
    }
}

/// A note near the end of a loop's cycle: Quantize takes it no later than the last tick of the cycle,
/// and it is heard as often as before (#991). The clip's own end is no limit, nor is a note already
/// stored past the cycle held back.
#[test]
fn quantize_never_moves_a_note_onto_the_end_of_the_cycle() {
    // Looped from the clip's start, and trimmed inside the cycle, which then ends at 1 quarter.
    for (cut, end) in [(0, 4 * Q), (BAR + BAR * 3 / 4, Q)] {
        for start in [end - Q / 8, end - 1] {
            for p in [json!({}), json!({"indices": [1]}), json!({"quantize_ends": true}), json!({"strength": 100, "swing": 50})] {
                let (mut e, clip) = trimmed(&[(60, 0), (62, start + 4 * Q - end)], 0, cut);
                let stored_before = stored(&e, clip);
                assert_eq!(stored_before[1].1, start);
                let before = heard(&e, clip);
                assert!(before[&62] >= 3, "{before:?}");
                let mut edit = p.clone();
                edit["clip"] = json!(clip);
                edit["grid"] = json!("1/4");
                run(&mut e, "event.quantize", edit);
                let after = stored(&e, clip);
                assert_eq!(after[1].1, end - 1, "from {start}, {p}");
                assert_eq!(heard(&e, clip), before, "from {start}, {p}: heard as often as before");
                run(&mut e, "edit.undo", json!({}));
                // The note already on the last tick may not have moved: then there is nothing to undo.
                if after != stored_before {
                    assert_eq!(stored(&e, clip), stored_before, "from {start}, {p}: undone");
                }
            }
        }
    }
    // Stored past the cycle's end, where nothing plays: moved as in any clip, also back into it.
    for (start, want) in [(4 * Q + Q / 8, 4 * Q), (6 * Q - Q / 8, 6 * Q)] {
        let (mut e, clip) = trimmed(&[(62, start)], 0, 0);
        run(&mut e, "event.quantize", json!({"clip": clip, "grid": "1/4"}));
        assert_eq!(stored(&e, clip)[0].1, want);
    }
}
