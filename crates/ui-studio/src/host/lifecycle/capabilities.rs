//! The interface's capability accessors (ADR 0062 section 8, slice S2d-0). Every reader of the
//! record's appendix, section C, asks one of these instead of the flags, and each still answers
//! with that reader's own predicate from before: the raw recording flag and the wider "a pass is
//! under way" test stay distinct accessors. Slice S2d changes what they answer, not who asks.

use crate::StudioApp;

impl StudioApp {
    /// `record_engaged`, for the readers that read the recording flag.
    pub(crate) fn record_engaged_flag(&self) -> bool {
        self.engine.transport.recording
    }

    /// `record_engaged`, for the readers that ask whether a pass is under way or still to place.
    pub(crate) fn record_engaged(&self) -> bool {
        self.recording_active()
    }

    /// `finalizing`: a take still to finalize.
    pub(crate) fn finalizing(&self) -> bool {
        self.recording_active()
    }

    /// `work_outstanding`: a Player request is still tracked.
    pub(crate) fn work_outstanding(&self) -> bool {
        self.player_requests.pending()
    }

    /// `sync_allowed()`: no Play, Locate or recording request the plan must not change under.
    pub(crate) fn sync_allowed(&self) -> bool {
        self.player_requests.play.is_none() && self.player_requests.locate.is_none() && self.player_requests.recording.is_none()
    }

    /// `transport_active()`, for the repaint while the transport runs: playing or recording.
    pub(crate) fn transport_active(&self) -> bool {
        self.is_playing() || self.engine.transport.recording
    }

    /// `transport_active()`, for the stop before a reopen: a pass under way or playback observed.
    pub(crate) fn transport_active_for_reopen(&self) -> bool {
        self.recording_active() || self.engine.transport.playing
    }

    /// Not `exclusive_ok`, for the measurement and render conditions that say whether the
    /// transport runs: playing or recording.
    pub(crate) fn exclusive_blocked(&self) -> bool {
        self.is_playing() || self.engine.transport.recording
    }

    /// Not `exclusive_ok`, for a hardware insert's Measure: playback observed.
    pub(crate) fn exclusive_blocked_by_playback(&self) -> bool {
        self.is_playing()
    }

    /// `exclusive_ok`, for the end of MIDI transport recovery: no Stop tracked and no pass.
    pub(crate) fn exclusive_ok_after_recovery(&self) -> bool {
        !self.midi_stop_pending() && !self.recording_active()
    }

    /// `running()`, for a batch of MIDI transport buttons.
    pub(crate) fn running_for_buttons(&self) -> bool {
        self.is_playing()
            || self.play_pending()
            || self.count_in_state().is_some()
            || self.sim_count_in.is_some()
            || self.midi_transport.take_locate.is_some()
    }

    /// `running()`, after a MIDI Play or Continue was applied.
    pub(crate) fn running_after_start(&self) -> bool {
        self.is_playing() || self.play_pending()
    }

    /// `running()`, after a MIDI Record was applied.
    pub(crate) fn running_after_record(&self) -> bool {
        self.is_playing() || self.play_pending() || self.sim_count_in.is_some()
    }

    /// `record_engaged`, for a batch of MIDI transport buttons.
    pub(crate) fn record_engaged_for_buttons(&self) -> bool {
        self.recording_active() || self.midi_transport.take_locate.is_some()
    }
}
