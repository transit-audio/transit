//! The host owns the retained position used by MIDI Continue. Every retained-position write goes
//! through `retain`. A cursor move from the interface calls `cursor_moved`, which performs the same
//! stopped-position publication as the former interface setter. Other host transport-position
//! effects keep their existing write sites.
//!
//! ADR 0043 section 5 (installment 1c): the completed host-owned position effect of a stopped Locate
//! or a Park completion (record section 9: both write the retained position, in the Stopped phase)
//! is published as a [`StoppedPosition`]: the retained position, with the session reset generation
//! and an ordered revision, whenever it changes the position or the reset generation. A cursor move
//! does not change the retained position and publishes nothing. The host hands it to the hosted
//! transport sender for stopped SPP ([`StudioApp::stopped_sync_locate_unless`]); every position is written
//! as before, and with every sync output forced Off before the record's activation nothing is sent.

use crate::StudioApp;
use crate::host::lifecycle::TransportPhase;
use transit_model::Session;
use transit_time::{Samples, TempoMap, to_samples};

/// A completed host-owned stopped position effect (ADR 0043 section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoppedPosition {
    pub position: Samples,
    /// The session reset generation it was written under.
    pub reset_generation: u64,
    /// Ordered: each publication's revision is one more than the previous one's.
    pub revision: u64,
}

/// Where an edit cursor placed at `at` under the tempo map `placed` lies under the session's map:
/// on the same bar and beat (ADR 0066 rule 1.9, the stopped playhead keeps its beat). The same
/// fractional tick, rounded once: the conversion the callback re-anchors a parked Player's position
/// with, equal bit for bit to the engine retime's `Conversion::at` that moves `edit.playhead`. It
/// converts from the map the cursor was placed under, never step by step, so a tempo gesture adds no
/// rounding, undo puts the cursor back on its sample, and an unchanged map leaves it exactly where it
/// was. Allocation-free.
pub(crate) fn kept_on_its_beat(placed: &TempoMap, session: &Session, at: Samples) -> Samples {
    if placed.tempos() == session.tempo.tempos() {
        return at;
    }
    let sr = session.sample_rate;
    to_samples(session.tempo.ticks_f_to_samples_f(placed.samples_f_to_ticks_f(at as f64, sr), sr))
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

    /// Place the edit cursor at `at` under the document's current tempo map (see
    /// [`kept_on_its_beat`]). Every write of `ui.cursor` goes through here.
    pub(crate) fn place_cursor(&mut self, at: Samples) {
        self.ui.cursor = at;
        self.cursor_map.clone_from(&self.engine.session().tempo);
    }

    /// A cursor move from the interface (record section 9: synchronous): while playback is not
    /// observed the transport position follows the cursor.
    pub(crate) fn cursor_moved(&mut self) {
        if !self.engine.transport.playing {
            self.engine.transport.position = self.cursor();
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

    /// The latest stopped-position publication as the hosted transport sender takes it, while it
    /// may still produce a stopped SPP (ADR 0043 section 5, slice-1 output evidence), when the
    /// sender does not have it already: the phase is Stopped (no admitted start or stop
    /// continuation, no held or deferred work) with playback not observed, the publication was
    /// written under the current session reset generation, and `taken(reset generation, revision)`
    /// is false. Otherwise `None`: nothing is handed over, and the next ordered start carries the
    /// position. `taken` is asked before the Song Position is computed, so a publication already
    /// handed over costs no conversion (round 3 review finding 6). The Song Position is the session
    /// tempo map's exact sixteenth, when representable. The sender keeps the rest of the rule: a
    /// confirmed stopped receiver and supersession by revision.
    pub(crate) fn stopped_sync_locate_unless(
        &self,
        taken: impl FnOnce(u64, u64) -> bool,
    ) -> Option<transit_playback::player::midi_out::sync::StoppedLocate> {
        let stopped = self.positions.stopped?;
        if self.engine.transport.playing
            || !matches!(self.lifecycle.phase, TransportPhase::Stopped)
            || stopped.reset_generation != self.admission.reset_generation
            || taken(stopped.reset_generation, stopped.revision)
        {
            return None;
        }
        let session = self.engine.session();
        Some(transit_playback::player::midi_out::sync::StoppedLocate {
            reset_generation: stopped.reset_generation,
            revision: stopped.revision,
            song_position: transit_playback::player::midi_out::sync::stopped_song_position(&session.tempo, session.sample_rate, stopped.position),
        })
    }

    /// The idle clock's tempo (ADR 0043 section 5, "Idle grid"; slice 2): the session tempo map's
    /// tempo at the retained position, which is the published stopped position while stopped.
    pub(crate) fn sync_idle_tempo(&self) -> f64 {
        let session = self.engine.session();
        transit_playback::player::midi_out::sync::idle_tempo(&session.tempo, session.sample_rate, self.positions.retained)
    }

    /// [`Self::stopped_sync_locate_unless`] for a sender that has nothing yet (tests).
    #[cfg(test)]
    pub(crate) fn stopped_sync_locate(&self) -> Option<transit_playback::player::midi_out::sync::StoppedLocate> {
        self.stopped_sync_locate_unless(|_, _| false)
    }
}
