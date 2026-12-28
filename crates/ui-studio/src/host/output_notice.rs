//! Notes the MIDI output withheld (ADR 0071 C2: "Beyond that limit, withhold the note and report
//! it"), said to the musician: the output worker lists the tracks and ports with a withheld note
//! per playing run ([`transit_playback::player::midi_out::OutputStatus::withheld_on`]); each one
//! is said once per playing run as a notice ([`transit_engine::output_notice`]) and on the status
//! line, never in the transport bar. A note sent late within the bound says nothing; its count
//! stays in the output status (the MIDI output's details).

use crate::StudioApp;
use transit_mix::WithheldWhy;
use transit_model::TrackId;
use transit_playback::player::midi_out::WithheldOn;

/// What has been said of the output worker's report.
#[derive(Debug, Default)]
pub(crate) struct Withheld {
    /// The (run, track, port, reason) entries said, of the runs the worker still reports. The reason of a
    /// track and port changes at most once in a run, to one the musician has to act on.
    said: Vec<(u64, TrackId, usize, WithheldWhy)>,
}

impl Withheld {
    /// Those of the report `on` not said yet; they count as said from now on.
    fn news(&mut self, on: Vec<WithheldOn>) -> Vec<WithheldOn> {
        let id = |w: &WithheldOn| (w.run, w.track, w.port, w.why);
        self.said.retain(|s| on.iter().any(|w| id(w) == *s));
        let new: Vec<_> = on.into_iter().filter(|w| !self.said.contains(&id(w))).collect();
        self.said.extend(new.iter().map(id));
        new
    }
}

impl StudioApp {
    /// H3: the output worker's withheld notes, each (run, track, port) said once,
    /// and again if its reason changes. The worker numbers
    /// its playing runs and keeps the run that ended until the next one starts, so a note withheld
    /// just before Stop is still said.
    pub(crate) fn watch_midi_withheld(&mut self) {
        let Some(player) = &self.player else { return };
        let Ok(status) = player.midi_status() else { return };
        self.say_withheld(status.output.withheld_on);
    }

    /// Those of the output worker's report `on` not said yet, said.
    pub(crate) fn say_withheld(&mut self, on: Vec<WithheldOn>) {
        let new = self.withheld.news(on);
        if new.is_empty() {
            return;
        }
        let bound_ms = transit_playback::player::midi_out::RESTORE_BOUND_NS / 1_000_000;
        let mark = self.engine.notices().mark();
        for w in &new {
            self.engine.say_output_withheld(w.run, w.port, w.track, &w.label, w.why, bound_ms);
        }
        let text = transit_engine::output_notice::sentences(self.engine.notices().since(mark)).join(" ");
        log::warn!("{text}");
        self.status.set(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A track and port reported for one reason, then for a lost bank or program change in the same run:
    /// said again once, for that one tells what to do.
    #[test]
    fn a_reason_that_changes_within_a_run_is_said_again_once() {
        let on = |why| vec![WithheldOn { run: 1, track: TrackId(7), port: 0, label: "Synth".into(), why }];
        let mut withheld = Withheld::default();
        for why in [WithheldWhy::Restoring, WithheldWhy::PatchRefused] {
            assert_eq!(withheld.news(on(why)), on(why));
            assert_eq!(withheld.news(on(why)), []);
        }
    }
}
