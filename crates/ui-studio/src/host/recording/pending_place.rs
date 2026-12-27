//! A take whose place in its input is not decided yet, said once it lasts (moved from `host/recording.rs` for the
//! file-size budget; unchanged).

use super::*;

impl StudioApp {
    /// Design commit 14: once a started audio pass's input placement has been pending for
    /// [`PLACEMENT_PENDING_AFTER`] (the watchdogs' clock), the status line says
    /// [`PLACEMENT_PENDING`]; the notice goes when the placement is decided (or the pass ends)
    /// unless something else has been said since. No promise is made about when it decides.
    pub(crate) fn watch_placement(&mut self, recording: bool, now: std::time::Instant) {
        let pending = recording && self.placement_pending();
        match self.placement_pending_since {
            None if pending => self.placement_pending_since = Some((now, false)),
            Some((since, false)) if pending && now.saturating_duration_since(since) >= PLACEMENT_PENDING_AFTER => {
                self.status.set(PLACEMENT_PENDING);
                self.placement_pending_since = Some((since, true));
            }
            Some((_, shown)) if !pending => {
                if shown && self.status.shown() == PLACEMENT_PENDING {
                    self.status.clear();
                }
                self.placement_pending_since = None;
            }
            _ => {}
        }
    }

    /// Whether the recorder's started take waits for its input placement.
    fn placement_pending(&self) -> bool {
        #[cfg(test)]
        if let Some(pending) = self.test_placement_pending {
            return pending;
        }
        self.recorder.as_ref().is_some_and(transit_playback::record::Recorder::placement_pending)
    }
}
