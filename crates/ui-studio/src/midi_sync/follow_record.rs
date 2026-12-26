//! Recording while following (S7): a punch-out on the fly. While following, a pass has
//! two ends that say the same musical thing in their own units (the coordinator's ruling, consistent
//! with "unstretched audio behavior is correct"): the MIDI ends, and keeps the notes played before
//! it, at the FOLLOWED session position of the record-off (the mapping the playhead, the latch and
//! the captured MIDI's stamp use); the audio keeps what was captured from the latch to the
//! record-off at its real length, unstretched (the receipt's frame, ADR 0069 section 1.5, as
//! before). With following off, and in default builds, the one end is untouched.

use crate::StudioApp;
use transit_time::Samples;

impl StudioApp {
    /// The record-off of the pass `ticket` was applied while playback continued (after
    /// [`StudioApp::note_record_off_applied`] took its frame for the audio): its followed position,
    /// latch-relative, when that pass latched at a followed position and following played then.
    pub(crate) fn note_follow_record_off(&mut self, ticket: transit_playback::record::start::Ticket) {
        let at = self.player.as_ref().and_then(|p| p.follow_record_off(ticket));
        let latch = self.pass_latch();
        self.admission.follow_midi_end = match (self.admission.pass_end, at, latch) {
            (Some(_), Some(at), Some(latch)) => Some(at.saturating_sub(latch.position.sample).max(1)),
            _ => None,
        };
    }

    /// The MIDI's end of a pass whose audio ends at `applied` (the record-off's frame, `None`
    /// without a punch-out), and the plan the MIDI is placed with: while following, the record-off's
    /// followed position and `plan` with that end; otherwise `applied` and `plan` itself (`None`).
    /// While following, the pass stopped capturing at the record-off, so every event it captured was
    /// played before the press and is kept ([`cut_midi`]).
    pub(crate) fn follow_midi_cut(
        &mut self,
        plan: &transit_engine::io::Recording,
        applied: Option<Samples>,
    ) -> (Option<Samples>, Option<transit_engine::io::Recording>) {
        if let (Some(_), Some(end)) = (applied, self.admission.follow_midi_end.take()) {
            return (Some(end), Some(transit_engine::io::Recording { end: Some(end), ..plan.clone() }));
        }
        (applied, None)
    }
}

/// The MIDI's cut at the pass's end `applied` (`None`: no punch-out). The MIDI and audio cuts share
/// one end (ADR 0069 section 1.5): an event from it on is not the take's. While following
/// (`following`: [`StudioApp::follow_midi_cut`] gave the MIDI its own end) the pass stopped capturing
/// at the record-off, so every captured event is kept, and one whose followed position is at or past
/// the record-off's (a note stamped ahead by the ingress lookahead at the rate before a clock hold,
/// or played in the hold, where the record-off maps to the same held sample) is placed at the take's
/// last sample.
pub(crate) fn cut_midi(events: &mut Vec<transit_engine::midi_take::RecEvent>, applied: Option<Samples>, following: bool) {
    match applied {
        Some(end) if following => {
            let last = end.saturating_sub(1).max(0);
            for e in events {
                e.offset = e.offset.min(last);
            }
        }
        Some(applied) => events.retain(|e| e.offset < applied),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use transit_engine::midi_take::{Msg, RecEvent};
    use transit_engine::take_placement::{Shifts, TrackShift};

    /// The clip of a followed pass latched at 96,000 (120 BPM: a tick is 25 samples) and punched out at
    /// 10,000, on a track heard 2,400 late: a note at 4,000 and one stamped `late` samples past the
    /// record-off, each with `tempo_shift`. Its range and its notes' starts in session samples.
    fn placed(late: Samples, tempo_shift: Samples) -> (transit_time::Range, Vec<Samples>) {
        let mut e = transit_engine::Engine::default();
        let made = e.execute("track.new", &serde_json::json!({"kind": "midi", "name": "Keys"})).unwrap();
        let track = transit_model::TrackId(made["tracks"][0].as_u64().unwrap());
        let on = |offset, pitch| RecEvent { track, channel: 0, offset, tempo_shift, msg: Msg::NoteOn { pitch, velocity: 90 } };
        let mut events = vec![on(4_000, 60), RecEvent { msg: Msg::NoteOff { pitch: 60, velocity: 0 }, ..on(5_000, 60) }, on(10_000 + late, 62)];
        cut_midi(&mut events, Some(10_000), true);
        let plan = transit_engine::io::Recording { count_in: Some(0), end: Some(10_000), ..transit_engine::io::Recording::new(96_000) };
        let shifts = [TrackShift { track, shift: 2_400 }];
        let midi = transit_engine::io::MidiPass { shifts: Shifts(&shifts), plan: &plan, events: &events, stop: 10_000, wrap: None, held: &[] };
        let transit_engine::io::MidiOutcome::Placed(ids) = transit_engine::io::place_pass(&mut e, &plan, Vec::new(), false, Some(midi)).midi else {
            panic!("the pass is placed")
        };
        let clip = e.session().find_clip(ids[0]).unwrap().1.clone();
        let transit_model::ClipContent::Midi { sequence } = &clip.content else { panic!("a MIDI clip") };
        (clip.range(), sequence.notes.iter().map(|n| clip.start + n.start * 25).collect())
    }

    /// At the session's tempo a note stamped past the record-off is placed at the take's last sample, less
    /// the track's shift, however far past it was: the take ends where the record-off was heard, 103,600,
    /// plus the tick a note is at least long. Control: giving the clamp back through the tempo shift moves
    /// the note and the take's end 500 later.
    #[test]
    fn a_note_past_the_record_off_does_not_extend_the_take_at_the_sessions_tempo() {
        for late in [0, 1, 500] {
            assert_eq!(placed(late, 0), (transit_time::Range::new(96_000, 103_625), vec![97_600, 103_600]), "{late} past the record-off");
        }
    }

    /// The master at 150 BPM: the delay was 3,000 session samples, so the record-off was heard at 103,000
    /// and the take ends there, the tick again added.
    #[test]
    fn a_note_past_the_record_off_does_not_extend_the_take_at_another_tempo() {
        for late in [0, 1, 500] {
            assert_eq!(placed(late, 600), (transit_time::Range::new(96_000, 103_025), vec![97_000, 103_000]), "{late} past the record-off");
        }
    }
}
