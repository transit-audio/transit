//! ADR 0073 rule 3.13 with a nonzero shift (a HEARD MIDI take, `s` = 960): the press lead's pieces
//! are walked back by the track's own shift (per track, because shifts are per track), every press
//! event lands at its captured position less `s` through them, in its own piece's take when that
//! piece is apart (S5-3), and the linear fallback is placed less `s` (S5-5).
#![allow(clippy::unwrap_used)]

use super::*;
use crate::take_placement::{LeadPiece, PassPress, TrackPieces, TrackShift};

const S: Samples = 960;

fn on(track: TrackId, offset: Samples, pitch: u8) -> RecEvent {
    RecEvent { track, channel: 0, offset, tempo_shift: 0, msg: Msg::NoteOn { pitch, velocity: 90 } }
}
fn off(track: TrackId, offset: Samples, pitch: u8) -> RecEvent {
    RecEvent { track, channel: 0, offset, tempo_shift: 0, msg: Msg::NoteOff { pitch, velocity: 0 } }
}

/// Each built clip of `track` through `prepare`: (range start, note starts on the timeline), with
/// what was said.
fn placed(plan: &Recording, events: &[RecEvent], shifts: &[TrackShift]) -> (Vec<(TrackId, Samples, Vec<Samples>)>, Vec<String>) {
    let mut e = crate::Engine::default();
    e.execute("track.new", &serde_json::json!({"kind": "midi"})).unwrap();
    e.execute("track.new", &serde_json::json!({"kind": "midi"})).unwrap();
    let prepared = prepare(&mut e, plan, events, &[], 4_800, plan.cycle, Shifts(shifts));
    let s = e.session();
    let clips = prepared
        .built
        .iter()
        .map(|b| {
            let base = s.tempo.samples_to_ticks(b.range.start, s.sample_rate);
            (b.track, b.range.start, b.sequence.notes.iter().map(|n| s.tempo.tick_to_samples(base + n.start, s.sample_rate)).collect())
        })
        .collect();
    (clips, prepared.said.clone())
}

/// Position `x` as a note placed there reads back: on the session's tick grid (25 samples a tick).
fn grid(x: Samples) -> Samples {
    let s = transit_model::Session::default();
    s.tempo.tick_to_samples(s.tempo.samples_to_ticks(x, s.sample_rate), s.sample_rate)
}

fn tracks() -> (TrackId, TrackId) {
    let mut e = crate::Engine::default();
    e.execute("track.new", &serde_json::json!({"kind": "midi"})).unwrap();
    e.execute("track.new", &serde_json::json!({"kind": "midi"})).unwrap();
    (e.session().tracks[0].id, e.session().tracks[1].id)
}

/// S5-3, rule 3.13's wrap at `s` = 960: cycle [48,000, 96,000), latch at 49,200, pressed 1,000
/// before it. The lead's frames presented 48,200 to 49,200; less 960 through the history they lie at
/// 95,240 to 96,000 (the lap before) and 48,000 to 48,240, which runs on into the take placed from
/// 48,240. A note captured 900 before the latch lands at 95,340 in the lead's own take; one captured
/// 100 before it at 48,140 in lap 0's; one captured 500 after it at 48,740. Control (the pieces'
/// windows in captured offsets, the defect): the note in the apart piece is lost.
#[test]
fn a_heard_press_note_in_the_lap_before_lands_in_its_own_take_less_the_shift() {
    let (k, _) = tracks();
    let press = PassPress::new(vec![LeadPiece { at: 95_240, len: 760 }, LeadPiece { at: 48_000, len: 240 }]);
    let plan = Recording { count_in: Some(0), punch_in: true, press: Some(press), cycle: Some(Range::new(48_000, 96_000)), ..Recording::new(49_200) };
    let events = [on(k, -900, 60), off(k, -850, 60), on(k, -100, 62), off(k, 100, 62), on(k, 500, 64), off(k, 600, 64)];
    let (clips, _) = placed(&plan, &events, &[TrackShift { track: k, shift: S }]);
    let lead = clips.iter().find(|c| c.1 == 95_240).unwrap_or_else(|| panic!("the lead's own take: {clips:?}"));
    assert_eq!(lead.2, vec![grid(95_340)], "{clips:?}");
    let lap0 = clips.iter().find(|c| c.1 == 48_000).unwrap_or_else(|| panic!("lap 0 from the lead's last piece: {clips:?}"));
    assert_eq!(lap0.2, vec![grid(48_140), grid(48_740)], "{clips:?}");
}

/// S5-3's second half: a press piece apart from the take (it does not run on into it) keeps its
/// events visible in its own take at `s` = 960, never as the take's hidden lead: a note captured 900
/// before the latch at 48,100 in a lead walked to [95,000, 96,000) lands at 95,100. What was captured
/// in `[0, s)` stays the take's hidden lead (rule 3.5).
#[test]
fn a_heard_press_piece_apart_from_the_take_keeps_its_notes_visible() {
    let (k, _) = tracks();
    let plan = Recording {
        count_in: Some(0),
        punch_in: true,
        press: Some(PassPress::new(vec![LeadPiece { at: 95_000, len: 1_000 }])),
        ..Recording::new(48_100)
    };
    let events = [on(k, -900, 60), off(k, -850, 60), on(k, 2_000, 64), off(k, 2_100, 64)];
    let (clips, _) = placed(&plan, &events, &[TrackShift { track: k, shift: S }]);
    assert!(clips.contains(&(k, 95_000, vec![grid(95_100)])), "the press note in its own take: {clips:?}");
    assert!(clips.contains(&(k, 48_100, vec![grid(48_100 + 2_000 - S)])), "the take from the latch: {clips:?}");
}

/// S5-5: pieces that disagree with their length fall back to one linear piece from the earliest
/// press event, placed less the track's shift: a note captured 500 before the latch at 48,000 lands
/// at 46,540 (48,000 − 500 − 960), in one clip with the take (it runs on into it), said estimated.
#[test]
fn the_linear_fallback_of_a_heard_press_is_placed_less_the_shift() {
    let (k, _) = tracks();
    let bad = PassPress { pieces: vec![LeadPiece { at: 47_000, len: 900 }], len: 1_000, press_lost: false, shifted: Vec::new() };
    let plan = Recording { count_in: Some(0), punch_in: true, press: Some(bad), ..Recording::new(48_000) };
    let events = [on(k, -500, 60), off(k, 500, 60), on(k, 2_000, 64), off(k, 2_100, 64)];
    let (clips, said) = placed(&plan, &events, &[TrackShift { track: k, shift: S }]);
    assert_eq!(clips, vec![(k, 46_540, vec![grid(46_540), grid(48_000 + 2_000 - S)])], "one clip from the press event less the shift");
    assert_eq!(said.iter().filter(|m| *m == crate::take_origin::ESTIMATED).count(), 1, "said once");
}

/// The coordinator's ruling 2 (2026-12-18): in a mixed pass the press pieces are per track. Keys is
/// HEARD (`s` = 960, its own pieces walked back by it), Pads at 0 (the pass's pieces): pressed 1,000
/// before the latch at 48,000, each track's press note captured 500 before the latch lands 500 into
/// its own lead: Keys at 46,540, Pads at 47,500, each in one clip with its take.
#[test]
fn a_mixed_pass_places_each_tracks_press_lead_by_its_own_shift() {
    let (keys, pads) = tracks();
    let press = PassPress {
        shifted: vec![TrackPieces { track: keys, pieces: vec![LeadPiece { at: 47_000 - S, len: 1_000 }] }],
        ..PassPress::new(vec![LeadPiece { at: 47_000, len: 1_000 }])
    };
    let plan = Recording { count_in: Some(0), punch_in: true, press: Some(press), ..Recording::new(48_000) };
    let events = [on(keys, -500, 60), off(keys, 500, 60), on(pads, -500, 62), off(pads, 500, 62)];
    let (clips, said) = placed(&plan, &events, &[TrackShift { track: keys, shift: S }, TrackShift { track: pads, shift: 0 }]);
    assert_eq!(clips, vec![(keys, 47_000 - S, vec![grid(47_500 - S)]), (pads, 47_000, vec![grid(47_500)])], "each by its own shift");
    assert!(!said.iter().any(|m| m == crate::take_origin::ESTIMATED), "both agree: nothing estimated");
    let back: PassPress = serde_json::from_str(&serde_json::to_string(plan.press.as_ref().unwrap()).unwrap()).unwrap();
    assert_eq!(Some(&back), plan.press.as_ref(), "the per-track pieces survive the plan's serialization");
    let plain = serde_json::to_string(&PassPress::new(vec![LeadPiece { at: 47_000, len: 1_000 }])).unwrap();
    assert!(!plain.contains("shifted"), "absent from a press without a shifted track: {plain}");
}
