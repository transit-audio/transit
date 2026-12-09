//! The named transport capabilities the engine's guards read (ADR 0062 section 8). A host that
//! owns a transport attaches its own answers; with none attached they are computed from
//! [`TransportStatus`], which gives the answers the guards gave when they read the flags directly.

use crate::{Engine, TransportStatus};

/// What the transport allows now, as the host's lifecycle answers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct Capabilities {
    /// A record operation is under way.
    pub record_engaged: bool,
    /// A take is still under way or still to be finalized.
    pub finalizing: bool,
    /// A request, owed Stop, held or deferred command is outstanding.
    pub work_outstanding: bool,
    /// An exclusive operation (a measurement, a real-time render) may start.
    pub exclusive_ok: bool,
    /// A real-time render runs (the Rendering phase): the tempo map is held (ADR 0066 rule 1.10).
    pub rendering: bool,
}

impl Capabilities {
    /// The answers with no host attached: from the flags alone.
    pub fn from_status(status: &TransportStatus, requests_queued: bool) -> Self {
        Self {
            record_engaged: status.recording,
            finalizing: status.recording,
            work_outstanding: requests_queued,
            exclusive_ok: !(status.playing || status.recording),
            // Only a host runs a real-time render.
            rendering: false,
        }
    }
}

impl Engine {
    /// The capabilities the attached host published, or with no host attached, the answers the
    /// transport flags give.
    pub fn capabilities(&self) -> Capabilities {
        self.capabilities.unwrap_or_else(|| Capabilities::from_status(&self.transport, !self.transport_requests.is_empty()))
    }
}
