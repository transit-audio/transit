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
                // The cut decides what the pass keeps; where it was heard stands.
                let over = (e.offset - last).max(0);
                (e.offset, e.tempo_shift) = (e.offset - over, e.tempo_shift - over);
            }
        }
        Some(applied) => events.retain(|e| e.offset < applied),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use transit_engine::midi_take::{Msg, RecEvent};

    /// While following, an event at or past the record-off is kept at the take's last sample, and what
    /// its track takes off for the delay it was heard with gives back the difference: it still lies where
    /// it was heard. Control: the offset alone lowered puts it that much earlier.
    #[test]
    fn an_event_kept_at_the_end_still_lies_where_it_was_heard() {
        let at = |offset, tempo_shift| RecEvent {
            track: transit_model::TrackId(1),
            channel: 0,
            offset,
            tempo_shift,
            msg: Msg::NoteOn { pitch: 60, velocity: 90 },
        };
        let mut events = vec![at(9_000, 600), at(10_100, 600)];
        cut_midi(&mut events, Some(10_000), true);
        assert_eq!(events, vec![at(9_000, 600), at(9_999, 499)]);
        assert_eq!(events[1].offset - events[1].tempo_shift, 10_100 - 600);
    }
}
