//! Editing in the part of a trimmed loop's cycle that lies before the clip's start (#988): notes there
//! have negative ticks and the piano roll shows them. An edit changes what the musician changed: a
//! pitch, a velocity or a length never moves a note in time, and a move goes as far as asked, down
//! to the start of the cycle.

use super::*;

const Q: i64 = transit_time::TICKS_PER_QUARTER;

/// A one-bar loop trimmed three quarters into bar 2, so its cycle runs from -3 to 1 quarters, open
/// in the roll with the whole cycle on screen; a note at the cycle's start (60), one a quarter
/// before the clip's start (62) and one after it (64), half a quarter each.
fn split_loop() -> T {
    let mut t = T::open();
    for (pitch, start) in [(60, 0), (62, 2 * Q), (64, 3 * Q + Q / 4)] {
        t.add(pitch, start, Q / 2);
    }
    let bar = t.loop_to_bars(0, 4);
    let s = t.app.engine.session();
    let cut = s.tempo.tick_to_samples(bar + bar * 3 / 4, s.sample_rate);
    t.app.run("edit.trim_clip", json!({"clip": t.clip.0, "start": cut})).unwrap();
    assert!(t.app.open_keys(t.clip));
    t.frames(3);
    assert_eq!(spots(&t), [(60, -3 * Q, Q / 2), (62, -Q, Q / 2), (64, Q / 4, Q / 2)]);
    t
}

/// Every note as (pitch, start, length).
fn spots(t: &T) -> Vec<(u8, i64, i64)> {
    t.notes().iter().map(|n| (n.pitch, n.start, n.length)).collect()
}

/// Select the notes of `pitches` with clicks.
fn select(t: &mut T, pitches: &[u8]) {
    for (k, pitch) in pitches.iter().enumerate() {
        let start = t.notes().iter().find(|n| n.pitch == *pitch).unwrap().start;
        // Apart enough that no two clicks read as a double-click.
        t.frames(40);
        t.click_n(mid(t.note_rect(*pitch, start)), 1, json!({"shift": k > 0}));
    }
    assert_eq!(t.selected(), pitches.len());
}

/// `edit` leaves `want`, in one undo step that undo and redo repeat exactly.
fn check(t: &mut T, what: &str, want: &[(u8, i64, i64)], edit: impl FnOnce(&mut T)) {
    let (before, undo) = (t.notes(), t.undo_len());
    edit(t);
    t.frames(2);
    assert_eq!(spots(t), want, "{what}");
    assert_eq!(t.undo_len(), undo + 1, "{what}: one undo step");
    let after = t.notes();
    t.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(t.notes(), before, "{what}: undone");
    t.app.run("edit.redo", json!({})).unwrap();
    assert_eq!(t.notes(), after, "{what}: redone");
}

const LOW: (u8, i64, i64) = (60, -3 * Q, Q / 2);
const MID: (u8, i64, i64) = (62, -Q, Q / 2);
const HIGH: (u8, i64, i64) = (64, Q / 4, Q / 2);

#[test]
fn a_pitch_key_changes_the_pitch_of_a_note_before_the_clip_start_and_not_its_time() {
    let mut t = split_loop();
    select(&mut t, &[60]);
    check(&mut t, "up a semitone", &[(61, LOW.1, LOW.2), MID, HIGH], |t| t.key("ArrowUp", json!({})));
    let mut t = split_loop();
    select(&mut t, &[60]);
    check(&mut t, "up an octave", &[(72, LOW.1, LOW.2), MID, HIGH], |t| t.key("ArrowUp", json!({"cmd": true})));
    // Notes on both sides of the clip's start together.
    let mut t = split_loop();
    select(&mut t, &[60, 62, 64]);
    check(&mut t, "all up", &[(61, LOW.1, LOW.2), (63, MID.1, MID.2), (65, HIGH.1, HIGH.2)], |t| t.key("ArrowUp", json!({})));
    // With Scale mode on (C major, one degree) the same.
    let mut t = split_loop();
    t.app.run("midi.scale_mode", json!({"clip": t.clip.0, "enabled": true, "root": 0, "scale": "major"})).unwrap();
    select(&mut t, &[60, 64]);
    check(&mut t, "a scale degree", &[(62, LOW.1, LOW.2), MID, (65, HIGH.1, HIGH.2)], |t| t.key("ArrowUp", json!({})));
}

#[test]
fn a_velocity_or_length_edit_leaves_the_time_of_a_note_before_the_clip_start() {
    let mut t = split_loop();
    select(&mut t, &[60, 64]);
    let grab = mid(t.note_rect(60, LOW.1));
    check(&mut t, "velocity", &[LOW, MID, HIGH], |t| t.drag(grab, (grab.0, grab.1 - 30.0), json!({"alt": true})));
    assert_eq!(t.notes().iter().map(|n| n.velocity).collect::<Vec<_>>(), [120, 100, 120]);
    // The right edge, half a quarter later: both of the selection grow.
    let mut t = split_loop();
    select(&mut t, &[60, 64]);
    let r = t.note_rect(60, LOW.1);
    let y = (r[1] + r[3]) / 2.0;
    let px = (Q / 2) as f32 * t.app.keys.layout.px_per_tick as f32;
    check(&mut t, "right edge", &[(60, LOW.1, Q), MID, (64, HIGH.1, Q)], |t| t.drag((r[2] - 2.0, y), (r[2] - 2.0 + px, y), json!({})));
    // The left edge of the note a quarter before the clip, a quarter earlier: its end stays.
    let mut t = split_loop();
    select(&mut t, &[62]);
    let r = t.note_rect(62, MID.1);
    let y = (r[1] + r[3]) / 2.0;
    check(&mut t, "left edge", &[LOW, (62, -2 * Q, Q / 2 + Q), HIGH], |t| t.drag((r[0] + 2.0, y), (r[0] + 2.0 - 2.0 * px, y), json!({})));
}

#[test]
fn a_move_before_the_clip_start_goes_as_far_as_asked_and_stops_at_the_cycle() {
    let mut t = split_loop();
    let step = t.app.keys_step();
    select(&mut t, &[62]);
    check(&mut t, "earlier", &[LOW, (62, MID.1 - step, MID.2), HIGH], |t| t.key("ArrowLeft", json!({})));
    let mut t = split_loop();
    select(&mut t, &[60, 62, 64]);
    let later = [(60, LOW.1 + step, LOW.2), (62, MID.1 + step, MID.2), (64, HIGH.1 + step, HIGH.2)];
    check(&mut t, "all later", &later, |t| t.key("ArrowRight", json!({})));
    // Back, and no further: the first note is at the cycle's start, and the group keeps its shape.
    t.key("ArrowLeft", json!({}));
    assert_eq!(spots(&t), [LOW, MID, HIGH]);
    let undo = t.undo_len();
    t.key("ArrowLeft", json!({}));
    assert_eq!((spots(&t), t.undo_len()), (vec![LOW, MID, HIGH], undo), "nothing moves, no undo step");
    // Dragged: two keys up and half a quarter later, one note and then a group.
    for (pitches, want) in
        [(&[60][..], [(62, LOW.1 + Q / 2, LOW.2), MID, HIGH]), (&[60, 64][..], [(62, LOW.1 + Q / 2, LOW.2), MID, (66, HIGH.1 + Q / 2, HIGH.2)])]
    {
        let mut t = split_loop();
        select(&mut t, pitches);
        let from = t.at((LOW.1 + Q / 4) as f64, 60);
        let to = t.at((LOW.1 + Q / 4 + Q / 2) as f64, 62);
        check(&mut t, "dragged", &want, |t| t.drag(from, to, json!({})));
    }
    // Straight up: no time asked for, none given.
    let mut t = split_loop();
    select(&mut t, &[60, 64]);
    let from = t.at((LOW.1 + Q / 4) as f64, 60);
    let to = t.at((LOW.1 + Q / 4) as f64, 63);
    check(&mut t, "dragged up", &[(63, LOW.1, LOW.2), MID, (67, HIGH.1, HIGH.2)], |t| t.drag(from, to, json!({})));
}

#[test]
fn a_copy_of_a_note_before_the_clip_start_lands_where_it_is_put() {
    // Duplicate: right after the selection, on the grid.
    let mut t = split_loop();
    let step = t.app.keys_step();
    let by = (Q / 2 + step - 1) / step * step;
    select(&mut t, &[60]);
    check(&mut t, "duplicate", &[LOW, (60, LOW.1 + by, LOW.2), MID, HIGH], |t| t.key("D", json!({"cmd": true})));
    // Ctrl-drag, a quarter later and two keys up, and then of notes on both sides of the start.
    for (pitches, want) in [
        (&[60][..], vec![LOW, (62, LOW.1 + Q, LOW.2), MID, HIGH]),
        (&[60, 64][..], vec![LOW, (62, LOW.1 + Q, LOW.2), MID, HIGH, (66, HIGH.1 + Q, HIGH.2)]),
    ] {
        let mut t = split_loop();
        select(&mut t, pitches);
        let from = t.at((LOW.1 + Q / 4) as f64, 60);
        let to = t.at((LOW.1 + Q / 4 + Q) as f64, 62);
        check(&mut t, "copied by a drag", &want, |t| t.drag(from, to, json!({"cmd": true})));
    }
}

/// Quantize's preview shows where the notes will be: a note on the first tick of a cycle that starts
/// between grid lines stays there, in the outlines and after Apply (#991).
#[test]
fn the_quantize_preview_stops_at_the_cycle_as_the_edit_does() {
    let mut t = T::open();
    t.add(60, 0, Q / 2);
    t.add(62, 2 * Q, Q / 2);
    let bar = t.loop_to_bars(0, 4);
    let s = t.app.engine.session();
    let cut = s.tempo.tick_to_samples(bar + bar * 7 / 16, s.sample_rate);
    t.app.run("edit.trim_clip", json!({"clip": t.clip.0, "start": cut})).unwrap();
    assert!(t.app.open_keys(t.clip));
    t.frames(3);
    t.click(mid(t.app.keys.layout.quantize));
    assert!(t.app.keys.quantize_open);
    t.app.ui.keys.quantize.grid_ticks = Q;
    t.frames(2);
    let preview: Vec<_> = t.app.keys.layout.quantize_preview.iter().map(|n| (n.pitch, n.start, n.length)).collect();
    assert_eq!(preview, [(60, -7 * Q / 4, Q / 2), (62, 0, Q / 2)]);
    t.click(mid(t.app.keys.layout.quantize_apply));
    assert_eq!(spots(&t), preview, "Apply leaves what the preview showed");
}

/// A double-click on the part of the cycle before the clip's start draws a note there, as it does
/// after the start: with one clip open, and with another open beside it (#992).
#[test]
fn a_double_click_draws_a_note_anywhere_in_the_cycle() {
    for several in [false, true] {
        let mut t = split_loop();
        if several {
            let s = t.app.engine.session();
            let (a, b) = (s.tempo.tick_to_samples(12 * Q, s.sample_rate), s.tempo.tick_to_samples(16 * Q, s.sample_rate));
            let track = t.app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
            let other = t.app.run("midi.new_clip", json!({"tracks": [track], "start": a, "end": b})).unwrap()["clip"].as_u64().unwrap();
            t.app.run("edit.select", json!({"clips": [t.clip.0, other]})).unwrap();
            assert!(t.app.open_keys(t.clip));
            t.frames(3);
            assert_eq!(t.app.keys.layout.clips.len(), 2);
        }
        let step = t.app.keys_step();
        let undo = t.undo_len();
        t.frames(40);
        t.click_n(t.at((-2 * Q + step / 3) as f64, 66), 2, json!({}));
        assert_eq!(spots(&t), [LOW, (66, -2 * Q, step), MID, HIGH], "several open {several}: {}", t.app.status);
        assert_eq!(t.undo_len(), undo + 1);
        let sounds = {
            let s = t.app.engine.session();
            let c = s.find_clip(t.clip).unwrap().1;
            transit_mix::clip_note_ons(s, t.track, c.start, c.length as usize).iter().filter(|(_, key)| *key == 66).count()
        };
        assert_eq!(sounds, 2, "it plays in every repeat");
        // Before the cycle nothing plays, and nothing is drawn.
        let first = spots(&t);
        t.app.keys.scroll = (-4 * Q) as f64;
        t.frames(41);
        t.click_n(t.at((-3 * Q - step) as f64, 66), 2, json!({}));
        assert_eq!(spots(&t), first, "several open {several}: before the cycle");
    }
}

/// Off the grid, a double-click on the cycle's first part of a cell draws at the cycle's start.
#[test]
fn a_note_drawn_in_the_cell_the_cycle_starts_in_starts_with_the_cycle() {
    let mut t = T::open();
    let bar = t.loop_to_bars(0, 4);
    let s = t.app.engine.session();
    let cut = s.tempo.tick_to_samples(bar + bar * 7 / 16 + 10, s.sample_rate);
    t.app.run("edit.trim_clip", json!({"clip": t.clip.0, "start": cut})).unwrap();
    assert!(t.app.open_keys(t.clip));
    t.frames(3);
    let lo = t.app.keys.layout.loop_cycle.unwrap().0;
    let step = t.app.keys_step();
    assert_ne!(lo % step, 0, "the cycle starts between grid lines");
    t.click_n(t.at((lo + 4) as f64, 66), 2, json!({}));
    assert_eq!(spots(&t), [(66, lo, step)]);
}

/// The preview of a note near the end of the cycle stops short of it, as the edit does (#991).
#[test]
fn the_quantize_preview_stops_before_the_end_of_the_cycle_as_the_edit_does() {
    let mut t = T::open();
    let bar = t.clip_ticks();
    t.add(60, 0, Q / 2);
    t.add(62, bar - Q / 8, Q / 8);
    t.loop_to_bars(0, 4);
    let before = spots(&t);
    t.click(mid(t.app.keys.layout.quantize));
    t.app.ui.keys.quantize.grid_ticks = Q;
    t.frames(2);
    let preview: Vec<_> = t.app.keys.layout.quantize_preview.iter().map(|n| (n.pitch, n.start, n.length)).collect();
    assert_eq!(preview, [(60, 0, Q / 2), (62, bar - 1, Q / 8)]);
    let undo = t.undo_len();
    t.click(mid(t.app.keys.layout.quantize_apply));
    assert_eq!(spots(&t), preview, "Apply leaves what the preview showed");
    assert_eq!(t.undo_len(), undo + 1);
    t.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(spots(&t), before);
}
