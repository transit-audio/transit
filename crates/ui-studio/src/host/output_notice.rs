//! Notes the MIDI output withheld (ADR 0071 C2: "Beyond that limit, withhold the note and report
//! it"), said to the musician: the output worker lists the tracks and ports with a withheld note
//! per playing run ([`transit_playback::player::midi_out::OutputStatus::withheld_on`]); each one
//! is said once per playing run as a notice ([`transit_engine::output_notice`]) and on the status
//! line, never in the transport bar. A note sent late within the bound says nothing; its count
//! stays in the output status (the MIDI output's details).

use crate::StudioApp;
use transit_model::TrackId;

/// What has been said of the output worker's report.
#[derive(Debug, Default)]
pub(crate) struct Withheld {
    /// The (run, track, port) entries said, of the runs the worker still reports.
    said: Vec<(u64, TrackId, usize)>,
}

impl StudioApp {
    /// H3: the output worker's withheld notes, each (run, track, port) said once. The worker numbers
    /// its playing runs and keeps the run that ended until the next one starts, so a note withheld
    /// just before Stop is still said.
    pub(crate) fn watch_midi_withheld(&mut self) {
        let Some(player) = &self.player else { return };
        let Ok(status) = player.midi_status() else { return };
        let on = status.output.withheld_on;
        let id = |w: &transit_playback::player::midi_out::WithheldOn| (w.run, w.track, w.port);
        self.withheld.said.retain(|s| on.iter().any(|w| id(w) == *s));
        let new: Vec<_> = on.into_iter().filter(|w| !self.withheld.said.contains(&id(w))).collect();
        if new.is_empty() {
            return;
        }
        let bound_ms = transit_playback::player::midi_out::RESTORE_BOUND_NS / 1_000_000;
        let mark = self.engine.notices().mark();
        for w in &new {
            self.engine.say_output_withheld(w.run, w.port, w.track, &w.label, w.reading, bound_ms);
            self.withheld.said.push(id(w));
        }
        let text = transit_engine::output_notice::sentences(self.engine.notices().since(mark)).join(" ");
        log::warn!("{text}");
        self.status.set(text);
    }
}
