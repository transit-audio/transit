//! Cycle recording while following an external clock (#946). While transit follows a clock
//! (Transport and Clock) the laps of a cycle are not told apart in a recording: how far a pass has
//! run is the followed playhead, which goes back to the cycle start at every wrap, so material of
//! a later lap would land where an earlier lap was played. Until laps are placed correctly,
//! Record with Cycle on is refused before anything is prepared ([`RECORD_REFUSED`]).
//!
//! The Cycle switch is `edit.loop_playback`, what the transport's Cycle button shows. Following is
//! [`StudioApp::following_clock`] with a Player (nothing follows without one).

use crate::StudioApp;

/// Record's refusal while following with Cycle on (status line and log).
pub(crate) const RECORD_REFUSED: &str = "Cannot record: Cycle is on while following an external clock. Switch Cycle off, then press Record.";

impl StudioApp {
    /// Transit follows an external clock on a Player: the callback plays on the master's clock.
    fn follows_on_player(&self) -> bool {
        self.player.is_some() && self.following_clock()
    }

    /// A Record that would start a pass: refused while following with the Cycle switch on, with
    /// its text (logged here; the admission puts it on the status line).
    pub(crate) fn follow_cycle_record_refusal(&self) -> Option<String> {
        if !self.follows_on_player() || !self.engine.session().edit.loop_playback {
            return None;
        }
        log::warn!("recording: {RECORD_REFUSED}");
        Some(RECORD_REFUSED.into())
    }
}
