//! A take's last event at a FIXED right edge (#808; ADR 0026 amendment 2026-12-13). The maintainer
//! decided: "One tick early. Preserve the performance rather than silently dropping the note. This
//! applies only to events genuinely performed before the boundary." An eligible recorded note-on
//! or controller whose ordinarily rounded tick the resulting clip's fixed edge excludes (a
//! punch-out, a lap's end, the end of a cycle the pass did not reach, a following clip, an
//! overdub's protected edge) is stored on the preceding tick when that tick is playable inside its
//! recording interval. An already playable tick never moves, nothing moves more than one tick, an
//! event at or after the boundary is never pulled inside, and an event with no permitted tick is
//! kept where it rounds and reported. The tests assert what plays.
//!
//! Eligibility (the record, settled): "An otherwise eligible event qualifies for the one-tick move
//! only if its own placed position, calculated under the take's placement reference before tick
//! rounding, is strictly before the fixed boundary in the same time reference. An event placed at
//! or after that boundary is never pulled back inside it." Placement reference: these tests run
//! under this base's only one, the event's capture offset from the latch placed as is (session
//! sample = latch + offset); ADR 0073's references are not on this base. The builder decides on
//! the placed position before rounding, so the rule carries over when placement changes.
#![allow(clippy::unwrap_used)]

use super::playback_tests::{ccs, played, spans};
use super::*;
use crate::Engine;
use serde_json::json;

const T: TrackId = TrackId(1);

fn ev(offset: Samples, msg: Msg) -> RecEvent {
    RecEvent { track: T, channel: 0, offset, tempo_shift: 0, msg }
}
fn on(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, Msg::NoteOn { pitch, velocity: 90 })
}
fn cc(offset: Samples, value: u8) -> RecEvent {
    ev(offset, Msg::Cc { cc: 1, value })
}
fn tempo() -> (TempoMap, SampleRate) {
    let s = transit_model::Session::default();
    (s.tempo.clone(), s.sample_rate)
}
/// A punched pass latched at 0, its punch `punch`, Stop past it.
fn punched(punch: Range) -> Cut {
    Cut { start: 0, pass: None, punch: Some(punch), stop: 50_000, count_in: Some(0) }
}
fn notes(b: &Built) -> Vec<(u8, i64, i64)> {
    b.sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect()
}
fn ctrls(b: &Built) -> Vec<(i64, i32)> {
    b.sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect()
}

/// A punch ending at 48,000 and a take in a clip of its own: the attack and controller played at
/// 47,999 round to tick 1,920, the clip's grid end. They play on tick 1,919 (47,975), the note
/// released at 48,000. Events at 48,000 and 48,001 are outside the punch and are neither stored
/// nor pulled inside.
#[test]
fn an_attack_and_controller_just_before_a_punch_out_play_one_tick_early() {
    let (tempo, sr) = tempo();
    let events = [on(1_000, 50), cc(47_999, 7), on(47_999, 60), cc(48_000, 8), on(48_000, 61), cc(48_001, 9), on(48_001, 62)];
    let (built, _) = build_laps(&tempo, sr, &events, &punched(Range::new(0, 48_000)), None, 50_000);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(0, 48_000));
    assert_eq!(notes(&built[0]), vec![(50, 40, 1_880), (60, 1_919, 1)]);
    assert_eq!(ctrls(&built[0]), vec![(1_919, 7)]);
    let got = played(&tempo, &built);
    assert_eq!((spans(&got, 60), ccs(&got, 7)), (vec![(47_975, 48_000)], vec![47_975]), "{got:?}");
    assert_eq!((spans(&got, 61), spans(&got, 62), ccs(&got, 8), ccs(&got, 9)), (vec![], vec![], vec![], vec![]), "nothing at or past the punch-out");
}

/// An off-grid fixed edge whose grid end is past the ordinary tick: punch-out at 48,020, grid end
/// 48,020. Events at 47,990 and 48,010 round to tick 1,920 (48,000), which plays: they stay there,
/// although the next tick (48,025) is past the boundary.
#[test]
fn an_already_playable_tick_at_a_fixed_edge_is_not_moved() {
    let (tempo, sr) = tempo();
    let (built, _) = build_laps(&tempo, sr, &[on(47_990, 60), cc(48_010, 7)], &punched(Range::new(0, 48_020)), None, 50_000);
    assert_eq!(built[0].range, Range::new(0, 48_020));
    assert_eq!((notes(&built[0]), ctrls(&built[0])), (vec![(60, 1_920, 1)], vec![(1_920, 7)]));
    let got = played(&tempo, &built);
    assert_eq!((spans(&got, 60), ccs(&got, 7)), (vec![(48_000, 48_020)], vec![48_000]), "{got:?}");
}

/// Several controller writes and an attack collapse onto one tick: the writes keep their order (the
/// later value wins), the attack plays once, nothing is delivered twice.
#[test]
fn controller_writes_collapsing_onto_the_early_tick_keep_their_order() {
    let (tempo, sr) = tempo();
    let events = [cc(47_980, 10), cc(47_990, 20), on(47_999, 60), cc(47_999, 30)];
    let (built, _) = build_laps(&tempo, sr, &events, &punched(Range::new(0, 48_000)), None, 50_000);
    assert_eq!(ctrls(&built[0]), vec![(1_919, 10), (1_919, 20), (1_919, 30)]);
    let got = played(&tempo, &built);
    let writes: Vec<(Samples, u8)> = got.iter().filter(|(_, m)| m[0] & 0xF0 == 0xB0 && m[1] == 1).map(|(at, m)| (*at, m[2])).collect();
    assert_eq!(writes, vec![(47_975, 10), (47_975, 20), (47_975, 30)]);
    assert_eq!(spans(&got, 60), vec![(47_975, 48_000)]);
}

/// A recording interval with no playable tick (a punch from 48,000 to 48,010: its grid starts and
/// ends on tick 1,920): the attack is kept where it rounds, sends nothing, and is reported.
#[test]
fn an_event_with_no_playable_tick_is_kept_and_reported() {
    let (tempo, sr) = tempo();
    let (built, _) = build_laps(&tempo, sr, &[on(48_005, 60)], &punched(Range::new(48_000, 48_010)), None, 50_000);
    assert_eq!(built[0].range, Range::new(48_000, 48_010));
    assert_eq!(notes(&built[0]), vec![(60, 0, 1)]);
    assert_eq!(spans(&played(&tempo, &built), 60), vec![]);
    // Placed on a track, the pass says so.
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "midi"})).unwrap();
    let t = e.session().tracks[0].id;
    let plan = Recording { end: Some(50_000), count_in: Some(0), rate: 48_000, punch: Some(Range::new(48_000, 48_010)), ..Recording::new(0) };
    let mark = e.message_pushes();
    place_midi_recording_wrapping(&mut e, &plan, &[RecEvent { track: t, ..on(48_005, 60) }], 50_000, None);
    let said = e.messages_since(mark).to_vec();
    assert_eq!(said, vec![unplayable_note(1)], "{said:?}");
}

/// The same punch merged into a clip that runs past it: the punch-out is not the clip's edge, the
/// merged clip plays tick 1,920, so the attack and controller stay there.
#[test]
fn a_punch_merged_into_a_longer_clip_keeps_ordinary_rounding() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "midi"})).unwrap();
    let t = e.session().tracks[0].id;
    let id = {
        let s = e.session_mut();
        let id = s.new_clip_id();
        assert!(crate::edit::place_clip(s, t, transit_model::Clip::midi(id, "old", 0, 96_000, Sequence::default())));
        id
    };
    let plan = Recording { end: Some(50_000), count_in: Some(0), rate: 48_000, punch: Some(Range::new(0, 48_000)), ..Recording::new(0) };
    let events: Vec<RecEvent> = [on(1_000, 50), cc(47_999, 7), on(47_999, 60)].iter().map(|e| RecEvent { track: t, ..*e }).collect();
    let ids = place_midi_recording_wrapping(&mut e, &plan, &events, 50_000, None);
    assert_eq!(ids, vec![id], "an overdub");
    let mut copy = e.session().clone();
    copy.track_mut(t).unwrap().midi_output = transit_model::MidiOutput::External {
        port: transit_model::MidiOutPort::default(),
        channel: transit_model::MidiOutChannel::AsRecorded,
        offset_ms: 0.0,
    };
    let mut got = Vec::new();
    let mut pos = 0;
    while pos < 96_000 {
        transit_mix::external_midi_events(&copy, copy.track(t).unwrap(), pos, 512, false, |m| {
            got.push((pos + i64::try_from(m.offset).unwrap(), m.message().to_vec()))
        });
        pos += 512;
    }
    assert_eq!((spans(&got, 60).first().map(|s| s.0), ccs(&got, 7)), (Some(48_000), vec![48_000]), "{got:?}");
}

/// Eligibility is the placed position before rounding, strictly before the boundary, never the
/// rounded tick: with an off-grid punch-out at 48,010 (grid end 48,000), the pair placed at 48,009
/// is inside and plays one tick early at 47,975; the pairs placed at 48,010 and 48,011 round to
/// tick 1,920 (48,000, before the boundary) but are placed at or after it, so they are excluded.
#[test]
fn eligibility_is_the_placed_position_before_rounding_not_the_rounded_tick() {
    let (tempo, sr) = tempo();
    let events = [cc(48_009, 7), on(48_009, 60), cc(48_010, 8), on(48_010, 61), cc(48_011, 9), on(48_011, 62)];
    let (built, _) = build_laps(&tempo, sr, &events, &punched(Range::new(0, 48_010)), None, 50_000);
    assert_eq!(built[0].range, Range::new(0, 48_010));
    assert_eq!((notes(&built[0]), ctrls(&built[0])), (vec![(60, 1_919, 1)], vec![(1_919, 7)]));
    let got = played(&tempo, &built);
    assert_eq!((spans(&got, 60), ccs(&got, 7)), (vec![(47_975, 48_000)], vec![47_975]), "{got:?}");
    assert_eq!((spans(&got, 61), spans(&got, 62), ccs(&got, 8), ccs(&got, 9)), (vec![], vec![], vec![], vec![]), "placed at or after the boundary");
}

/// The report's wording (review N-7): a full sentence after the colon, singular and plural.
#[test]
fn the_unplayable_report_reads_as_sentences() {
    assert_eq!(
        unplayable_note(1),
        "1 recorded MIDI event at a punch, loop or clip edge cannot play: no tick inside the clip fits it. It is kept in the clip; extend the clip to hear it."
    );
    assert_eq!(
        unplayable_note(2),
        "2 recorded MIDI events at a punch, loop or clip edge cannot play: no tick inside the clip fits them. They are kept in the clip; extend the clip to hear them."
    );
}
