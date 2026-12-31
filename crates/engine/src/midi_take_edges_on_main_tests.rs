//! The last-event rules (#808; ADR 0026 amendment 2026-12-13) where they meet placement as main
//! has it (ADR 0069 U1b): a take over a looped clip is never merged into it, the S2 entry events
//! are generated after the one-tick move, the S3 restore of a merged take sits at the take's
//! recorded end. Also: a same-pitch retrigger at the moved tick, and both rules at 44.1 kHz.
//! Playback is read through the external-MIDI schedule, as in `midi_take_playback_tests.rs`.
#![allow(clippy::unwrap_used)]

use super::playback_tests::{ccs, played, played_in, spans};
use super::*;
use crate::Engine;
use serde_json::json;
use transit_midi::{CtrlEvent, CtrlKind};
use transit_model::{ClipLoop, MidiOutChannel, MidiOutPort, MidiOutput};

fn ev(track: TrackId, offset: Samples, msg: Msg) -> RecEvent {
    RecEvent { track, channel: 0, offset, tempo_shift: 0, msg }
}
fn on(track: TrackId, offset: Samples, pitch: u8) -> RecEvent {
    ev(track, offset, Msg::NoteOn { pitch, velocity: 90 })
}
fn off(track: TrackId, offset: Samples, pitch: u8) -> RecEvent {
    ev(track, offset, Msg::NoteOff { pitch, velocity: 0 })
}
fn cc(track: TrackId, offset: Samples, value: u8) -> RecEvent {
    ev(track, offset, Msg::Cc { cc: 1, value })
}
fn midi_engine() -> (Engine, TrackId) {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "midi"})).unwrap();
    let t = e.session().tracks[0].id;
    (e, t)
}
fn plan(end: Samples, punch: Option<Range>) -> Recording {
    Recording { end: Some(end), count_in: Some(0), rate: 48_000, punch, ..Recording::new(0) }
}
/// An existing MIDI clip on `t` with `notes` and `ctrls`, looped over its first `looped` samples.
fn existing(e: &mut Engine, t: TrackId, start: Samples, len: Samples, notes: Vec<Note>, ctrls: Vec<CtrlEvent>, looped: Option<Samples>) -> ClipId {
    let s = e.session_mut();
    let id = s.new_clip_id();
    let mut clip = Clip::midi(id, "old", start, len, Sequence { notes: notes.into(), ctrls });
    clip.looping = looped.map(|end| ClipLoop { start: 0, end });
    assert!(crate::edit::place_clip(s, t, clip));
    id
}
fn note(pitch: u8, start: i64, length: i64) -> Note {
    Note { pitch, velocity: 90, release_velocity: 64, channel: 0, start, length }
}
fn modulation(tick: i64, value: i32) -> CtrlEvent {
    CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(1), value }
}
/// Place a pass on the engine as the host does (`io::place_pass`), with a live snapshot `held`.
fn place(e: &mut Engine, plan: &Recording, events: &[RecEvent], held: &[Held], stop: Samples) -> Vec<ClipId> {
    let midi = crate::io::MidiPass { shifts: Default::default(), plan, events, stop, wrap: None, held };
    match crate::io::place_pass(e, plan, Vec::new(), false, Some(midi)).midi {
        crate::io::MidiOutcome::Placed(ids) => ids,
        _ => Vec::new(),
    }
}
/// What clip `id` alone plays, sent to an external port, over three seconds.
fn played_clip(e: &Engine, t: TrackId, id: ClipId) -> Vec<(Samples, Vec<u8>)> {
    let mut copy = e.session().clone();
    let track = copy.track_mut(t).unwrap();
    for p in &mut track.playlists {
        p.clips.retain(|c| c.id == id);
    }
    let active = track.playlists.iter().position(|p| !p.clips.is_empty()).unwrap();
    track.active_playlist = active;
    track.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::AsRecorded, offset_ms: 0.0 };
    played_in(&copy, t, 0, 144_000)
}
/// What the track plays as placed, over three seconds.
fn played_track(e: &Engine, t: TrackId) -> Vec<(Samples, Vec<u8>)> {
    let mut copy = e.session().clone();
    copy.track_mut(t).unwrap().midi_output =
        MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::AsRecorded, offset_ms: 0.0 };
    played_in(&copy, t, 0, 144_000)
}

/// Review L-1.1: main's placement never merges a take into a validly looped clip (ADR 0069 4.1);
/// the last-event rules decide the take's edge from the clip it ends up in, so they must not
/// read the looped clip as an overdub destination. A punch ending at 48,000 over a looped clip
/// running to 96,000: the take is a clip of its own ending at the punch-out, and its attack and
/// controller at 47,999 play one tick early there (not left on the excluded tick as if the looped
/// clip's end were the edge).
#[test]
fn a_punch_over_a_looped_clip_plays_its_last_event_one_tick_early_in_its_own_clip() {
    let (mut e, t) = midi_engine();
    let old = existing(&mut e, t, 0, 96_000, vec![note(40, 10, 10)], Vec::new(), Some(24_000));
    let events = [on(t, 1_000, 50), off(t, 2_000, 50), cc(t, 47_999, 7), on(t, 47_999, 60)];
    let ids = place(&mut e, &plan(50_000, Some(Range::new(0, 48_000))), &events, &[], 50_000);
    assert_eq!(ids.len(), 1);
    assert_ne!(ids[0], old, "never merged into a looped clip");
    let got = played_clip(&e, t, ids[0]);
    assert_eq!((spans(&got, 60), ccs(&got, 7)), (vec![(47_975, 48_000)], vec![47_975]), "{got:?}");
}

/// Review L-1.1: an unpunched take over a looped clip that ends inside the take's extent: the
/// looped clip is not an overdub destination, so its material bounds nothing (it is not hidden
/// material of a destination) and the take runs through its last attack's next tick.
#[test]
fn a_take_over_a_looped_clip_is_not_bounded_by_the_looped_clips_hidden_material() {
    let (mut e, t) = midi_engine();
    existing(&mut e, t, 0, 48_010, vec![note(40, 10, 10), note(72, 1_920, 1)], Vec::new(), Some(24_000));
    let ids = place(&mut e, &plan(48_006, None), &[on(t, 48_005, 60)], &[], 47_936);
    assert_eq!(ids.len(), 1);
    let take = e.session().track(t).unwrap().clips().iter().find(|c| c.id == ids[0]).map(|c| (c.start, c.end()));
    assert_eq!(take, Some((0, 48_025)));
    assert_eq!(spans(&played_clip(&e, t, ids[0]), 60), vec![(48_000, 48_025)]);
}

/// Review L-1.2: S2's entry events are generated after the one-tick move, so they are never
/// moved or counted. A punch from 48,000 to 48,010 has no playable tick: its one recorded attack
/// is kept and reported once; the entry controller the live snapshot gives it is written at the
/// piece's first tick and is not part of the report.
#[test]
fn entry_events_are_generated_after_the_move_and_never_counted() {
    let (mut e, t) = midi_engine();
    let held = [Held { track: t, channel: 0, msg: Msg::Cc { cc: 1, value: 33 }, order: 1 }];
    let mark = e.message_pushes();
    let ids = place(&mut e, &plan(50_000, Some(Range::new(48_000, 48_010))), &[on(t, 48_005, 60)], &held, 50_000);
    assert_eq!(ids.len(), 1);
    let clip = e.session().track(t).unwrap().clips().iter().find(|c| c.id == ids[0]).unwrap().clone();
    let ClipContent::Midi { sequence } = &clip.content else { panic!() };
    assert_eq!(sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect::<Vec<_>>(), vec![(0, 33)], "the entry event at the first tick");
    assert_eq!(e.messages_since(mark).to_vec(), vec![unplayable_note(1)], "the recorded attack alone is reported");
}

/// Review L-1.3, the record's merged-punch row (ADR 0026 amendment 2026-12-13): a punch ending at
/// 48,000 merged into a clip running past 48,025. The attack and controller at 47,999 stay at
/// 48,000 (the merged clip plays that tick), the controller's value acts there, and its S3 restore
/// is suppressed (ADR 0069 S3, Rounding: "A take event within half a tick before `e` lands on the
/// tick of `e`; in a merged clip it is then the clip's own event of its kind there and suppresses
/// that kind's restore (the take's value acts at `e`)").
#[test]
fn a_merged_punch_keeps_its_last_controller_at_the_punch_out_and_suppresses_its_restore() {
    let (mut e, t) = midi_engine();
    let old = existing(&mut e, t, 0, 96_000, vec![note(40, 2_400, 100)], vec![modulation(0, 10)], None);
    let events = [cc(t, 47_999, 7), on(t, 47_999, 60)];
    let ids = place(&mut e, &plan(50_000, Some(Range::new(0, 48_000))), &events, &[], 50_000);
    assert_eq!(ids, vec![old], "an overdub");
    let got = played_track(&e, t);
    let writes: Vec<(Samples, u8)> = got.iter().filter(|(_, m)| m[0] & 0xF0 == 0xB0 && m[1] == 1).map(|(at, m)| (*at, m[2])).collect();
    assert_eq!(writes, vec![(0, 10), (48_000, 7)], "the take's value acts at the punch-out, no restore of 10: {got:?}");
    assert_eq!(spans(&got, 60).first().map(|s| s.0), Some(48_000));
}

/// Review L-1.3: S3's `e` is where the piece ends, "min(p1, the pass's end), the same range the
/// take builder cuts by" (ADR 0069 4.3), not the clip extent added to play the last event. An
/// unpunched take merged into a longer clip, its last controller at 48,000 (pass end 48,001, the
/// tick of `e` 1,920): the take's value acts at `e` and the restore is suppressed, as at the
/// punch-out above. A restore at the extent (48,025) would put the old value back one tick later.
#[test]
fn a_merged_takes_restore_sits_at_its_recorded_end_not_at_the_extent() {
    let (mut e, t) = midi_engine();
    let old = existing(&mut e, t, 0, 96_000, vec![note(40, 2_400, 100)], vec![modulation(0, 10)], None);
    let ids = place(&mut e, &plan(48_001, None), &[cc(t, 48_000, 7), on(t, 48_000, 60)], &[], 47_936);
    assert_eq!(ids, vec![old], "an overdub");
    let got = played_track(&e, t);
    let writes: Vec<(Samples, u8)> = got.iter().filter(|(_, m)| m[0] & 0xF0 == 0xB0 && m[1] == 1).map(|(at, m)| (*at, m[2])).collect();
    assert_eq!(writes, vec![(0, 10), (48_000, 7)], "{got:?}");
}

/// Review N-6: a same-pitch note released on the edge's tick (its release clamped to the edge)
/// and the next attack of that pitch moved one tick early under it: the moved attack retriggers
/// at 47,975 and both notes end at the edge. Without the move the second attack was silent.
#[test]
fn a_same_pitch_attack_moved_under_a_held_note_retriggers_and_both_end_at_the_edge() {
    let (tempo, sr) = (transit_model::Session::default().tempo, transit_model::Session::default().sample_rate);
    let t = TrackId(1);
    let c = Cut { start: 0, pass: None, punch: Some(Range::new(0, 48_000)), stop: 50_000, count_in: Some(0) };
    let events = [on(t, 47_900, 60), off(t, 47_995, 60), on(t, 47_999, 60)];
    let (built, _) = build_laps(&tempo, sr, &events, &c, None, 50_000);
    let got = played(&tempo, &built);
    let at =
        |status: u8| got.iter().filter(|(_, m)| m[0] & 0xF0 == status && m[1] == 60 && (status == 0x80 || m[2] > 0)).map(|g| g.0).collect::<Vec<_>>();
    assert_eq!((at(0x90), at(0x80)), (vec![47_900, 47_975], vec![48_000, 48_000]), "{got:?}");
}

/// Review N-4: both rules at 44.1 kHz (22.97 samples a tick at 120 bpm). Free edge: an attack and
/// a controller on every sample of a tick's span, the Stop lagging, play on their tick. Fixed
/// edge: a punch ending at 44,100 (tick 1,920 exactly); the pair at 44,099 rounds onto it and
/// plays one tick early, on tick 1,919 (44,077), released at 44,100.
#[test]
fn both_rules_hold_at_44_1_khz() {
    let tempo = transit_model::Session::default().tempo;
    let sr = SampleRate::new(44_100).unwrap();
    let t = TrackId(1);
    let mut silent = Vec::new();
    for p in 0..24 {
        let e = 44_100 + p;
        let at = tempo.tick_to_samples(tempo.samples_to_ticks(e, sr), sr);
        let free = Cut { start: 0, pass: None, punch: None, stop: e - 64, count_in: Some(0) };
        let (built, _) = build_laps(&tempo, sr, &[on(t, e, 60), cc(t, e, 33)], &free, None, e + 1);
        let got = super::playback_tests::played_at(&tempo, sr, &built);
        if spans(&got, 60).first().map(|s| s.0) != Some(at) || ccs(&got, 33) != vec![at] {
            silent.push((p, built[0].range, got));
        }
    }
    assert!(silent.is_empty(), "{silent:?}");
    let fixed = Cut { start: 0, pass: None, punch: Some(Range::new(0, 44_100)), stop: 50_000, count_in: Some(0) };
    let (built, _) = build_laps(&tempo, sr, &[on(t, 1_000, 50), off(t, 2_000, 50), cc(t, 44_099, 7), on(t, 44_099, 60)], &fixed, None, 50_000);
    assert_eq!(tempo.tick_to_samples(1_920, sr), 44_100);
    let got = super::playback_tests::played_at(&tempo, sr, &built);
    assert_eq!((spans(&got, 60), ccs(&got, 7)), (vec![(44_077, 44_100)], vec![44_077]), "{got:?}");
}
