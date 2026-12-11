//! ADR 0069 section 4.3, "Pedals at the edges", at the effective end of a MIDI take merged into an
//! existing clip (installment U1: every placed MIDI piece, also of a pass with no punch range, a
//! punch-in on the fly ended by Record or Stop).
//!
//! A switch pedal (sustain CC 64, sostenuto CC 66, soft CC 67; down at a value of 64 or more) is
//! one pedal per MIDI channel: the take's pedal events and the existing clip's drive the same pedal
//! when they play. At the take's end `e`, where the existing clip's material resumes, the pedal on
//! each channel becomes what the existing clip's own data says it is there:
//! - merged down, own up: a pedal-up is written at `e` (the take's pedal is released at the edge);
//! - merged up, own down: a pedal-down is written at `e` (the existing performance's pedal is held
//!   again);
//! - both down, or both up: nothing is written.
//!
//! *Merged* is the state just before `e` from every event of the merged clip, *own* the existing
//! clip's state at `e` from its own events only. A pedal with no event is up. The written value is
//! the own state's as written (half-pedal values included), 0 for a pedal the clip never wrote.
//! Pedal events go at the first tick at or after `e`, so a restore never sounds before `e`; where
//! the existing clip has its own event for that pedal at that tick, it acts there and nothing is
//! written. The take's entry at `b` (the player's pedal held at the punch-in) needs the live
//! controller snapshot of installment U1b and is not written here.

use transit_midi::{CtrlEvent, CtrlKind};

/// The switch pedals the rule covers: sustain, sostenuto and soft.
pub(crate) const PEDALS: [u8; 3] = [64, 66, 67];

/// A pedal value is down at 64 or more.
fn down(value: i32) -> bool {
    value >= 64
}

/// The last value `ctrls` write for pedal `cc` on `channel` at a tick before `tick` (the later of
/// two at one tick: the one written last), `None` when none does.
fn value_before(ctrls: &[CtrlEvent], channel: u8, cc: u8, tick: i64) -> Option<i32> {
    ctrls
        .iter()
        .filter(|c| c.channel == channel && c.kind == CtrlKind::Cc(cc) && c.tick < tick)
        .fold(None, |last: Option<&CtrlEvent>, c| if last.is_some_and(|l| l.tick > c.tick) { last } else { Some(c) })
        .map(|c| c.value)
}

/// The pedal events to write at tick `end` (the first tick at or after the take's end, relative to
/// the merged clip's start) so each pedal becomes what `own` (the existing clip's own controllers,
/// rebased onto the merged clip's start) says it is there; `merged` is every controller of the
/// merged clip. In channel, then pedal order.
pub(crate) fn exit_restores(own: &[CtrlEvent], merged: &[CtrlEvent], end: i64) -> Vec<CtrlEvent> {
    let mut channels: Vec<u8> =
        merged.iter().chain(own).filter(|c| matches!(c.kind, CtrlKind::Cc(cc) if PEDALS.contains(&cc))).map(|c| c.channel).collect();
    channels.sort_unstable();
    channels.dedup();
    let mut out = Vec::new();
    for channel in channels {
        for cc in PEDALS {
            if own.iter().any(|c| c.channel == channel && c.kind == CtrlKind::Cc(cc) && c.tick == end) {
                continue;
            }
            let merged_down = value_before(merged, channel, cc, end).is_some_and(down);
            let own_value = value_before(own, channel, cc, end);
            let own_down = own_value.is_some_and(down);
            if merged_down != own_down {
                out.push(CtrlEvent { tick: end, channel, kind: CtrlKind::Cc(cc), value: own_value.unwrap_or(0) });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pedal(tick: i64, channel: u8, cc: u8, value: i32) -> CtrlEvent {
        CtrlEvent { tick, channel, kind: CtrlKind::Cc(cc), value }
    }

    #[test]
    fn merged_down_own_up_writes_a_pedal_up_at_the_end() {
        let take = pedal(100, 0, 64, 127);
        assert_eq!(exit_restores(&[], &[take], 500), vec![pedal(500, 0, 64, 0)]);
        // An own pedal released before the end: up there, so the take's is released.
        let own = [pedal(10, 0, 64, 127), pedal(50, 0, 64, 0)];
        let merged = [own[0], own[1], take];
        assert_eq!(exit_restores(&own, &merged, 500), vec![pedal(500, 0, 64, 0)]);
    }

    #[test]
    fn merged_up_own_down_holds_the_existing_pedal_again_at_its_value() {
        // The existing performance holds a half pedal; the player released the pedal inside.
        let own = [pedal(10, 0, 64, 90)];
        let merged = [own[0], pedal(300, 0, 64, 0)];
        assert_eq!(exit_restores(&own, &merged, 500), vec![pedal(500, 0, 64, 90)]);
    }

    #[test]
    fn both_down_or_both_up_write_nothing() {
        let own = [pedal(10, 0, 64, 127)];
        assert!(exit_restores(&own, &[own[0], pedal(300, 0, 64, 100)], 500).is_empty(), "both down");
        assert!(exit_restores(&[], &[pedal(300, 0, 64, 127), pedal(400, 0, 64, 0)], 500).is_empty(), "both up");
    }

    #[test]
    fn each_pedal_and_channel_is_its_own_and_an_own_event_at_the_end_acts_there() {
        let merged = [pedal(100, 0, 66, 127), pedal(100, 1, 67, 127), pedal(100, 2, 64, 127)];
        let own = [pedal(500, 2, 64, 0)];
        let all = [merged[0], merged[1], merged[2], own[0]];
        assert_eq!(exit_restores(&own, &all, 500), vec![pedal(500, 0, 66, 0), pedal(500, 1, 67, 0)]);
        // A controller that is not a switch pedal is no pedal.
        assert!(exit_restores(&[], &[pedal(100, 0, 1, 127)], 500).is_empty());
    }

    // ---- through the placement, at 120 BPM and 48 kHz (25 samples a tick) ----

    use crate::Engine;
    use crate::io::Recording;
    use crate::midi_take::{Msg, RecEvent, place_midi_recording};
    use serde_json::json;
    use transit_model::{ClipContent, TrackId};

    fn ev(t: TrackId, offset: i64, msg: Msg) -> RecEvent {
        RecEvent { track: t, channel: 0, offset, msg }
    }

    /// A MIDI track with the clip `[0, 192,000)` on it, holding one note and the pedal events
    /// `pedals` (session sample, value).
    fn existing(pedals: &[(i64, u8)]) -> (Engine, TrackId, transit_model::ClipId) {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "midi"})).unwrap();
        let t = e.session().tracks[0].id;
        let mut events = vec![ev(t, 12_000, Msg::NoteOn { pitch: 48, velocity: 90 }), ev(t, 36_000, Msg::NoteOff { pitch: 48, velocity: 0 })];
        events.extend(pedals.iter().map(|&(at, value)| ev(t, at, Msg::Cc { cc: 64, value })));
        let id = place_midi_recording(&mut e, &Recording { rate: 48_000, count_in: Some(0), ..Recording::new(0) }, &events, 192_000)[0];
        (e, t, id)
    }

    /// The clip's sustain events: (tick, value).
    fn sustain(e: &Engine, id: transit_model::ClipId) -> Vec<(i64, i32)> {
        let clip = e.session().find_clip(id).unwrap().1;
        let ClipContent::Midi { sequence } = &clip.content else { panic!("not a MIDI clip") };
        sequence.ctrls.iter().filter(|c| c.kind == CtrlKind::Cc(64)).map(|c| (c.tick, c.value)).collect()
    }

    /// The take of example 2 without a range: punched in at 48,000, the pedal pressed at 60,000, a
    /// note from 72,000, punched out by hand at 80,000 (the pedal-up at 100,000 lies past the end
    /// and was not captured).
    fn punched_out_take(e: &mut Engine, t: TrackId) -> Vec<transit_model::ClipId> {
        let take = [ev(t, 12_000, Msg::Cc { cc: 64, value: 127 }), ev(t, 24_000, Msg::NoteOn { pitch: 67, velocity: 90 })];
        let plan = Recording { rate: 48_000, count_in: Some(0), end: Some(32_000), ..Recording::new(48_000) };
        place_midi_recording(e, &plan, &take, 32_000)
    }

    /// U1's test (ADR 0069 section 4.3, example 2 without a range): a merged MIDI pass punched out
    /// by hand at 80,000 gets its pedal-up at 80,000, and its held note ends there.
    #[test]
    fn a_merged_pass_punched_out_at_80000_gets_its_pedal_up_at_80000() {
        let (mut e, t, id) = existing(&[]);
        assert_eq!(punched_out_take(&mut e, t), vec![id], "merged into the clip under it");
        assert_eq!(sustain(&e, id), vec![(2_400, 127), (3_200, 0)], "down at 60,000, up at 80,000");
        let clip = e.session().find_clip(id).unwrap().1;
        let ClipContent::Midi { sequence } = &clip.content else { panic!() };
        let punched: Vec<_> = sequence.notes.iter().filter(|n| n.pitch == 67).map(|n| (n.start, n.length)).collect();
        assert_eq!(punched, vec![(2_880, 320)], "the held note ends at the punch-out");
    }

    /// Example 3's ending: the existing clip holds its own pedal from 24,000 to 144,000, so at the
    /// punch-out both are down and nothing is written; the existing pedal-up at 144,000 releases
    /// both.
    #[test]
    fn a_merged_pass_over_a_held_existing_pedal_writes_nothing_at_its_end() {
        let (mut e, t, id) = existing(&[(24_000, 127), (144_000, 0)]);
        punched_out_take(&mut e, t);
        assert_eq!(sustain(&e, id), vec![(960, 127), (2_400, 127), (5_760, 0)]);
    }
}
