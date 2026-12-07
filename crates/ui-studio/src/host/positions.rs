//! The host owns the retained position used by MIDI Continue. Every retained-position write goes
//! through `retain`. A cursor move from the interface calls `cursor_moved`, which performs the same
//! stopped-position publication as the former interface setter. Other host transport-position
//! effects keep their existing write sites.
//!
//! ADR 0043 section 5 (installment 1c): the completed host-owned position effect of a stopped Locate
//! or a Park completion (record section 9: both write the retained position, in the Stopped phase)
//! is published as a [`StoppedPosition`]: the retained position, with the session reset generation
//! and an ordered revision, whenever it changes the position or the reset generation. A cursor move
//! does not change the retained position and publishes nothing. Observational: nothing reads it
//! before the record's activation, and every position is written as before.

use crate::StudioApp;
use crate::host::lifecycle::TransportPhase;
use transit_time::Samples;

/// A completed host-owned stopped position effect (ADR 0043 section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoppedPosition {
    pub position: Samples,
    /// The session reset generation it was written under.
    pub reset_generation: u64,
    /// Ordered: each publication's revision is one more than the previous one's.
    pub revision: u64,
}

/// The host-owned position data (record section 9).
#[derive(Debug, Default)]
pub(crate) struct Positions {
    /// Where MIDI Continue starts (record section 9: Locate, PlayExact, a Park completion, a
    /// natural end and a session reset write it).
    retained: Samples,
    /// The latest stopped-position publication.
    stopped: Option<StoppedPosition>,
}

impl StudioApp {
    /// The retained position: where MIDI Continue starts.
    pub(crate) fn retained(&self) -> Samples {
        self.positions.retained
    }

    /// Write the retained position. In the Stopped phase, while playback is not observed, this is
    /// a completed stopped position effect (a stopped Locate, a Park completion) and is published.
    pub(crate) fn retain(&mut self, at: Samples) {
        self.positions.retained = at;
        self.publish_stopped(at);
    }

    /// A cursor move from the interface (record section 9: synchronous): while playback is not
    /// observed the transport position follows the cursor.
    pub(crate) fn cursor_moved(&mut self) {
        if !self.engine.transport.playing {
            self.engine.transport.position = self.ui.cursor;
        }
    }

    /// Publish `at` as the stopped position when it is one: only a write in the Stopped phase while
    /// playback is not observed (a retained write while a start is pending, a stop continuation
    /// runs or playback runs is not), and only when it changes the position or the reset generation.
    fn publish_stopped(&mut self, at: Samples) {
        if self.engine.transport.playing || !matches!(self.lifecycle.phase, TransportPhase::Stopped) {
            return;
        }
        let reset_generation = self.admission.reset_generation;
        let changed = self.positions.stopped.is_none_or(|s| s.position != at || s.reset_generation != reset_generation);
        if changed {
            let revision = self.positions.stopped.map_or(0, |s| s.revision.wrapping_add(1));
            self.positions.stopped = Some(StoppedPosition { position: at, reset_generation, revision });
        }
    }

    /// The latest stopped-position publication (ADR 0043 section 5), read by the sync sender from
    /// the record's activation on.
    pub fn stopped_position(&self) -> Option<StoppedPosition> {
        self.positions.stopped
    }
}
