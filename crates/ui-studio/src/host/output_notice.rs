//! Notes the MIDI output withheld (ADR 0071 C2: "Beyond that limit, withhold the note and report
//! it"), said to the musician: the output worker lists the tracks and ports with a withheld note
//! since the last Stop ([`transit_playback::player::midi_out::OutputStatus::withheld_on`]); each one
//! is said once per playing run as a notice ([`transit_engine::output_notice`]) and on the status
//! line, never in the transport bar. A note sent late within the bound says nothing; its count
//! stays in the output status (the MIDI output's details).

use crate::StudioApp;
use transit_model::TrackId;

/// What has been said in the current playing run.
#[derive(Debug, Default)]
pub(crate) struct Withheld {
    /// The playing run's ordinal (the notice's occurrence).
    run: u64,
    /// The (track, port) pairs said in this run.
    said: Vec<(TrackId, String)>,
}

impl StudioApp {
    /// H3: the output worker's withheld notes since the last Stop, each (track, port) said once per
    /// run. The worker clears its list at Stop, which ends the run here.
    pub(crate) fn watch_midi_withheld(&mut self) {
        let Some(player) = &self.player else { return };
        let Ok(status) = player.midi_status() else { return };
        let on = status.output.withheld_on;
        if on.is_empty() {
            self.withheld.said.clear();
            return;
        }
        let new: Vec<(TrackId, String)> = on.into_iter().filter(|p| !self.withheld.said.contains(p)).collect();
        if new.is_empty() {
            return;
        }
        if self.withheld.said.is_empty() {
            self.withheld.run += 1;
        }
        let bound_ms = transit_playback::player::midi_out::RESTORE_BOUND_NS / 1_000_000;
        let mark = self.engine.notices().mark();
        for (track, port) in &new {
            self.engine.say_output_withheld(self.withheld.run, *track, port, bound_ms);
        }
        self.withheld.said.extend(new);
        let text = transit_engine::output_notice::sentences(self.engine.notices().since(mark)).join(" ");
        log::warn!("{text}");
        self.status.set(text);
    }
}
