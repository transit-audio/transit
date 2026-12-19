use super::*;

impl Player {
    pub fn audio_device_generation(&self) -> u64 {
        self.epoch.0
    }
    /// Set the preference for the next ordinary session publication, without touching capture.
    pub fn set_low_latency(&self, limit_ms: Option<f64>) -> Result<(), PlayerError> {
        #[cfg(feature = "test-hooks")]
        self.test_refusal(super::drain::TestRefusal::LowLatency)?;
        self.owner()?.set_low_latency(limit_ms);
        Ok(())
    }

    /// Options > Monitor Armed Tracks (a per-machine preference): the audio callback reads it from the
    /// next block, and the next prepared plan's Low Latency selection follows it (request the
    /// session again after a change).
    pub fn set_monitor_armed(&self, on: bool) -> Result<(), PlayerError> {
        self.shared.monitor_armed.store(on, std::sync::atomic::Ordering::Relaxed);
        #[cfg(feature = "test-hooks")]
        self.test_refusal(super::drain::TestRefusal::MonitorArmed)?;
        self.owner()?.set_monitor_armed(on);
        Ok(())
    }

    pub fn requested_monitor_armed(&self) -> bool {
        self.owner().map_or(true, |o| o.monitor_armed())
    }

    pub fn requested_low_latency(&self) -> Option<f64> {
        self.owner().ok().and_then(|o| o.low_latency_limit())
    }

    pub fn path_latency_status(&self) -> Option<plan_bridge::StatusReport> {
        self.owner().ok()?.path_latency_status()
    }

    pub fn low_latency_bypasses(&self) -> std::collections::BTreeSet<u64> {
        self.owner().map(|o| o.low_latency_bypasses()).unwrap_or_default()
    }

    /// The latency on `track`'s own path to Main as the active plan runs it (ADR 0073 rule 3.1):
    /// the longest running route from its strip through every bus aux and group it feeds and the
    /// master chain ([`transit_mix::PlanCompiler::own_latency`]). 0 without a runtime.
    pub fn own_latency(&self, session: &transit_model::Session, track: transit_model::TrackId) -> usize {
        self.owner().map(|o| o.own_latency(session, track)).unwrap_or(0)
    }

    /// The delay the active plan executes before the hardware insert at `slot` of `track` sends,
    /// in session samples ([`transit_mix::PlanCompiler::hardware_send_delay`]). None without a
    /// runtime or a running insert there.
    pub fn hardware_send_delay(&self, session: &transit_model::Session, track: transit_model::TrackId, slot: usize) -> Option<usize> {
        self.owner().ok().and_then(|o| o.hardware_send_delay(session, track, slot))
    }

    /// The heard delay of the newest plan requested, in session samples
    /// ([`transit_mix::PlanCompiler::planned_heard_delay`]). 0 without a runtime.
    pub fn planned_heard_delay(&self, session: &transit_model::Session) -> usize {
        self.owner().map(|o| o.planned_heard_delay(session)).unwrap_or(0)
    }

    pub fn latest_plan_state(&self) -> Option<super::super::RequestState> {
        self.owner().ok().map(|o| o.requested_state().1)
    }
}
