//! The interface's capability accessors (ADR 0062 section 8). Every reader of the record's
//! appendix, section C, asks one of these; from slice S2d each answers from the attached
//! lifecycle's capabilities and host predicates (the simulated transport, with no Player, answers
//! from its own state). The accessors kept their names from S2d-0, so the readers did not move.

use crate::StudioApp;

impl StudioApp {
    /// `record_engaged`, for the readers that read the recording flag before S2d (B12: they block
    /// from RecordPending on).
    pub(crate) fn record_engaged_flag(&self) -> bool {
        self.record_engaged()
    }

    /// `record_engaged`: a record operation under way (RecordPending, CountIn, WaitingForClock,
    /// Recording, StopPending Resume).
    pub(crate) fn record_engaged(&self) -> bool {
        self.host_capabilities().record_engaged
    }

    /// `finalizing`: a take still to finalize (a take plan, a recorder take pending, a MIDI pass
    /// prepared, or a record-off tracked).
    pub(crate) fn finalizing(&self) -> bool {
        self.host_capabilities().finalizing
    }

    /// `work_outstanding`: a tracked request, an owed Stop, a held or deferred command.
    pub(crate) fn work_outstanding(&self) -> bool {
        self.host_capabilities().work_outstanding
    }

    /// `sync_allowed()`: no start, Locate, Record or record-off tracked, no owed Stop, no render
    /// in progress (the Rendering phase; with no Player only the test fake renders).
    pub(crate) fn sync_allowed(&self) -> bool {
        if self.player.is_none() {
            return self.finish.realtime.running.is_none();
        }
        super::sync_allowed(&self.lifecycle.phase, &self.lifecycle.requests)
    }

    /// `transport_active()`: not Stopped (the simulated transport: playing or recording).
    pub(crate) fn transport_active(&self) -> bool {
        if self.player.is_none() {
            return self.is_playing() || self.engine.transport.recording;
        }
        super::transport_active(&self.lifecycle.phase)
    }

    /// `transport_active()`, for the stop before a reopen.
    pub(crate) fn transport_active_for_reopen(&self) -> bool {
        if self.player.is_none() {
            return self.record_engaged() || self.engine.transport.playing;
        }
        self.transport_active()
    }

    /// Not `exclusive_ok`, for the measurement and render conditions.
    pub(crate) fn exclusive_blocked(&self) -> bool {
        !self.host_capabilities().exclusive_ok
    }

    /// Not `exclusive_ok`, for a hardware insert's Measure (B12: exclusive operations need
    /// `exclusive_ok`).
    pub(crate) fn exclusive_blocked_by_playback(&self) -> bool {
        self.exclusive_blocked()
    }

    /// `exclusive_ok`, for the end of MIDI transport recovery (B12: it also waits for a Locate or
    /// a release).
    pub(crate) fn exclusive_ok_after_recovery(&self) -> bool {
        self.host_capabilities().exclusive_ok
    }

    /// `running()`: not Stopped and not StopPending Park or Reset (the simulated transport:
    /// playing or counting in).
    fn running_now(&self) -> bool {
        if self.player.is_none() {
            return self.is_playing() || self.sim_count_in.is_some();
        }
        super::running(&self.lifecycle.phase)
    }

    /// `running()`, for a batch of MIDI transport buttons.
    pub(crate) fn running_for_buttons(&self) -> bool {
        self.running_now()
    }

    /// `running()`, after a MIDI Play or Continue was applied.
    pub(crate) fn running_after_start(&self) -> bool {
        self.running_now()
    }

    /// `running()`, after a MIDI Record was applied.
    pub(crate) fn running_after_record(&self) -> bool {
        self.running_now()
    }

    /// `record_engaged`, for a batch of MIDI transport buttons.
    pub(crate) fn record_engaged_for_buttons(&self) -> bool {
        self.record_engaged()
    }

    /// RecordEnding: a punch-out is finishing its take (ADR 0069 section 9). MMC Record Exit is
    /// ignored there: the pass already ends, and an Exit taken as Record would be deferred and
    /// punch in again after placement.
    pub(crate) fn record_ending(&self) -> bool {
        self.player.is_some() && matches!(self.lifecycle.phase, super::TransportPhase::RecordEnding { .. })
    }

    /// The Record button is lit: WaitingForClock or Recording (tables C, the phase for display;
    /// the simulated transport: its recording flag).
    pub(crate) fn record_lit(&self) -> bool {
        if self.player.is_none() {
            return self.engine.transport.recording;
        }
        matches!(self.lifecycle.phase, super::TransportPhase::WaitingForClock { .. } | super::TransportPhase::Recording { .. })
    }
}
