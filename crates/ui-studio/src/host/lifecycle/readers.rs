//! The capabilities' answers with a host (ADR 0062 section 8) and the host-only predicates, from
//! the phase and the tracked requests. Plain functions over plain data; the interface's accessors
//! (`capabilities.rs`) answer from these once the activation commit of slice S2d attaches them.

use super::ledger::Ledger;
use super::phase::{AfterStop, TransportPhase};
use transit_engine::Capabilities;

/// What the capabilities read besides the phase and the requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Beside {
    /// A take plan, a recorder take pending, or a MIDI pass prepared (a tracked record-off is
    /// read from the requests).
    pub take_resources: bool,
    /// Park's held start.
    pub held: bool,
    /// Resume's deferred commands.
    pub deferred: usize,
    pub faulted: bool,
}

/// `record_engaged`: RecordPending, CountIn, WaitingForClock, Recording, RecordEnding (ADR 0069
/// section 9.3: until the take is placed), StopPending Resume.
pub fn record_engaged(phase: &TransportPhase) -> bool {
    matches!(
        phase,
        TransportPhase::RecordPending { .. }
            | TransportPhase::CountIn { .. }
            | TransportPhase::WaitingForClock { .. }
            | TransportPhase::Recording { .. }
            | TransportPhase::RecordEnding { .. }
            | TransportPhase::StopPending { then: AfterStop::Resume(_) }
    )
}

/// The four capabilities with a host (record section 8), and whether a real-time render runs
/// (ADR 0066 rule 1.10).
pub fn capabilities<S: Copy + Ord>(phase: &TransportPhase, requests: &Ledger<S>, beside: Beside) -> Capabilities {
    let finalizing = beside.take_resources || requests.tracked().record_off;
    let work_outstanding = !requests.idle() || beside.held || beside.deferred > 0;
    let render = matches!(phase, TransportPhase::Rendering { .. });
    Capabilities {
        record_engaged: record_engaged(phase),
        finalizing,
        work_outstanding,
        exclusive_ok: *phase == TransportPhase::Stopped && !work_outstanding && !finalizing && !beside.faulted && !render,
        rendering: render,
    }
}

/// `running()`: not Stopped and not StopPending Park or Reset.
pub fn running(phase: &TransportPhase) -> bool {
    !matches!(phase, TransportPhase::Stopped | TransportPhase::StopPending { then: AfterStop::Park { .. } | AfterStop::Reset })
}

/// `transport_active()`: not Stopped.
pub fn transport_active(phase: &TransportPhase) -> bool {
    *phase != TransportPhase::Stopped
}

/// `sync_allowed()`: no start, Locate, Record or record-off tracked, no owed Stop, no render in
/// progress (the Rendering phase). Stop and release do not block.
pub fn sync_allowed<S: Copy + Ord>(phase: &TransportPhase, requests: &Ledger<S>) -> bool {
    !requests.sync_blocked() && !matches!(phase, TransportPhase::Rendering { .. })
}

/// H2's precondition (record section 10, tables A H2): every Stop the take-safe locate required
/// has retired, none is owed, its record-off has retired and fresh playback is false. The one copy
/// of the rule: the reducer's H2 guard and the host's H4 check before preparation both ask it.
pub fn resume_ready(tracked: &super::types::Tracked, owed: bool, playing: bool) -> bool {
    tracked.stops == 0 && !owed && !tracked.record_off && !playing
}

#[cfg(test)]
#[path = "readers_tests.rs"]
mod readers_tests;
