use super::*;

#[test]
fn step_hold_commits_the_preview_length_as_one_undo_step() {
    let mut t = T::open();
    t.step_on();
    let undo = t.undo_len();
    let note = |pitch, on| transit_playback::PlayedNote { pitch, velocity: if on { 90 } else { 0 }, on };
    t.app.step_midi_at(note(60, true), 0);
    t.app.step_midi_at(note(64, true), 20);
    t.app.step_midi_at(note(60, false), 600);
    assert!(t.notes().is_empty(), "preview must not edit the document");
    t.app.step_midi_at(note(64, false), 1050);
    let notes = t.notes();
    assert_eq!(notes.len(), 2);
    assert!(notes.iter().all(|n| n.length == 3 * SIXTEENTH));
    assert_eq!(t.app.keys.step.cursor, 3 * SIXTEENTH);
    assert_eq!(t.undo_len(), undo + 1);
}

#[test]
fn step_pedal_down_and_up_drained_in_one_frame_still_insert_a_rest() {
    use transit_engine::step_input::StepBinding::Cc;
    use transit_playback::PlayedMidi;
    let mut t = T::open();
    t.step_on();
    t.app.live_played_midi(PlayedMidi::Control { cc: 64, value: 127 });
    t.app.live_played_midi(PlayedMidi::Control { cc: 64, value: 0 });
    t.app.step_tick_at(0);
    assert_eq!(t.app.keys.step.cursor, SIXTEENTH, "a tap drained with its release in one frame is one rest");
    t.app.step_message_at(Cc(64), 127, 10);
    t.app.step_message_at(Cc(64), 0, 10);
    assert_eq!(t.app.keys.step.cursor, 2 * SIXTEENTH, "same millisecond");
}

#[test]
fn step_events_are_timed_from_their_arrival_stamp_not_from_a_late_drain() {
    use transit_playback::{PlayedMidi, PlayedNote};
    let mut t = T::open();
    t.step_on();
    let note = |on| PlayedMidi::Note(PlayedNote { pitch: 60, velocity: if on { 90 } else { 0 }, on });
    // The UI did not look for 800 ms: the events carry when they arrived.
    t.app.live_played_midi_at(note(true), 0);
    t.app.live_played_midi_at(note(false), 100);
    assert_eq!(t.notes()[0].length, SIXTEENTH, "a 100 ms hold is one unit, not the 900 ms of the drain");
    t.app.live_played_midi_at(PlayedMidi::Control { cc: 64, value: 127 }, 200);
    t.app.live_played_midi_at(PlayedMidi::Control { cc: 64, value: 0 }, 230);
    t.app.step_tick_at(1000);
    assert_eq!(t.app.keys.step.cursor, 2 * SIXTEENTH, "the late tap is one rest, not a ramp's worth");
}

#[test]
fn clearing_live_input_discards_the_pending_step() {
    let mut t = T::open();
    t.step_on();
    t.app.step_midi_at(transit_playback::PlayedNote { pitch: 60, velocity: 90, on: true }, 0);
    t.app.live_clear();
    t.app.step_midi_at(transit_playback::PlayedNote { pitch: 60, velocity: 0, on: false }, 1000);
    assert!(t.notes().is_empty());
    assert_eq!(t.app.keys.step.cursor, 0);
}

#[test]
fn step_pedal_rests_repeat_and_sustain_chord_ties_are_undoable() {
    use transit_engine::step_input::StepBinding::{Cc, Note};
    let mut t = T::open();
    t.step_on();
    t.app.step_message_at(Cc(64), 127, 0);
    t.app.step_message_at(Cc(64), 0, 100);
    assert_eq!(t.app.keys.step.cursor, SIXTEENTH);
    t.app.step_message_at(Cc(64), 127, 200);
    t.app.step_tick_at(700);
    assert_eq!(t.app.keys.step.cursor, 3 * SIXTEENTH);
    t.app.step_tick_at(1100);
    assert_eq!(t.app.keys.step.cursor, 4 * SIXTEENTH);
    t.app.step_message_at(Cc(64), 0, 1101);
    assert!(t.notes().is_empty());
    t.app.step_message_at(Note(60), 90, 1200);
    t.app.step_message_at(Note(64), 80, 1210);
    t.app.step_message_at(Note(60), 0, 1300);
    t.app.step_message_at(Note(64), 0, 1310);
    let undo = t.undo_len();
    t.app.step_message_at(Cc(64), 127, 1400);
    t.app.step_message_at(Note(60), 90, 1410);
    t.app.step_message_at(Note(64), 80, 1420);
    t.app.step_message_at(Note(60), 0, 1500);
    t.app.step_message_at(Note(64), 0, 1510);
    t.app.step_message_at(Cc(64), 0, 1550);
    assert_eq!(t.notes().len(), 2, "tie extends, never duplicates the chord");
    assert!(t.notes().iter().all(|n| n.length == 2 * SIXTEENTH && n.start == 4 * SIXTEENTH));
    assert_eq!(t.app.keys.step.cursor, 6 * SIXTEENTH);
    assert_eq!(t.undo_len(), undo + 1);
    t.app.step_back();
    assert!(t.notes().iter().all(|n| n.length == SIXTEENTH));
    assert_eq!(t.app.keys.step.cursor, 5 * SIXTEENTH);
    t.app.step_back();
    assert!(t.notes().is_empty(), "after taking back the tie, take back the original chord");
}

#[test]
fn step_learn_consumes_the_learning_press_and_back_key_and_persists_binding() {
    use transit_engine::step_input::{StepBinding, StepControl};
    let mut t = T::open();
    t.step_on();
    t.tap(60, 90);
    t.app.keys.step.input_cancel_for_learn(StepControl::Back);
    t.app.step_message_at(StepBinding::Note(21), 100, 0);
    t.app.step_message_at(StepBinding::Note(21), 0, 50);
    assert_eq!(t.notes().len(), 1, "learning must not execute the new action");
    t.app.step_message_at(StepBinding::Note(21), 100, 100);
    t.app.step_message_at(StepBinding::Note(21), 0, 150);
    assert!(t.notes().is_empty());
    assert_eq!(t.app.keys.step.cursor, 0);
    let saved = serde_json::to_value(&t.app.ui.keys).unwrap();
    let back: crate::keys::KeysPrefs = serde_json::from_value(saved).unwrap();
    assert_eq!(back.step_bindings.back, Some(StepBinding::Note(21)));
    let old: crate::keys::KeysPrefs = serde_json::from_value(json!({})).unwrap();
    assert_eq!(old.step_bindings.tie_rest, Some(StepBinding::Cc(64)));
}

#[test]
fn played_midi_tap_controls_reach_the_step_editor_and_reset_discards_a_hold() {
    use transit_playback::{PlayedMidi, PlayedNote};
    let mut t = T::open();
    t.step_on();
    t.app.live_played_midi(PlayedMidi::Control { cc: 64, value: 127 });
    t.app.live_played_midi(PlayedMidi::Control { cc: 64, value: 0 });
    assert_eq!(t.app.keys.step.cursor, SIXTEENTH);
    t.app.live_played_midi(PlayedMidi::Note(PlayedNote { pitch: 60, velocity: 100, on: true }));
    t.app.live_played_midi(PlayedMidi::Reset);
    t.app.live_played_midi(PlayedMidi::Note(PlayedNote { pitch: 60, velocity: 0, on: false }));
    assert!(t.notes().is_empty());
    assert!(t.app.live_keys().is_empty());
}

#[test]
fn step_editor_stops_inserting_rests_once_the_tapped_pedal_up_arrives() {
    use transit_engine::step_input::StepBinding::Cc;
    let mut t = T::open();
    t.step_on();
    t.app.step_message_at(Cc(64), 127, 0);
    t.app.step_tick_at(2000);
    let held = t.app.keys.step.cursor;
    assert!(held > SIXTEENTH, "a held pedal keeps inserting rests");
    // The lane shed the notes in between; the tap still delivers the pedal-up (#74).
    t.app.step_message_at(Cc(64), 0, 2010);
    let released = t.app.keys.step.cursor;
    t.app.step_tick_at(5000);
    t.app.step_tick_at(9000);
    assert_eq!(t.app.keys.step.cursor, released, "no held pedal: no more rests");
    assert!(t.notes().is_empty());
}

#[test]
fn a_reset_releases_a_held_pedal_and_stops_the_rests() {
    use transit_engine::step_input::StepBinding::Cc;
    use transit_playback::PlayedMidi;
    let mut t = T::open();
    t.step_on();
    t.app.step_message_at(Cc(64), 127, 0);
    t.app.step_tick_at(2000);
    let held = t.app.keys.step.cursor;
    assert!(held > SIXTEENTH);
    t.app.live_played_midi(PlayedMidi::Reset);
    t.app.step_tick_at(5000);
    t.app.step_tick_at(9000);
    assert_eq!(t.app.keys.step.cursor, held, "a Reset drops the pedal: no more rests");
}

#[test]
fn step_toggles_from_the_toolbar_and_the_key_and_shows_a_cursor() {
    let mut t = T::open();
    assert!(!t.app.keys.layout.step_on);
    t.click(mid(t.app.keys.layout.step));
    assert!(t.app.keys.layout.step_on && t.app.keys.layout.step_cursor == 0 && t.app.keys.layout.step_ticks == SIXTEENTH);
    t.key("S", json!({}));
    assert!(!t.app.keys.layout.step_on, "S toggles it off");
    t.key("S", json!({}));
    assert!(t.app.keys.layout.step_on);
}

#[test]
fn a_played_note_enters_at_the_cursor_with_the_step_length_as_one_undo_step() {
    let mut t = T::open();
    t.step_on();
    let undo = t.undo_len();
    t.played(60, 90, true);
    assert!(t.notes().is_empty(), "entered when the key is released");
    t.played(60, 0, false);
    let n = t.notes();
    assert_eq!((n.len(), n[0].pitch, n[0].start, n[0].length, n[0].velocity), (1, 60, 0, SIXTEENTH, 90));
    assert_eq!(t.app.keys.layout.step_cursor, SIXTEENTH);
    assert_eq!(t.undo_len(), undo + 1);
    t.tap(62, 70);
    assert_eq!(t.notes().iter().map(|n| (n.pitch, n.start)).collect::<Vec<_>>(), vec![(60, 0), (62, SIXTEENTH)]);
    assert_eq!(t.undo_len(), undo + 2);
    t.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(t.notes().len(), 1, "one step undone");
}

#[test]
fn keys_held_together_enter_one_chord_step() {
    let mut t = T::open();
    t.step_on();
    let undo = t.undo_len();
    t.played(60, 80, true);
    t.played(64, 100, true);
    t.played(67, 90, true);
    t.played(60, 0, false);
    assert!(t.notes().is_empty(), "a chord must wait for its last held key");
    t.played(64, 0, false);
    assert!(t.notes().is_empty(), "lifting a second finger must not commit the chord");
    t.played(67, 0, false);
    let n = t.notes();
    assert_eq!(n.len(), 3);
    assert!(n.iter().all(|x| x.start == 0 && x.length == SIXTEENTH));
    assert_eq!(n.iter().map(|x| (x.pitch, x.velocity)).collect::<Vec<_>>(), vec![(60, 80), (64, 100), (67, 90)]);
    assert_eq!((t.app.keys.layout.step_cursor, t.undo_len()), (SIXTEENTH, undo + 1));
}

#[test]
fn rest_advances_and_backspace_takes_the_last_step_back() {
    let mut t = T::open();
    t.step_on();
    t.tap(60, 100);
    t.key("Period", json!({}));
    assert_eq!((t.app.keys.layout.step_cursor, t.notes().len()), (2 * SIXTEENTH, 1), "rest: cursor moves, no note");
    t.tap(62, 100);
    assert_eq!(t.notes().iter().map(|n| n.start).collect::<Vec<_>>(), vec![0, 2 * SIXTEENTH]);
    let undo = t.undo_len();
    t.key("Backspace", json!({}));
    assert_eq!(
        t.notes().iter().map(|n| n.pitch).collect::<Vec<_>>(),
        vec![60],
        "the last step's note is gone: {} {:?}",
        t.app.status,
        t.app.keys.step
    );
    assert_eq!(t.app.keys.layout.step_cursor, 2 * SIXTEENTH);
    assert_eq!(t.undo_len(), undo + 1, "undoable");
    t.key("Backspace", json!({}));
    assert_eq!((t.app.keys.layout.step_cursor, t.notes().len()), (SIXTEENTH, 1), "the rest is taken back, no note lost");
    t.key("Backspace", json!({}));
    assert!(t.notes().is_empty());
    assert_eq!(t.app.keys.layout.step_cursor, 0);
    t.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(t.notes().len(), 1, "Backspace undone");
}

#[test]
fn number_keys_set_the_step_length() {
    let mut t = T::open();
    t.step_on();
    let q = transit_time::TICKS_PER_QUARTER;
    for (key, ticks) in [("1", q * 4), ("2", q * 2), ("3", q), ("4", q / 2), ("5", q / 4), ("6", q / 8)] {
        t.key(key, json!({}));
        assert_eq!(t.app.keys.layout.step_ticks, ticks, "key {key}");
    }
    t.key("3", json!({}));
    t.tap(60, 100);
    assert_eq!((t.notes()[0].length, t.app.keys.layout.step_cursor), (q, q));
}

#[test]
fn entering_past_the_clip_end_extends_the_clip() {
    let mut t = T::open();
    t.step_on();
    let q = transit_time::TICKS_PER_QUARTER;
    t.key("1", json!({}));
    assert_eq!(t.clip_ticks(), 4 * q);
    t.tap(60, 100);
    t.tap(62, 100);
    assert_eq!(t.clip_ticks(), 8 * q, "a whole-note step past the bar grows the clip to the step boundary");
    assert_eq!(t.notes().iter().map(|n| n.start).collect::<Vec<_>>(), vec![0, 4 * q]);
}

#[test]
fn entering_stops_at_the_next_clip_and_says_so() {
    let mut t = T::open();
    let (end, _) = {
        let s = t.app.engine.session();
        let c = s.find_clip(t.clip).unwrap().1;
        (c.end(), c.start)
    };
    t.app.run("midi.new_clip", json!({"tracks": [t.track.0], "start": end, "end": end + 48_000})).unwrap();
    t.frames(2);
    t.step_on();
    let q = transit_time::TICKS_PER_QUARTER;
    t.key("1", json!({}));
    t.tap(60, 100);
    assert_eq!(t.notes().len(), 1);
    let undo = t.undo_len();
    t.tap(62, 100);
    assert_eq!((t.notes().len(), t.undo_len(), t.clip_ticks()), (1, undo, 4 * q), "nothing entered, clip not overlapped");
    assert!(t.app.status.contains("next clip"), "{}", t.app.status);
}

#[test]
fn midi_enters_nothing_while_step_is_off() {
    let mut t = T::open();
    t.tap(60, 100);
    assert!(t.notes().is_empty());
    t.step_on();
    t.key("S", json!({}));
    t.tap(60, 100);
    assert!(t.notes().is_empty(), "off again");
}

// Live MIDI keys: the keyboard column accents the keys being played.

#[test]
fn a_note_on_holds_the_key_and_the_note_off_lets_go() {
    let mut t = T::open();
    assert!(t.app.keys.layout.live.is_empty());
    t.played(64, 100, true);
    assert_eq!(t.app.keys.layout.live, vec![(64, 100)]);
    t.played(64, 0, false);
    assert!(t.app.keys.layout.live.is_empty());
}

#[test]
fn a_chord_holds_every_key_and_a_stop_lets_go_of_all() {
    let mut t = T::open();
    for p in [60, 64, 67] {
        t.played(p, 90, true);
    }
    assert_eq!(t.app.keys.layout.live.iter().map(|k| k.0).collect::<Vec<_>>(), vec![60, 64, 67]);
    t.played(64, 0, false);
    assert_eq!(t.app.keys.layout.live.iter().map(|k| k.0).collect::<Vec<_>>(), vec![60, 67]);
    t.app.stop_play();
    t.frames(2);
    assert!(t.app.keys.layout.live.is_empty(), "Stop clears them");
}

#[test]
fn step_mode_still_enters_the_note_and_highlights_the_key() {
    let mut t = T::open();
    t.step_on();
    t.played(60, 90, true);
    assert_eq!(t.app.keys.layout.live, vec![(60, 90)]);
    t.played(60, 0, false);
    assert!(t.app.keys.layout.live.is_empty());
    let n = t.notes();
    assert_eq!((n.len(), n[0].pitch), (1, 60), "the step was entered");
}

#[test]
fn reselecting_a_midi_input_lets_go_of_held_keys() {
    let mut t = T::open();
    t.played(60, 90, true);
    t.app.run("midi.input", json!({"track": t.track.0, "channel": 3})).unwrap();
    t.frames(2);
    assert!(t.app.keys.layout.live.is_empty());
}

#[test]
fn step_entry_default_length_follows_the_adaptive_grid() {
    let mut t = T::open();
    let q = transit_time::TICKS_PER_QUARTER;
    t.zoom_to(200.0);
    t.step_on();
    assert_eq!(t.app.keys.layout.step_ticks, q / 16);
    t.tap(60, 100);
    assert_eq!((t.notes()[0].length, t.app.keys.layout.step_cursor), (q / 16, q / 16));
    // A length key still wins over the grid.
    t.key("3", json!({}));
    t.zoom_to(400.0);
    assert_eq!(t.app.keys.layout.step_ticks, q);
}

#[test]
fn left_and_right_move_the_step_cursor_without_editing_and_home_and_end_jump() {
    let mut t = T::open();
    t.step_on();
    t.tap(60, 100);
    t.tap(62, 100);
    t.tap(64, 100);
    assert_eq!(t.app.keys.layout.step_cursor, 3 * SIXTEENTH);
    let (undo, notes) = (t.undo_len(), t.notes());
    t.key("ArrowLeft", json!({}));
    assert_eq!(t.app.keys.layout.step_cursor, 2 * SIXTEENTH);
    t.key("ArrowLeft", json!({}));
    t.key("ArrowRight", json!({}));
    assert_eq!(t.app.keys.layout.step_cursor, 2 * SIXTEENTH);
    assert_eq!((t.undo_len(), t.notes()), (undo, notes), "moving the cursor edits nothing, and does not nudge notes");
    t.key("Home", json!({}));
    assert_eq!(t.app.keys.layout.step_cursor, 0);
    t.key("ArrowLeft", json!({}));
    assert_eq!(t.app.keys.layout.step_cursor, 0, "stops at the clip start");
    t.key("End", json!({}));
    assert_eq!(t.app.keys.layout.step_cursor, 3 * SIXTEENTH, "the end of the entered material");
    t.key("ArrowRight", json!({}));
    assert_eq!(t.app.keys.layout.step_cursor, 4 * SIXTEENTH);
    // Entering at a moved cursor, then Backspace still takes the last entered step back.
    t.key("ArrowLeft", json!({}));
    t.key("ArrowLeft", json!({}));
    t.tap(65, 100);
    assert_eq!(t.notes().iter().filter(|n| n.pitch == 65).map(|n| n.start).collect::<Vec<_>>(), vec![2 * SIXTEENTH]);
    t.key("Backspace", json!({}));
    assert!(t.notes().iter().all(|n| n.pitch != 65));
    assert_eq!(t.app.keys.layout.step_cursor, 2 * SIXTEENTH);
    // A rest counts as material for End.
    t.key("End", json!({}));
    t.key("Period", json!({}));
    t.key("Home", json!({}));
    t.key("End", json!({}));
    assert_eq!(t.app.keys.layout.step_cursor, 4 * SIXTEENTH);
}

#[test]
fn the_step_cursor_stays_visible_when_it_jumps() {
    let mut t = T::open();
    t.step_on();
    t.zoom_to(400.0);
    let q = transit_time::TICKS_PER_QUARTER;
    t.key("1", json!({}));
    for pitch in 60..70 {
        t.tap(pitch, 100);
    }
    t.key("Home", json!({}));
    t.frames(2);
    let l = &t.app.keys.layout;
    assert_eq!((l.step_cursor, l.scroll_ticks), (0, 0.0));
    t.key("End", json!({}));
    t.frames(2);
    let l = &t.app.keys.layout;
    let visible = f64::from(l.grid[2] - l.grid[0]) / l.px_per_tick;
    assert_eq!(l.step_cursor, 10 * 4 * q);
    assert!(l.scroll_ticks <= l.step_cursor as f64 && (l.step_cursor as f64) < l.scroll_ticks + visible, "{} {visible}", l.scroll_ticks);
}

#[test]
fn fixed_step_velocity_overrides_the_played_velocity_and_played_follows_the_key() {
    let mut t = T::open();
    assert!(!t.app.ui.keys.step_fixed && t.app.ui.keys.step_velocity == 100, "default: Played, 100 when fixed");
    t.step_on();
    t.tap(60, 37);
    assert_eq!(t.notes()[0].velocity, 37, "Played");
    // Click the toolbar control: Fixed. Drag it to change the value.
    t.click(mid(t.app.keys.layout.step_velocity));
    assert!(t.app.ui.keys.step_fixed);
    let m = mid(t.app.keys.layout.step_velocity);
    t.drag(m, (m.0 - 40.0, m.1), json!({}));
    assert!(t.app.ui.keys.step_fixed && t.app.ui.keys.step_velocity < 100, "dragging left lowers it: {}", t.app.ui.keys.step_velocity);
    t.app.ui.keys.step_velocity = 80;
    t.tap(62, 127);
    t.tap(64, 5);
    let v: Vec<(u8, u8)> = t.notes().iter().map(|n| (n.pitch, n.velocity)).collect();
    assert_eq!(v, vec![(60, 37), (62, 80), (64, 80)], "Fixed 80 whatever the key did");
    // A chord is fixed note by note.
    t.played(65, 20, true);
    t.played(67, 120, true);
    t.played(65, 0, false);
    assert!(!t.notes().iter().any(|n| n.pitch == 65 || n.pitch == 67), "the chord is pending until its last release");
    t.played(67, 0, false);
    assert_eq!(t.notes().iter().filter(|n| n.pitch == 65 || n.pitch == 67).count(), 2);
    assert!(t.notes().iter().filter(|n| n.pitch == 65 || n.pitch == 67).all(|n| n.velocity == 80));
    // Back to Played.
    t.click(mid(t.app.keys.layout.step_velocity));
    assert!(!t.app.ui.keys.step_fixed);
    t.tap(69, 99);
    assert_eq!(t.notes().iter().find(|n| n.pitch == 69).unwrap().velocity, 99);
    // Saved with the other piano-roll preferences.
    t.app.ui.keys.step_fixed = true;
    t.app.ui.keys.step_velocity = 64;
    let saved = serde_json::to_vec(&t.app.ui).unwrap();
    let back: crate::UiState = serde_json::from_slice(&saved).unwrap();
    assert_eq!((back.keys.step_fixed, back.keys.step_velocity), (true, 64));
    let old: crate::UiState = serde_json::from_value(json!({"keys": {"snap": "1/8"}})).unwrap();
    assert_eq!((old.keys.step_fixed, old.keys.step_velocity, old.keys.grid), (false, 100, crate::grid::GridView::default()));
}

#[test]
fn step_combined_pedal_worked_example_writes_exact_grid_positions() {
    use transit_engine::step_input::StepBinding::{Cc, Note};
    let mut t = T::open();
    t.step_on();
    for (pitch, start) in [(60, 0), (62, 3000)] {
        t.app.step_message_at(Note(pitch), 90, start);
        t.app.step_message_at(Cc(64), 127, start + 10);
        t.app.step_message_at(Cc(64), 0, start + 20);
        t.app.step_message_at(Note(pitch), 0, start + 2000);
    }
    t.app.step_message_at(Cc(64), 127, 6000);
    t.app.step_message_at(Cc(64), 0, 6100);
    for (pitch, start) in [(64, 6200), (65, 6400), (67, 6600), (69, 6800)] {
        t.app.step_message_at(Note(pitch), 90, start);
        t.app.step_message_at(Note(pitch), 0, start + 100);
    }
    let notes: Vec<_> = t.notes().iter().map(|n| (n.pitch, n.start / SIXTEENTH, n.length / SIXTEENTH)).collect();
    assert_eq!(notes, [(60, 0, 2), (62, 2, 2), (64, 5, 1), (65, 6, 1), (67, 7, 1), (69, 8, 1)]);
    assert_eq!(t.app.keys.step.cursor, 9 * SIXTEENTH);
}

#[test]
fn step_keyboard_combined_enter_and_opt_in_space_are_scoped() {
    use transit_engine::step_input::StepBinding::Note;
    let mut t = T::open();
    t.step_on();
    t.app.ui.keys.step_hold.enabled = false;
    t.app.step_message_at(Note(60), 90, 0);
    t.key("Enter", json!({}));
    t.app.step_message_at(Note(60), 0, 100);
    assert_eq!(t.notes()[0].length, 2 * SIXTEENTH);
    t.key("Enter", json!({}));
    assert_eq!(t.app.keys.step.cursor, 3 * SIXTEENTH);
    t.app.ui.keys.step_tie_rest_space = true;
    t.key("Space", json!({}));
    assert_eq!(t.app.keys.step.cursor, 4 * SIXTEENTH);
    t.app.keys.active = false;
    t.key("Space", json!({}));
    assert!(t.app.is_playing(), "Space still reaches transport outside the piano roll");
    assert_eq!(t.app.keys.step.cursor, 4 * SIXTEENTH, "outside piano roll Space cannot enter rest");
    t.app.keys.active = true;
    t.app.ui.keys.step_tie_rest_space = false;
    t.key("Space", json!({}));
    assert_eq!(t.app.keys.step.cursor, 4 * SIXTEENTH, "Space defaults to transport");
    assert!(!t.app.is_playing());
    t.app.step_keyboard_control(true);
    t.app.keys.active = false;
    t.frames(1);
    t.app.step_tick_at(u64::MAX);
    assert_eq!(t.app.keys.step.cursor, 4 * SIXTEENTH, "focus loss cancels a held keyboard control");
}

#[test]
fn step_hold_preference_and_combined_learning_persist() {
    use transit_engine::step_input::{StepBinding, StepControl};
    let mut t = T::open();
    t.step_on();
    t.app.ui.keys.step_hold.enabled = false;
    t.app.ui.keys.step_tie_rest_space = true;
    t.app.keys.step.input_cancel_for_learn(StepControl::TieRest);
    t.app.step_message_at(StepBinding::Note(21), 100, 0);
    t.app.step_message_at(StepBinding::Note(21), 0, 50);
    assert_eq!(t.app.keys.step.cursor, 0);
    t.app.step_message_at(StepBinding::Note(60), 90, 100);
    t.app.step_message_at(StepBinding::Note(60), 0, 10_000);
    assert_eq!(t.notes()[0].length, SIXTEENTH);
    let saved = serde_json::to_value(&t.app.ui.keys).unwrap();
    let prefs: crate::keys::KeysPrefs = serde_json::from_value(saved).unwrap();
    assert!(!prefs.step_hold.enabled);
    assert!(prefs.step_tie_rest_space);
    assert_eq!(prefs.step_bindings.tie_rest, Some(StepBinding::Note(21)));
    let old: crate::keys::KeysPrefs = serde_json::from_value(json!({"step_hold":{"threshold_ms":500,"floor_ms":80}})).unwrap();
    assert!(old.step_hold.enabled);
    let old: crate::keys::KeysPrefs = serde_json::from_value(json!({"step_bindings":{"rest":null,"back":{"Cc":64},"tie":null}})).unwrap();
    assert_eq!(old.step_bindings.back, Some(StepBinding::Cc(64)));
    assert_eq!(old.step_bindings.tie_rest, None, "new default must not shadow old learned bindings");
}

#[test]
fn step_shortcut_selector_clicks_rebind_and_the_table_displays_the_choice() {
    let ctx = egui::Context::default();
    let mut space = false;
    let mut rect = egui::Rect::NOTHING;
    let mut frame = |events: Vec<egui::Event>| {
        let mut output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
            rect = crate::shortcuts::step_tie_rest_selector(ui, &mut space).rect;
        });
        output.textures_delta.clear();
        (space, rect.center())
    };
    let (_, at) = frame(Vec::new());
    let click = |at| {
        vec![
            egui::Event::PointerMoved(at),
            egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
            egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
        ]
    };
    let (space, at) = frame(click(at));
    assert!(space, "clicking the selector opts in to Space");
    let (space, _) = frame(click(at));
    assert!(!space, "a second click restores Enter");
    let mut t = T::open();
    t.app.ui.show_shortcuts = true;
    t.app.ui.shortcuts_filter = "Step Tie/Rest".into();
    t.frames(2);
    assert_eq!(t.app.shortcuts_window.rows, ["Step entry · Step Tie/Rest · Enter"]);
    t.app.ui.keys.step_tie_rest_space = true;
    t.frames(2);
    assert_eq!(t.app.shortcuts_window.rows, ["Step entry · Step Tie/Rest · Space"]);
}

#[test]
fn step_entry_in_a_looped_clip_wraps_at_the_loop_end() {
    let mut t = T::open();
    let q = transit_time::TICKS_PER_QUARTER;
    t.loop_to_bars(0, 4);
    t.step_on();
    t.app.step_set_len(q);
    for p in [60, 62, 64, 65, 67] {
        t.tap(p, 100);
    }
    let mut starts: Vec<i64> = t.notes().iter().map(|n| n.start).collect();
    starts.sort_unstable();
    assert_eq!(starts, vec![0, 0, q, 2 * q, 3 * q], "the fifth step wraps to loop.start");
    assert!(t.app.keys.layout.notes.iter().all(|n| !n.outside), "no silent note past the loop end");
    assert_eq!(t.clip_ticks(), 4 * q, "the span is still the cycle");
}

#[test]
fn step_on_polls_at_30_ms_when_idle_and_full_rate_while_holding() {
    use transit_engine::step_input::StepBinding::Cc;
    let ms = std::time::Duration::from_millis;
    let mut t = T::open();
    // Step off: the existing idle policy, no 30 ms poll.
    let off = t.frame_with(None);
    assert!(off > ms(100), "idle policy with Step off: {off:?}");
    t.step_on();
    // timing: value the repaint delay the app requests (a computed interval), not a measured duration
    let idle = t.frame_with(None);
    // egui deducts one predicted frame (16.7 ms at 60 Hz) from the requested 30 ms.
    assert!((ms(10)..=ms(30)).contains(&idle), "Step on and idle polls at about 30 ms, not per frame: {idle:?}");
    // A held key is a pending chord: full rate.
    t.app.live_midi(transit_playback::PlayedNote { pitch: 60, velocity: 90, on: true });
    let held = t.frame_with(None);
    assert!(held < idle && held <= ms(1), "a held key repaints at full rate: {held:?}");
    t.app.live_midi(transit_playback::PlayedNote { pitch: 60, velocity: 0, on: false });
    t.frames(2);
    // A held pedal: full rate.
    t.app.step_message_at(Cc(64), 127, 0);
    let pedal = t.frame_with(None);
    assert!(pedal < idle && pedal <= ms(1), "a held pedal repaints at full rate: {pedal:?}");
    t.app.step_message_at(Cc(64), 0, 10);
}

/// #770 round 2: behind a dialog (About is not one of the app's dialog slot), step entry's Enter and
/// its Space override do nothing: a held note is not tied and no rest is entered (and, #817, the
/// note played behind the dialog is not entered either).
#[test]
fn step_entry_enter_and_space_wait_behind_a_dialog() {
    use transit_engine::step_input::StepBinding::Note;
    let mut t = T::open();
    t.step_on();
    t.app.ui.keys.step_hold.enabled = false;
    t.app.ui.keys.step_tie_rest_space = true;
    t.app.about.open = true;
    t.frames(3);
    t.app.step_message_at(Note(60), 90, 0);
    t.key("Enter", json!({}));
    t.key("Space", json!({}));
    t.app.step_message_at(Note(60), 0, 100);
    t.frames(2);
    // Since #817 a played note is not taken behind a dialog either: nothing is tied, rested or
    // entered, and the cursor stays where it was.
    assert!(t.notes().is_empty(), "Enter and Space behind About tie nothing, and the note played behind it is not entered");
    assert_eq!(t.app.keys.step.cursor, 0, "and enter no rest");
    assert!(t.app.about.open);
    // Negative control: the same presses with no dialog up tie the note.
    let mut t = T::open();
    t.step_on();
    t.app.ui.keys.step_hold.enabled = false;
    t.app.step_message_at(Note(60), 90, 0);
    t.key("Enter", json!({}));
    t.app.step_message_at(Note(60), 0, 100);
    assert_eq!(t.notes()[0].length, 2 * SIXTEENTH, "Enter ties with no dialog up");
}

/// #770 round 3, #817: a dialog coming up while step entry's Enter is held cancels the hold: no
/// rest is written behind it, then or later. The step clock is pinned past the hold threshold
/// before the frames, so the frame's own step poll finds repeats due the moment the dialog is up.
#[test]
fn a_dialog_cancels_a_held_step_control() {
    let held_rests = |about: bool| {
        let mut t = T::open();
        t.step_on();
        t.app.ui.keys.step_hold.enabled = true;
        t.app.keys.active = true;
        let cursor = t.app.keys.step.cursor;
        t.app.keys.step_pin = Some(0);
        t.app.step_keyboard_control(true);
        t.app.about.open = about;
        // 700 ms held against the 500 ms default threshold, with no real time involved.
        t.app.keys.step_pin = Some(700);
        t.frames(3);
        t.app.keys.step.cursor != cursor
    };
    assert!(held_rests(false), "control: a held Enter repeats rests with no dialog up");
    assert!(!held_rests(true), "no rest is written behind the dialog");
}

/// #817: nothing held or played on a step control reaches the clip behind ANY dialog. Each
/// control is held (or played) against each dialog the app can draw, with the step clock pinned
/// 700 ms past the press so every repeat is due the moment the dialog is up. The sampler's kit
/// questions and the closing flag are not rows: this rig draws no sampler view, and a closing
/// app with nothing to wait for ends at once, so neither is a dialog on screen here. The control rows
/// run with no dialog and must write, so a case that cannot bite fails by itself.
#[test]
fn no_held_step_control_writes_behind_any_dialog() {
    use transit_engine::step_input::{StepBinding, StepControl};
    type Set = fn(&mut StudioApp);
    let dialogs: [(&str, Set); 7] = [
        ("about", |a| a.about.open = true),
        ("save changes", |a| a.dialog = Some(crate::Dialog::SaveChanges { then: ("session.new".into(), json!({})) })),
        ("delete tracks", |a| a.dialog = Some(crate::Dialog::DeleteTracks { tracks: Vec::new(), clips: false })),
        ("quit while rendering", |a| {
            a.dialog = Some(crate::Dialog::QuitRendering { dirty: true, back: None, noun: "export", phase: crate::closing::QuitPhase::Running })
        }),
        ("quantize", |a| a.keys.quantize_open = true),
        ("keyboard shortcuts", |a| a.ui.show_shortcuts = true),
        ("none", |_| {}),
    ];
    // How each control is pressed (before the dialog) and what is done once the dialog is up.
    type Press = fn(&mut T);
    type During = fn(&mut T);
    let controls: [(&str, Press, During); 4] = [
        ("keyboard Enter held", |t| t.app.step_keyboard_control(true), |_| {}),
        (
            "MIDI note bound to tie/rest held",
            |t| {
                t.app.ui.keys.step_bindings.learn(StepControl::TieRest, StepBinding::Note(21));
                t.app.step_message_at(StepBinding::Note(21), 100, 0);
            },
            |_| {},
        ),
        (
            "MIDI CC bound to rest held",
            |t| {
                t.app.ui.keys.step_bindings.learn(StepControl::Rest, StepBinding::Cc(20));
                t.app.step_message_at(StepBinding::Cc(20), 127, 0);
            },
            |_| {},
        ),
        (
            "a note played while the dialog is up",
            |_| {},
            |t| {
                t.app.step_midi_at(transit_playback::PlayedNote { pitch: 60, velocity: 90, on: true }, 700);
                t.app.step_midi_at(transit_playback::PlayedNote { pitch: 60, velocity: 0, on: false }, 750);
            },
        ),
    ];
    let mut wrong = Vec::new();
    for (control, press, during) in controls {
        for (dialog, set) in dialogs {
            let mut t = T::open();
            t.step_on();
            t.app.ui.keys.step_hold.enabled = true;
            t.app.keys.active = true;
            let cursor = t.app.keys.step.cursor;
            let notes = t.notes().len();
            t.app.keys.step_pin = Some(0);
            press(&mut t);
            set(&mut t.app);
            t.app.keys.step_pin = Some(700);
            t.frames(3);
            during(&mut t);
            t.app.keys.step_pin = Some(900);
            t.frames(2);
            let wrote = t.app.keys.step.cursor != cursor || t.notes().len() != notes;
            if wrote != (dialog == "none") {
                wrong.push(format!("{control} / {dialog}: wrote {wrote}"));
            }
        }
    }
    assert!(wrong.is_empty(), "a control wrote behind a dialog, or a no-dialog control did not write: {wrong:#?}");
}

/// #817: a blocking OS dialog (a file picker or the confirm box) holds step entry like an in-app
/// modal. The UI thread is blocked while it is up, the MIDI worker keeps stamping, and the first
/// frame after it must not enter what was played behind it nor write a hold's due repeats. The
/// stub stands in for the blocking call; the step clock is pinned 700 ms past the presses.
#[test]
fn an_os_dialog_holds_step_entry_like_a_modal() {
    use transit_engine::step_input::{StepBinding, StepControl};
    use transit_playback::PlayedMidi as P;
    type Press = fn(&mut T);
    type Events = fn() -> Vec<(P, u64)>;
    let rows: [(&str, Press, Events); 4] = [
        ("keyboard Enter held", |t| t.app.step_keyboard_control(true), Vec::new),
        (
            "MIDI CC bound to rest held",
            |t| {
                t.app.ui.keys.step_bindings.learn(StepControl::Rest, StepBinding::Cc(20));
                t.app.step_message_at(StepBinding::Cc(20), 127, 0);
            },
            Vec::new,
        ),
        (
            "a note played during the dialog",
            |_| {},
            || {
                vec![
                    (P::Note(transit_playback::PlayedNote { pitch: 60, velocity: 90, on: true }), 100),
                    (P::Note(transit_playback::PlayedNote { pitch: 60, velocity: 0, on: false }), 150),
                ]
            },
        ),
        (
            "a bound control tapped during the dialog",
            |t| t.app.ui.keys.step_bindings.learn(StepControl::Rest, StepBinding::Cc(20)),
            || vec![(P::Control { cc: 20, value: 127 }, 200), (P::Control { cc: 20, value: 0 }, 400)],
        ),
    ];
    let mut wrong = Vec::new();
    for (name, press, events) in rows {
        for through_dialog in [false, true] {
            let mut t = T::open();
            t.step_on();
            t.app.ui.keys.step_hold.enabled = true;
            t.app.keys.active = true;
            let cursor = t.app.keys.step.cursor;
            let calls = std::rc::Rc::new(std::cell::Cell::new(0));
            let seen = calls.clone();
            t.app.services.pick_open = Some(Box::new(move |_, _| {
                seen.set(seen.get() + 1);
                None
            }));
            t.app.keys.step_pin = Some(0);
            press(&mut t);
            // 700 ms pass inside the dialog (or, in the control, with no dialog at all).
            t.app.keys.step_pin = Some(700);
            if through_dialog {
                assert!(t.app.os_pick_open("session.open", None).is_none());
                assert_eq!(calls.get(), 1, "the stub stood in for the blocking call");
            }
            t.app.keys.step_test_played = events();
            t.frames(3);
            let wrote = t.app.keys.step.cursor != cursor || !t.notes().is_empty();
            if wrote == through_dialog {
                wrong.push(format!("{name}: through_dialog {through_dialog}, wrote {wrote}"));
            }
        }
    }
    assert!(wrong.is_empty(), "behind an OS dialog nothing is written; with none, the same input writes: {wrong:#?}");
}

/// #817: a window that loses focus lets go of step entry's held controls: the key-up goes to
/// another window and never arrives. Nothing is written on the blur frame, then or after.
#[test]
fn losing_window_focus_lets_go_of_a_held_step_control() {
    let held_rests = |blur: bool| {
        let mut t = T::open();
        t.step_on();
        t.app.ui.keys.step_hold.enabled = true;
        t.app.keys.active = true;
        let cursor = t.app.keys.step.cursor;
        t.app.keys.step_pin = Some(0);
        t.app.step_keyboard_control(true);
        t.app.keys.step_pin = Some(700);
        t.frame_with(if blur { Some(false) } else { None });
        // Focus is back; the key is still down on the OS side, but a fresh press is needed.
        t.app.keys.step_pin = Some(1500);
        t.frame_with(Some(true));
        t.frames(2);
        t.app.keys.step.cursor != cursor
    };
    assert!(held_rests(false), "control: a held Enter repeats rests with the window focused");
    assert!(!held_rests(true), "no rest is written on or after the blur frame");
}

/// #817: the frame a dialog closes on. The control is still down on the device, but nothing resumes
/// and no burst of due repeats is written; a fresh press is needed, and it works.
#[test]
fn nothing_resumes_when_the_dialog_closes_and_a_fresh_press_is_needed() {
    use transit_engine::step_input::{StepBinding, StepControl};
    type Press = fn(&mut T, u64);
    let rows: [(&str, Press); 2] = [
        ("keyboard Enter", |t, at| {
            t.app.keys.step_pin = Some(at);
            t.app.step_keyboard_control(true);
        }),
        ("MIDI CC bound to rest", |t, at| {
            t.app.ui.keys.step_bindings.learn(StepControl::Rest, StepBinding::Cc(20));
            t.app.keys.step_pin = Some(at);
            // A fresh press is a release (the control let go) and then a press.
            t.app.step_message_at(StepBinding::Cc(20), 0, at);
            t.app.step_message_at(StepBinding::Cc(20), 127, at);
        }),
    ];
    for (name, press) in rows {
        let mut t = T::open();
        t.step_on();
        t.app.ui.keys.step_hold.enabled = true;
        t.app.keys.active = true;
        let cursor = t.app.keys.step.cursor;
        press(&mut t, 0);
        t.app.about.open = true;
        t.app.keys.step_pin = Some(700);
        t.frames(3);
        t.app.about.open = false;
        t.app.keys.step_pin = Some(1500);
        t.frames(4);
        assert_eq!(t.app.keys.step.cursor, cursor, "{name}: the close frame and the frames after it write nothing");
        // A fresh press holds and repeats again.
        press(&mut t, 1500);
        t.app.keys.step_pin = Some(2300);
        t.frames(2);
        assert_ne!(t.app.keys.step.cursor, cursor, "{name}: a fresh press after the dialog repeats");
    }
}

/// #817: a chord held when a dialog opens is let go whole: nothing is half-written, the undo
/// history and Backspace's history keep exactly the steps entered before, and the chord's
/// note-offs after the dialog enter nothing.
#[test]
fn a_chord_held_across_a_dialog_writes_nothing_and_leaves_the_history_alone() {
    use transit_engine::step_input::StepBinding::Note;
    let mut t = T::open();
    t.step_on();
    t.tap(62, 90);
    let (undo, notes, cursor) = (t.undo_len(), t.notes().len(), t.app.keys.step.cursor);
    assert_eq!((notes, cursor), (1, SIXTEENTH));
    t.app.step_message_at(Note(60), 90, 0);
    t.app.step_message_at(Note(64), 90, 10);
    t.app.about.open = true;
    t.frames(3);
    t.app.step_message_at(Note(60), 0, 100);
    t.app.step_message_at(Note(64), 0, 110);
    t.app.about.open = false;
    t.frames(4);
    t.app.step_message_at(Note(60), 0, 200);
    t.app.step_message_at(Note(64), 0, 210);
    assert_eq!((t.undo_len(), t.notes().len(), t.app.keys.step.cursor), (undo, notes, cursor), "nothing entered, nothing half-written");
    // Backspace takes back the step entered before the dialog, as if the dialog had not been there.
    t.app.step_back();
    assert!(t.notes().is_empty(), "Backspace history is the step before the dialog");
    assert_eq!(t.app.keys.step.cursor, 0);
}

/// #817: step entry's Space override (a held Space rests like Enter) is let go by a dialog too.
#[test]
fn a_held_space_override_is_let_go_by_a_dialog() {
    let held_rests = |about: bool| {
        let mut t = T::open();
        t.step_on();
        t.app.ui.keys.step_hold.enabled = true;
        t.app.ui.keys.step_tie_rest_space = true;
        t.app.keys.active = true;
        let cursor = t.app.keys.step.cursor;
        t.app.keys.step_pin = Some(0);
        let space =
            |pressed| egui::Event::Key { key: egui::Key::Space, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
        t.app.synthetic.push(space(true));
        t.frames(1);
        t.app.about.open = about;
        t.app.keys.step_pin = Some(700);
        t.frames(3);
        t.app.synthetic.push(space(false));
        t.frames(2);
        t.app.keys.step.cursor != cursor
    };
    assert!(held_rests(false), "control: a held Space repeats rests with no dialog up");
    assert!(!held_rests(true), "no rest is written behind the dialog");
}

/// #817: a played note reaches the product's own poll while closing holds the app: `logic` ends
/// before the poll, so it is never drained and nothing is entered.
#[test]
fn nothing_played_while_closing_is_entered() {
    let entered = |closing: bool| {
        let mut t = T::open();
        t.step_on();
        let cursor = t.app.keys.step.cursor;
        if closing {
            t.app.begin_close();
        }
        t.app.keys.step_test_played = vec![
            (transit_playback::PlayedMidi::Note(transit_playback::PlayedNote { pitch: 60, velocity: 90, on: true }), 10),
            (transit_playback::PlayedMidi::Note(transit_playback::PlayedNote { pitch: 60, velocity: 0, on: false }), 20),
        ];
        t.frames(3);
        t.app.keys.step.cursor != cursor
    };
    assert!(entered(false), "control: the same notes are entered with the app not closing");
    assert!(!entered(true), "nothing is entered while the app is closing");
}

/// #817 (review): a MIDI Learn press whose release lands behind a dialog must not swallow the
/// binding's next press.
#[test]
fn a_learn_release_behind_a_dialog_does_not_swallow_the_next_press() {
    use transit_engine::step_input::{StepBinding, StepControl};
    let mut t = T::open();
    t.step_on();
    t.app.ui.keys.step_hold.enabled = true;
    t.app.keys.active = true;
    t.app.keys.step.input_cancel_for_learn(StepControl::Rest);
    t.app.step_message_at(StepBinding::Cc(20), 127, 0);
    t.app.about.open = true;
    t.frames(3);
    t.app.step_message_at(StepBinding::Cc(20), 0, 50);
    t.app.about.open = false;
    t.frames(3);
    let cursor = t.app.keys.step.cursor;
    t.app.step_message_at(StepBinding::Cc(20), 127, 100);
    t.app.step_message_at(StepBinding::Cc(20), 0, 800);
    assert_ne!(t.app.keys.step.cursor, cursor, "the first press after the dialog is a press, not the learn's release");
}

/// #817 (review): a controller bound to Rest that keeps streaming values of 64 or more does not
/// re-arm the hold after the dialog: a value below 64 first, then a fresh press.
#[test]
fn a_streamed_control_does_not_rearm_after_a_dialog() {
    use transit_engine::step_input::{StepBinding, StepControl};
    let mut t = T::open();
    t.step_on();
    t.app.ui.keys.step_hold.enabled = true;
    t.app.keys.active = true;
    t.app.ui.keys.step_bindings.learn(StepControl::Rest, StepBinding::Cc(20));
    let cursor = t.app.keys.step.cursor;
    t.app.keys.step_pin = Some(0);
    t.app.step_message_at(StepBinding::Cc(20), 127, 0);
    t.app.about.open = true;
    t.app.keys.step_pin = Some(700);
    t.frames(3);
    t.app.about.open = false;
    t.frames(2);
    // The wheel is still up at 127 and streams on.
    t.app.keys.step_pin = Some(1000);
    t.app.step_message_at(StepBinding::Cc(20), 126, 1000);
    t.app.keys.step_pin = Some(1700);
    t.frames(2);
    assert_eq!(t.app.keys.step.cursor, cursor, "a streamed value is not a fresh press");
    // Let it go and press again.
    t.app.step_message_at(StepBinding::Cc(20), 0, 1800);
    t.app.step_message_at(StepBinding::Cc(20), 127, 1900);
    t.app.keys.step_pin = Some(2600);
    t.frames(2);
    assert_ne!(t.app.keys.step.cursor, cursor, "a real release and press holds again");
}

/// #817 (review): a test that turns Step back on with the S key keeps the pinned step clock.
#[test]
fn step_turned_on_with_the_s_key_keeps_the_pinned_clock() {
    let mut t = T::open();
    t.app.ui.keys.step_hold.enabled = true;
    t.app.keys.active = true;
    t.app.keys.step_pin = Some(0);
    t.key("S", json!({}));
    assert!(t.app.keys.layout.step_on, "Step is on");
    assert_eq!(t.app.keys.step_pin, Some(0), "turning Step on does not unpin the clock");
    let cursor = t.app.keys.step.cursor;
    t.app.step_keyboard_control(true);
    t.app.keys.step_pin = Some(700);
    t.frames(2);
    assert_ne!(t.app.keys.step.cursor, cursor, "the hold ran on the pinned clock, not the real one");
}

/// #817 (review): MIDI step entry keeps working while the window is unfocused (a plug-in editor in
/// front, a score on another monitor): only the computer keyboard loses its key-ups to the other
/// window, so only its hold is let go.
#[test]
fn midi_step_entry_keeps_working_with_the_window_unfocused() {
    use transit_engine::step_input::{StepBinding, StepControl};
    let mut t = T::open();
    t.step_on();
    t.app.ui.keys.step_hold.enabled = true;
    t.app.keys.active = true;
    // A note and then a chord, each held across several unfocused frames, enter at their release.
    t.app.step_message_at(StepBinding::Note(60), 90, 0);
    for _ in 0..4 {
        t.frame_with(Some(false));
    }
    t.app.step_message_at(StepBinding::Note(60), 0, 0);
    t.frame_with(Some(false));
    assert_eq!(t.notes().len(), 1, "a note held across unfocused frames is entered at its release");
    t.app.step_message_at(StepBinding::Note(62), 90, 0);
    t.app.step_message_at(StepBinding::Note(65), 90, 0);
    for _ in 0..4 {
        t.frame_with(Some(false));
    }
    t.app.step_message_at(StepBinding::Note(62), 0, 0);
    t.app.step_message_at(StepBinding::Note(65), 0, 0);
    t.frame_with(Some(false));
    assert_eq!(t.notes().len(), 3, "a chord held across unfocused frames is entered at its release");
    // A bound control held across unfocused frames still repeats.
    t.app.ui.keys.step_bindings.learn(StepControl::Rest, StepBinding::Cc(20));
    let cursor = t.app.keys.step.cursor;
    t.app.step_message_at(StepBinding::Cc(20), 127, 0);
    t.app.keys.step_pin = Some(700);
    t.frame_with(Some(false));
    t.frame_with(Some(false));
    assert_ne!(t.app.keys.step.cursor, cursor, "a bound Rest held across unfocused frames repeats");
}

/// #817 (review): a bound control (the default sustain pedal, CC 64, among them) that is down when
/// a dialog comes up and is released behind it needs ONE fresh press afterwards, not two.
#[test]
fn a_control_released_behind_a_dialog_acts_on_its_next_single_press() {
    use transit_engine::step_input::{StepBinding, StepControl};
    use transit_playback::PlayedMidi as P;
    let rows: [(&str, StepBinding); 3] = [
        ("the default pedal (CC 64, Tie-Rest)", StepBinding::Cc(64)),
        ("a CC bound to Rest", StepBinding::Cc(20)),
        ("a note bound to Rest", StepBinding::Note(21)),
    ];
    // The same message as the player's queue would carry it.
    let played = |binding: StepBinding, value: u8| match binding {
        StepBinding::Cc(cc) => P::Control { cc, value },
        StepBinding::Note(pitch) => P::Note(transit_playback::PlayedNote { pitch, velocity: value, on: value > 0 }),
    };
    for (name, binding) in rows {
        for os_dialog in [false, true] {
            let mut t = T::open();
            t.step_on();
            t.app.ui.keys.step_hold.enabled = true;
            t.app.keys.active = true;
            if binding != StepBinding::Cc(64) {
                t.app.ui.keys.step_bindings.learn(StepControl::Rest, binding);
            }
            let cursor = t.app.keys.step.cursor;
            t.app.keys.step_pin = Some(0);
            t.app.step_message_at(binding, 127, 0);
            t.app.keys.step_pin = Some(100);
            if os_dialog {
                // The release is played while the OS dialog blocks the UI thread.
                t.app.services.pick_open = Some(Box::new(|_, _| None));
                assert!(t.app.os_pick_open("session.open", None).is_none());
                t.app.keys.step_test_played = vec![(played(binding, 0), 50)];
                t.frames(2);
            } else {
                t.app.about.open = true;
                t.frames(3);
                t.app.step_message_at(binding, 0, 100);
                t.app.about.open = false;
                t.frames(3);
            }
            assert_eq!(t.app.keys.step.cursor, cursor, "{name}: nothing is written while it is let go");
            // One press, held, repeats rests.
            t.app.keys.step_pin = Some(1000);
            t.app.step_message_at(binding, 127, 1000);
            t.app.keys.step_pin = Some(1800);
            t.frames(2);
            assert_ne!(t.app.keys.step.cursor, cursor, "{name} (os dialog {os_dialog}): the first press after the dialog acts");
        }
    }
}

/// #817 (review): starting MIDI Learn forgets what a dialog's let-go was waiting for, so a control
/// still held from before the dialog can be learned by its first press.
#[test]
fn midi_learn_takes_a_control_that_a_dialog_let_go_of() {
    use transit_engine::step_input::{StepBinding, StepControl};
    let mut t = T::open();
    t.step_on();
    t.app.ui.keys.step_hold.enabled = true;
    t.app.keys.active = true;
    t.app.ui.keys.step_bindings.learn(StepControl::Rest, StepBinding::Cc(20));
    t.app.step_message_at(StepBinding::Cc(20), 127, 0);
    t.app.about.open = true;
    t.frames(3);
    t.app.about.open = false;
    t.frames(3);
    t.app.keys.step.input_cancel_for_learn(StepControl::Back);
    t.app.step_message_at(StepBinding::Cc(20), 127, 10);
    assert_eq!(t.app.ui.keys.step_bindings.back, Some(StepBinding::Cc(20)), "the control still held from before the dialog is learned");
}

/// #817 (review): a controller first pressed while a dialog is up is let go like one held when it
/// came up: if it keeps streaming values of 64 or more after the dialog closes, that is not a
/// fresh press; an up and a press are.
#[test]
fn a_control_first_pressed_behind_a_dialog_needs_an_up_before_it_acts() {
    use transit_engine::step_input::{StepBinding, StepControl};
    use transit_playback::PlayedMidi as P;
    for os_dialog in [false, true] {
        let mut t = T::open();
        t.step_on();
        t.app.ui.keys.step_hold.enabled = true;
        t.app.keys.active = true;
        t.app.ui.keys.step_bindings.learn(StepControl::Rest, StepBinding::Cc(20));
        let cursor = t.app.keys.step.cursor;
        t.app.keys.step_pin = Some(100);
        if os_dialog {
            t.app.services.pick_open = Some(Box::new(|_, _| None));
            assert!(t.app.os_pick_open("session.open", None).is_none());
            t.app.keys.step_test_played = vec![(P::Control { cc: 20, value: 127 }, 50)];
            t.frames(2);
        } else {
            t.app.about.open = true;
            t.frames(3);
            t.app.step_message_at(StepBinding::Cc(20), 127, 100);
            t.app.about.open = false;
            t.frames(3);
        }
        // The controller keeps streaming high values after the dialog.
        t.app.keys.step_pin = Some(1000);
        t.app.step_message_at(StepBinding::Cc(20), 126, 1000);
        t.app.keys.step_pin = Some(1800);
        t.frames(2);
        assert_eq!(t.app.keys.step.cursor, cursor, "os dialog {os_dialog}: a streamed value after the dialog is not a fresh press");
        t.app.step_message_at(StepBinding::Cc(20), 0, 1900);
        t.app.step_message_at(StepBinding::Cc(20), 127, 2000);
        t.app.keys.step_pin = Some(2800);
        t.frames(2);
        assert_ne!(t.app.keys.step.cursor, cursor, "os dialog {os_dialog}: an up and a press act");
    }
}
