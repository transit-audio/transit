//! ADR 0043 slice 1 (installment 1b): the source-aware lifecycle events in the reducer, decided
//! through the selected-source matrix of installment 1a ([`super::source_matrix`]); the host admits
//! them from installment 1f (`crate::midi_sync::source_input`).
//!
//! The record's events, as [`SourceAction`]: SourceStart(kind) (FA or FB, with the source and port
//! generations it was received under), SourceStop (FC) and SourceLocate (F2, at the Song Position's
//! target). Each is resolved with [`super::resolve`] (Rendering's Tn, then the fault's refusal of
//! every Start and Continue, then the phase cell) and decided with the reducer's own interpreter:
//! - an ops cell (no effect, Tn, `held start dropped`, or ADR 0062's C5 or C8 cell of the same
//!   column) applies those ops with ADR 0062's Stop or Locate as the event, so its refusals,
//!   effect order and speed invariant are the reducer's;
//! - the exact start (Stopped) is ADR 0062's C2 PlayExact cell in Stopped at the resolved target:
//!   the reopen-pending Tr refusal (ruling 2), a new start group and its exact start, never
//!   ordinary cursor Play, and the retained position written to the resolved, floored target only
//!   when it is admitted (ruling 3). Start's target is [`super::followed_start_target`] of the
//!   effective cycle, Continue's [`super::continue_target`] of the retained position;
//! - the hold (Park) uses Park's one held-start slot ([`StartCommand::Source`]): the kind and the
//!   source, port and reset generations, no target, replacing any held start, ordinary or
//!   source-aware. Holding writes no retained position (ruling 3).
//!
//! Nothing here defers: a source Start or Continue in Resume is no effect and takes no deferred
//! slot, so the 32-command bound and its refusal stay the ordinary commands' (record section 2).

use super::matrix::{Col, Row};
use super::phase::TransportPhase;
use super::reducer::{cell, next_ops};
use super::source::{continue_target, followed_start_target};
use super::source_matrix::{Resolved, SourceRow, StartKind, resolve};
use super::types::{Disposition, Effect, Event, Facts, Held, StartCommand, Step};
use transit_time::{Range, Samples};

/// A selected-source Start or Continue with the generations it was received under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceStart {
    pub kind: StartKind,
    /// The source selection it was received under.
    pub source_generation: u64,
    /// The port opening it arrived on.
    pub port_generation: u64,
    /// Its offered sequence within that opening, so the ingress cutoff can be checked again before
    /// a held start is released (record section 2).
    pub seq: u64,
}

/// A source-aware lifecycle event: one selected-source message after ingress validation and the
/// cancellation supersession of admission step 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceAction {
    /// SourceStart(kind): FA or FB.
    Start(SourceStart),
    /// SourceStop: FC.
    Stop,
    /// SourceLocate: F2, at the Song Position's target on the active map.
    Locate(Samples),
}

impl SourceAction {
    /// The selected-source matrix row the event reads.
    pub fn row(&self) -> SourceRow {
        match self {
            SourceAction::Start(SourceStart { kind: StartKind::Start, .. }) => SourceRow::Start,
            SourceAction::Start(SourceStart { kind: StartKind::Continue, .. }) => SourceRow::Continue,
            SourceAction::Stop => SourceRow::Stop,
            SourceAction::Locate(_) => SourceRow::SongPosition,
        }
    }
}

/// What an exact start's target is resolved from at admission (record section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartTargets {
    /// `wanted_loop()`: the cycle with its start floored at the current `Session::start()`, or
    /// `None` when Cycle is off or the range is empty.
    pub effective_cycle: Option<Range>,
    /// The current `Session::start()`.
    pub session_start: Samples,
    /// The host's retained position.
    pub retained: Samples,
}

impl StartTargets {
    /// The resolved, floored target of a start of `kind`.
    pub fn target(&self, kind: StartKind) -> Samples {
        match kind {
            StartKind::Start => followed_start_target(self.effective_cycle),
            StartKind::Continue => continue_target(self.retained, self.session_start),
        }
    }
}

/// The transition for the source-aware event `action` in `phase` with `facts`.
pub(super) fn next_source(phase: &TransportPhase, action: &SourceAction, facts: &Facts, targets: &StartTargets) -> Step {
    let col = Col::of(phase);
    match resolve(action.row(), col, facts.faulted) {
        Resolved::Refused(refusal) => Step { phase: *phase, effects: Vec::new(), result: Err(refusal) },
        Resolved::Ops(ops) => {
            let event = match *action {
                SourceAction::Start(start) => Event::PlayExact(targets.target(start.kind)),
                SourceAction::Stop => Event::Stop,
                SourceAction::Locate(at) => Event::Locate(at),
            };
            next_ops(phase, &event, facts, ops)
        }
        Resolved::ExactStart(kind) => next_ops(phase, &Event::PlayExact(targets.target(kind)), facts, cell(Row::C2, Col::S)),
        Resolved::Hold(_) => match *action {
            SourceAction::Start(start) => Step {
                phase: *phase,
                effects: vec![Effect::Hold(Held { start: StartCommand::Source(start), generation: facts.reset_generation })],
                result: Ok(Disposition::Held),
            },
            // Only a Start or Continue row has a hold cell.
            SourceAction::Stop | SourceAction::Locate(_) => Step { phase: *phase, effects: Vec::new(), result: Ok(Disposition::NoEffect) },
        },
    }
}

#[cfg(test)]
#[path = "source_reducer_tests.rs"]
mod source_reducer_tests;
