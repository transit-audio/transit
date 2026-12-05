//! The positions the host owns (ADR 0062 section 9, B11): the retained position MIDI Continue
//! starts from, and the transport position a stopped cursor move publishes. Every write goes
//! through the host's methods here; the interface's cursor setter calls
//! [`StudioApp::cursor_moved`] instead of writing the transport position itself.

use crate::StudioApp;
use transit_time::Samples;

/// The host-owned position data (record section 9).
#[derive(Debug, Default)]
pub(crate) struct Positions {
    /// Where MIDI Continue starts (record section 9: Locate, PlayExact, a Park completion, a
    /// natural end and a session reset write it).
    retained: Samples,
}

impl StudioApp {
    /// The retained position: where MIDI Continue starts.
    pub(crate) fn retained(&self) -> Samples {
        self.positions.retained
    }

    /// Write the retained position.
    pub(crate) fn retain(&mut self, at: Samples) {
        self.positions.retained = at;
    }

    /// A cursor move from the interface (record section 9: synchronous): while playback is not
    /// observed the transport position follows the cursor.
    pub(crate) fn cursor_moved(&mut self) {
        if !self.engine.transport.playing {
            self.engine.transport.position = self.ui.cursor;
        }
    }
}
