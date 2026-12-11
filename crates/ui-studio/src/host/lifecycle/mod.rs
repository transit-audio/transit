//! The typed transport lifecycle (ADR 0062). Slice S1: the transport phase is derived read-only
//! from today's data plus the request metadata the host keeps beside its tracked requests (the
//! Play start, the record start's ticket, start position and count-in, the record-off kind and
//! the reason for a pending Stop). Nothing reads the phase to decide anything yet: every status
//! text, flag and guard answers as before.
//!
//! Slice S2a: the pure reducer `next(phase, event, facts)` over the transition matrix of the
//! record's appendix (tables.md section A), written as a literal table. Applied by the app from slice S2d.
//!
//! Slice S2d: the request ledger (section 4), the capabilities with a host (section 8), the held
//! and deferred work, and the integration path (`driver`), attached to the app as the one
//! authoritative lifecycle (`host/drive.rs`).
//!
//! Slice S2f: the status line (section 12), its state text derived from the phase and arbitrated
//! once per transition (`status_line`).
//!
//! ADR 0043 slice 1: the typed ingress of the selected sync source's transport messages
//! (`source`) and the slice-1 selected-source matrix as a literal table (`source_matrix`).
//! Installment 1b: the pending position intentions beside the ledger (`intent`, read by duplicate
//! filtering from installment 1f), and the source-aware lifecycle events decided through that
//! table (`source_reducer`), admitted by the host from installment 1f.
//! Installment 1c: application evidence into the ledger, consumed before the receipts of the same
//! drain pass retire their operations (`evidence`).
//!
//! ADR 0069 section 9 (installment U1): the RecordEnding phase, the matrix's RE column and the
//! changed C7 cell of Recording (punch out on the fly).
//!
//! The module names no window type and reads no `StudioApp` field of a window type, and it reads
//! no clock, so it can move into its own crate unchanged (ADR 0062 section 2).

mod capabilities;
mod driver;
mod evidence;
mod held;
mod intent;
mod ledger;
mod matrix;
mod phase;
mod readers;
mod reducer;
mod source;
mod source_matrix;
mod source_reducer;
mod status_line;
mod types;

pub use driver::{
    Applied, Host, HostEvent, Lifecycle, Observed, Port, ReceiptKind, Stage, Submission, Submitted, Tagged, admit_on, admit_source_on, deliver_on,
};
pub use evidence::{Drained, EvidenceIntake, IntakeReport};
pub use held::{Deferred, DeferredFull, HeldStart};
pub use intent::{
    AppliedEpoch, AppliedEvidence, Continuation, ContinuationKind, EvidenceOutcome, Operation, PendingPosition, PlayerLocate, PositionOrigin,
    PositionTarget, continuation_of,
};
pub use ledger::{FrontierRetired, Ledger, Retired};
pub use matrix::{Col, Op, Refusal, Row, header, row};
pub use phase::{
    AfterStop, CancelReason, Observation, ParkEnd, PassObservation, RenderJob, RenderOutcome, StopReason, TransportPhase, finishing_text, state_text,
};
pub use readers::{Beside, capabilities, record_engaged, resume_ready, running, sync_allowed, transport_active};
// The raw reducer is the lifecycle's own: outside this module a transition is made only by
// `Lifecycle::admit` (host events) and `Lifecycle::deliver` (drained events, runtime-checked).
#[cfg(test)]
use reducer::cell;
use reducer::next;
pub use source::{
    Decoded, Ineligible, IngressCutoff, SelectedSource, SongPosition, SourceEvent, SourceMessage, continue_target, decode, followed_start_target,
};
pub use source_matrix::{Resolved, SourceCell, SourceRow, StartKind, resolve, source_row, spp_suppression_eligible};
pub use source_reducer::{SourceAction, SourceStart, StartTargets};
pub use status_line::{MessageKind, Shows, StatusLine, StatusMessage, StatusState};
pub use types::{
    DEFERRED_LIMIT, Disposition, Effect, Event, Facts, Held, Message, OWED_STOP_DEADLINE, Outcome, PlayOf, RecordPrep, RecordStart, Speed,
    StartCommand, StartGroup, Step, Tracked,
};

#[cfg(test)]
mod closure_tests;
#[cfg(test)]
mod compat_tests;
#[cfg(test)]
mod effects_testing;
#[cfg(test)]
mod grid_tests;
#[cfg(test)]
mod matrix_tests;
#[cfg(test)]
mod record_ending_tests;
#[cfg(test)]
mod sync_settings_tests;
#[cfg(test)]
mod tests;
