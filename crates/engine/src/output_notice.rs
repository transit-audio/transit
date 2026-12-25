//! MIDI output outcomes as notices (ADR 0071 C2, the first-note rulings: "Beyond that limit,
//! withhold the note and report it"): the second consumer of [`crate::notice`]. A note-on whose
//! synth state could not be restored within the bound was not sent; each track it happened on is
//! said once per playing run (from a Play to its Stop), its port named in the sentence. A note
//! sent late within the bound is not said (it is within the accepted bound); the output status
//! keeps its count for diagnostics.

use crate::Engine;
use crate::notice::{Class, ClassId, Event, Kind, Occurrence, Subject, Tier};
use transit_mix::WithheldWhy;
use transit_model::TrackId;

/// Notes withheld at a MIDI output: something was not played (rank 1, as a loss).
pub const WITHHELD: Class = Class {
    id: ClassId("midi-out.withheld"),
    tier: Tier::Attention,
    kind: Kind::Fact,
    headline: "Notes not sent to a MIDI device",
    rank: 1,
    plural: "runs",
};

/// The sentence for notes withheld at `port` for the reason `why`, no final period; `bound_ms` is how
/// late a note may be behind its synth's state. An empty `port`: the track is past those the MIDI
/// output serves.
pub fn withheld_text(port: &str, bound_ms: u64, why: WithheldWhy) -> String {
    if port.is_empty() {
        return "Notes were not sent: the session has more hardware MIDI tracks than transit can send to".to_string();
    }
    let because = match why {
        WithheldWhy::Restoring => format!("restoring the synth's state took longer than {bound_ms} ms"),
        WithheldWhy::Reading => "transit was still reading the synth's state from this large session".to_string(),
        WithheldWhy::NoRoom => "transit was still restoring the synths on other MIDI ports".to_string(),
        WithheldWhy::Toggled => "Mute automation changed too many times across the tracks in one audio buffer".to_string(),
        WithheldWhy::Busy => "too many MIDI messages were waiting to be sent".to_string(),
        WithheldWhy::PatchRefused => "too many MIDI messages were waiting to be sent, and a bank or program change was lost. \
             Notes that need it stay silent until the bank and program are selected again. After playback jumps or stops, \
             notes you play can sound with the bank or program from before: select both again first"
            .to_string(),
    };
    format!("Some notes were not sent to {port}: {because}")
}

/// Is `e` a MIDI output outcome?
pub fn is_output(e: &Event) -> bool {
    e.class.id == WITHHELD.id
}

/// The status line's words for `events`: one sentence per distinct reason (a port), in the order
/// first said, each with the tracks it happened on ("... took longer than 6 ms. Tracks: Bass,
/// Lead."), past three tracks two named and the rest counted. Every event is accounted for.
pub fn sentences<'a>(events: impl IntoIterator<Item = &'a Event>) -> Vec<String> {
    let mut by_reason: Vec<(&str, Vec<&Event>)> = Vec::new();
    for e in events.into_iter().filter(|e| is_output(e)) {
        match by_reason.iter_mut().find(|(r, _)| *r == e.reason) {
            Some((_, list)) => list.push(e),
            None => by_reason.push((&e.reason, vec![e])),
        }
    }
    by_reason
        .into_iter()
        .map(|(reason, list)| {
            let group = crate::notice::Group { class: WITHHELD, events: list };
            let label = if group.subjects().len() > 1 { "Tracks" } else { "Track" };
            format!("{reason}. {label}: {}.", crate::notice::subjects_text(&group))
        })
        .collect()
}

impl Engine {
    /// Say that notes on `track` were withheld at the port `port` (its index `port_index` at the
    /// output) in the playing run `run`, for the reason `why` ([`withheld_text`]). The occurrence
    /// is the run and the port: the same track and port in one run is one event, however many notes,
    /// and another port of the same track in that run is another event (its reason kept apart).
    pub fn say_output_withheld(
        &mut self,
        run: u64,
        port_index: usize,
        track: TrackId,
        port: &str,
        why: WithheldWhy,
        bound_ms: u64,
    ) -> crate::notice::EventId {
        let name = self.session().track(track).map_or_else(|| crate::recording_notice::DELETED_TRACK.to_string(), |t| t.name.clone());
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let occurrence = Occurrence::Device((run << 16) | (port_index as u64 & 0xFFFF));
        self.notices.say(WITHHELD, occurrence, Subject::Track { id: track, name }, withheld_text(port, bound_ms, why), at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use transit_model::{ChannelFormat, TrackKind};

    #[test]
    fn a_withheld_note_is_said_once_per_track_and_run_naming_the_port_and_the_tracks() {
        let mut e = Engine::default();
        let bass = e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Bass"));
        let lead = e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Lead"));
        let mark = e.notices().mark();
        let first = e.say_output_withheld(1, 0, bass, "Synth OUT", WithheldWhy::Restoring, 6);
        assert_eq!(e.say_output_withheld(1, 0, bass, "Synth OUT", WithheldWhy::Restoring, 6), first, "the same track, port and run is one event");
        e.say_output_withheld(1, 0, lead, "Synth OUT", WithheldWhy::Restoring, 6);
        let said = sentences(e.notices().since(mark));
        assert_eq!(said, ["Some notes were not sent to Synth OUT: restoring the synth's state took longer than 6 ms. Tracks: Bass, Lead."]);
        // The next run is another occurrence; another port is its own sentence.
        let next = e.notices().mark();
        assert_ne!(e.say_output_withheld(2, 0, bass, "Synth OUT", WithheldWhy::Restoring, 6), first);
        e.say_output_withheld(2, 1, lead, "Drums", WithheldWhy::Restoring, 6);
        assert_eq!(
            sentences(e.notices().since(next)),
            [
                "Some notes were not sent to Synth OUT: restoring the synth's state took longer than 6 ms. Track: Bass.",
                "Some notes were not sent to Drums: restoring the synth's state took longer than 6 ms. Track: Lead.",
            ]
        );
        assert!(e.notices().events().all(|ev| is_output(ev) && !crate::recording_notice::is_recording(ev)));
    }

    /// A track whose destination changed within a run: its report on the second port is another
    /// event, and the first port's reason is kept. Transit's own reading is not blamed on the synth.
    #[test]
    fn another_port_in_the_same_run_keeps_the_first_reason_and_the_reading_is_its_own_sentence() {
        let mut e = Engine::default();
        let bass = e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Bass"));
        let mark = e.notices().mark();
        let first = e.say_output_withheld(1, 0, bass, "Synth OUT", WithheldWhy::Restoring, 6);
        assert_ne!(e.say_output_withheld(1, 1, bass, "Drums", WithheldWhy::Reading, 6), first);
        assert_eq!(
            sentences(e.notices().since(mark)),
            [
                "Some notes were not sent to Synth OUT: restoring the synth's state took longer than 6 ms. Track: Bass.",
                "Some notes were not sent to Drums: transit was still reading the synth's state from this large session. Track: Bass.",
            ]
        );
    }

    /// Each reason is its own sentence, true for a start, a locate and a track unmuted mid-song alike.
    #[test]
    fn each_reason_has_its_own_sentence() {
        let all =
            [WithheldWhy::Restoring, WithheldWhy::Reading, WithheldWhy::NoRoom, WithheldWhy::Toggled, WithheldWhy::Busy, WithheldWhy::PatchRefused];
        let said: std::collections::BTreeSet<String> = all.iter().map(|&why| withheld_text("Synth", 6, why)).collect();
        assert_eq!(said.len(), all.len());
        assert!(said.iter().all(|t| t.starts_with("Some notes were not sent to Synth: ") && !t.contains("start")), "{said:?}");
    }

    /// A lost bank or program change keeps the channel silent, so the sentence says what puts it
    /// right, and that a jump or a Stop does not for what is played by hand (#931: the MIDI output's tests
    /// show both, and the sentence changes with that defect). Said after another reason in the same run, it takes that one's place: one notice for the track and port.
    #[test]
    fn a_lost_bank_or_program_change_says_what_puts_it_right_and_what_does_not() {
        let mut e = Engine::default();
        let tracks = ["Bass", "Lead"].map(|name| e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Mono, Some(name)));
        let first = e.say_output_withheld(1, 0, tracks[0], "Synth OUT", WithheldWhy::Restoring, 6);
        let mark = e.notices().mark();
        for track in tracks {
            e.say_output_withheld(1, 0, track, "Synth OUT", WithheldWhy::PatchRefused, 6);
        }
        assert_eq!(
            sentences(e.notices().since(mark)),
            ["Some notes were not sent to Synth OUT: too many MIDI messages were waiting to be sent, and a bank or program change was lost. \
              Notes that need it stay silent until the bank and program are selected again. After playback jumps or stops, \
              notes you play can sound with the bank or program from before: select both again first. Tracks: Bass, Lead."]
        );
        assert_eq!(e.notices().events().count(), 2);
        assert_eq!(e.notices().get(first).unwrap().reason, withheld_text("Synth OUT", 6, WithheldWhy::PatchRefused));
    }

    /// The limit is one for every track in an audio buffer, so the sentence blames no single track: the
    /// one named may have changed once.
    #[test]
    fn too_many_mute_changes_in_a_buffer_are_said_of_the_tracks_together() {
        assert_eq!(
            withheld_text("Synth", 6, WithheldWhy::Toggled),
            "Some notes were not sent to Synth: Mute automation changed too many times across the tracks in one audio buffer"
        );
    }

    /// A track past those the output serves has no port to name.
    #[test]
    fn a_track_past_those_served_is_said_without_a_port() {
        let mut e = Engine::default();
        let bass = e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Bass"));
        let mark = e.notices().mark();
        e.say_output_withheld(1, usize::MAX, bass, "", WithheldWhy::Restoring, 6);
        assert_eq!(
            sentences(e.notices().since(mark)),
            ["Notes were not sent: the session has more hardware MIDI tracks than transit can send to. Track: Bass."]
        );
    }
}
