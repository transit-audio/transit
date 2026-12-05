//! The reducer's data (ADR 0062, slice S2a): the events, the facts it reads, the effects and
//! results it gives. Split from the interpreter ([`super::reducer`]) unchanged.

use super::matrix::{Refusal, Row};
use super::phase::{CancelReason, RenderOutcome, TransportPhase};
use std::time::Duration;
use transit_playback::CountIn;
use transit_playback::record::start::{Point, StartFailure, Ticket};
use transit_time::Samples;

/// Resume defers at most this many commands; one more is refused (record section 4, U-3).
pub const DEFERRED_LIMIT: usize = 32;
/// An owed Stop still unsent this long after it was first owed faults the runtime (U-1).
pub const OWED_STOP_DEADLINE: Duration = Duration::from_secs(2);

/// The transport speed (record section 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Speed {
    #[default]
    Normal,
    Half,
}

/// A prepared record start: the ticket and what the start is submitted with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordStart {
    pub ticket: Ticket,
    pub from: Option<Samples>,
    pub count_in: Option<CountIn>,
}

impl RecordStart {
    /// A punch into existing playback: prepared without a start position (record section 3).
    pub fn punch(&self) -> bool {
        self.from.is_none()
    }
}

/// What preparing a record start gave: the start, or the local refusal (Ta, Te).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordPrep {
    Ready(RecordStart),
    NoArmedTrack,
    Cannot,
}

/// A start command, as submitted or held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartCommand {
    Play,
    PlayExact(Samples),
    PlaySelection,
    TogglePlay,
    Record,
    HalfSpeed,
}

/// Park's one held start, stamped with the reset generation current when it was held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    pub start: StartCommand,
    pub generation: u64,
}

/// Which Play a Play receipt acknowledges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayOf {
    /// A start group's member; `current` when its group is the current one; `newest` when the host
    /// matched it, by runtime and sequence, to the newest Play-family start it submitted with no
    /// Stop submitted since (its Play slot): with `pass_guards=false`, a refusal of that start
    /// during a pass ends the pass (S2d's activation rule).
    Group { current: bool, newest: bool },
    /// The render's Play.
    Render,
}

/// An event: one row of the matrix each (see [`Event::row`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Play,
    PlayExact(Samples),
    PlaySelection,
    TogglePlay,
    Stop,
    Pause,
    Record(RecordPrep),
    Locate(Samples),
    HalfSpeed,
    Scrub(Samples),
    AllNotesOff,
    ResetSession,
    RulerClick(Samples),
    PlayApplied(PlayOf),
    PlayRefused(PlayOf),
    RecordAdmitted(Ticket),
    RecordStarted {
        ticket: Ticket,
        latch: Point,
    },
    /// `retired_by_stage`: a Failed or Cancelled stage already retired the Record.
    RecordRefused {
        ticket: Ticket,
        retired_by_stage: bool,
    },
    StopFrontier,
    RecordOffApplied,
    RecordOffRefused,
    LocateOrLoopReceipt {
        applied: bool,
    },
    ReleaseFrontier,
    SessionRejected,
    UntrackedRefusal,
    PlayerFaulted,
    StageCountingIn(Ticket),
    StageWaiting(Ticket),
    StageStarted {
        ticket: Ticket,
        latch: Point,
    },
    /// The stage's `Failed(failure)`: the failure text comes from it (Tf).
    StageFailed {
        ticket: Ticket,
        failure: StartFailure,
    },
    StageCancelled(Ticket),
    StoppedByItself,
    PlaybackObserved,
    RenderStart,
    RenderCancel(CancelReason),
    RenderPoll,
    RenderResult(RenderOutcome),
    RenderSettled,
    /// The owed-Stop retry on a host tick, at the monotonic time `now`.
    OwedStop {
        now: Duration,
    },
    OutputTrouble,
    InputTrouble,
    DriverReset,
    ReplaceRequested,
    OldPlayerRetired,
    MidiTransportLost,
    InputLoss,
    LoopChanged,
    LapLimit,
    ResumeCheck(RecordPrep),
}

impl Event {
    /// The event's row in tables.md section A.
    pub fn row(&self) -> Row {
        match self {
            Event::Play => Row::C1,
            Event::PlayExact(_) => Row::C2,
            Event::PlaySelection => Row::C3,
            Event::TogglePlay => Row::C4,
            Event::Stop => Row::C5,
            Event::Pause => Row::C6,
            Event::Record(_) => Row::C7,
            Event::Locate(_) => Row::C8,
            Event::HalfSpeed => Row::C9,
            Event::Scrub(_) => Row::C10,
            Event::AllNotesOff => Row::C11,
            Event::ResetSession => Row::C12,
            Event::RulerClick(_) => Row::C13,
            Event::PlayApplied(_) => Row::R1,
            Event::PlayRefused(_) => Row::R2,
            Event::RecordAdmitted(_) => Row::R3,
            Event::RecordStarted { .. } => Row::R4,
            Event::RecordRefused { .. } => Row::R5,
            Event::StopFrontier => Row::R6,
            Event::RecordOffApplied => Row::R7,
            Event::RecordOffRefused => Row::R8,
            Event::LocateOrLoopReceipt { .. } => Row::R9,
            Event::ReleaseFrontier => Row::R10,
            Event::SessionRejected => Row::R11,
            Event::UntrackedRefusal => Row::R12,
            Event::PlayerFaulted => Row::R13,
            Event::StageCountingIn(_) => Row::O1,
            Event::StageWaiting(_) => Row::O2,
            Event::StageStarted { .. } => Row::O3,
            Event::StageFailed { .. } => Row::O4,
            Event::StageCancelled(_) => Row::O5,
            Event::StoppedByItself => Row::O6,
            Event::PlaybackObserved => Row::O7,
            Event::RenderStart => Row::E1,
            Event::RenderCancel(_) => Row::E2,
            Event::RenderPoll => Row::E3a,
            Event::RenderResult(_) => Row::E3,
            Event::RenderSettled => Row::E5,
            Event::OwedStop { .. } => Row::W1,
            Event::OutputTrouble => Row::V1,
            Event::InputTrouble => Row::V2,
            Event::DriverReset => Row::V3,
            Event::ReplaceRequested => Row::V4a,
            Event::OldPlayerRetired => Row::V4b,
            Event::MidiTransportLost => Row::V5,
            Event::InputLoss => Row::V6,
            Event::LoopChanged => Row::L1,
            Event::LapLimit => Row::T1,
            Event::ResumeCheck(_) => Row::H2,
        }
    }

    /// The target position the event names.
    pub(super) fn at(&self) -> Option<Samples> {
        match *self {
            Event::PlayExact(at) | Event::Locate(at) | Event::Scrub(at) | Event::RulerClick(at) => Some(at),
            _ => None,
        }
    }

    /// The record-start ticket a receipt or stage names.
    pub(super) fn ticket(&self) -> Option<Ticket> {
        match *self {
            Event::RecordAdmitted(t)
            | Event::RecordStarted { ticket: t, .. }
            | Event::RecordRefused { ticket: t, .. }
            | Event::StageCountingIn(t)
            | Event::StageWaiting(t)
            | Event::StageStarted { ticket: t, .. }
            | Event::StageFailed { ticket: t, .. }
            | Event::StageCancelled(t) => Some(t),
            _ => None,
        }
    }

    /// The start this command submits or holds.
    pub(super) fn start(&self) -> Option<StartCommand> {
        match *self {
            Event::Play => Some(StartCommand::Play),
            Event::PlayExact(at) => Some(StartCommand::PlayExact(at)),
            Event::PlaySelection => Some(StartCommand::PlaySelection),
            Event::TogglePlay => Some(StartCommand::TogglePlay),
            Event::Record(_) => Some(StartCommand::Record),
            Event::HalfSpeed => Some(StartCommand::HalfSpeed),
            _ => None,
        }
    }

    /// The prepared record start the event carries.
    pub(super) fn prep(&self) -> Option<RecordPrep> {
        match *self {
            Event::Record(prep) | Event::ResumeCheck(prep) => Some(prep),
            _ => None,
        }
    }

    /// Why a render cancelled by this event was cancelled.
    pub(super) fn cancel_reason(&self) -> CancelReason {
        match *self {
            Event::RenderCancel(reason) => reason,
            Event::AllNotesOff => CancelReason::AllNotesOff,
            Event::ResetSession => CancelReason::SessionReplaced,
            Event::OutputTrouble => CancelReason::DeviceLost,
            // V4a cites the reopen text (`finish/realtime.rs:26`).
            Event::DriverReset | Event::ReplaceRequested => CancelReason::Reopen,
            Event::PlayerFaulted | Event::OwedStop { .. } => CancelReason::Fault,
            _ => CancelReason::Dialog,
        }
    }

    /// The message a `msg` cell shows for this event.
    pub(super) fn message(&self) -> Option<Message> {
        match *self {
            Event::SessionRejected => Some(Message::SessionRejected),
            Event::PlayerFaulted | Event::OwedStop { .. } => Some(Message::Fault),
            Event::OutputTrouble => Some(Message::OutputTrouble),
            Event::InputTrouble => Some(Message::InputTrouble),
            Event::DriverReset => Some(Message::DriverReset),
            Event::MidiTransportLost => Some(Message::MidiTransportLost),
            Event::InputLoss => Some(Message::InputLoss),
            _ => None,
        }
    }
}

/// The tracked requests (record section 4), counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tracked {
    /// Play-family starts, in every group.
    pub starts: u32,
    pub record: bool,
    pub record_off: bool,
    pub stops: u32,
    pub locates: u32,
    pub release: bool,
    pub set_loop: bool,
    pub render_play: bool,
    pub render_stops: u32,
}

impl Tracked {
    /// Nothing is tracked.
    pub fn none(&self) -> bool {
        *self == Tracked::default()
    }
}

/// The current start group: its live members and its `applied` bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StartGroup {
    pub members: u32,
    pub applied: bool,
}

/// The facts beside the phase that the matrix reads (record section 3), after the event's own
/// retirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Facts {
    pub tracked: Tracked,
    pub group: StartGroup,
    /// When the owed Stop was first owed (monotonic), if one is owed.
    pub owed_stop_since: Option<Duration>,
    pub held: Option<Held>,
    /// How many commands Resume has deferred.
    pub deferred: usize,
    pub reset_generation: u64,
    pub speed: Speed,
    /// Observed playback and position, sampled together (fresh at admission step 3).
    pub playing: bool,
    pub position: Samples,
    /// The working cursor.
    pub cursor: Samples,
    pub faulted: bool,
    /// A take plan, a recorder take pending, a MIDI pass prepared, or record-off tracked.
    pub finalizing: bool,
    /// A device reopen is pending (refusal Tr).
    pub reopen_pending: bool,
    /// Which final cells are active (the record's Slices, S2d's activation).
    pub selectors: Selectors,
    /// The ticket of the WaitingForClock pass whose start an admitted compatibility Play-family
    /// start cancels (`pass_guards=false`, S2d's activation rule): its `Cancelled` stage keeps
    /// the pass. Kept through the start's receipt; cleared when the pass ends or the runtime
    /// retires.
    pub compat_cancel: Option<Ticket>,
}

/// The four compatibility selectors of the record (Slices, S2d's activation): each false keeps
/// today's behavior by its literal compatibility rule until its slice sets it. [`Selectors::FINAL`]
/// is the literal matrix (every selector set); the default, so a table test reads the final cells.
/// [`Selectors::S2D`] is what slice S2d runs with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selectors {
    /// False until S2e: WaitingForClock's Play and Toggle use today's observed-playing and
    /// pending-start conditions, a permitted Play tracked while the pass phase is kept;
    /// PlayExact in RP, CI, W, R and PlaySelection in RP, W, R submit a tracked Play while the pass
    /// phase is kept (PlaySelection still cancels in CI).
    pub pass_guards: bool,
    /// False until S2g: today's speed changes (normal speed set with every Stop, at a natural end
    /// and half speed by HalfSpeed); the phase and speed invariant is not enforced.
    pub speed_invariant: bool,
    /// False until S2g: a stopped Pause enters StopPending Park with `end` AtCursor and submits
    /// its Stop (owed by W1 if refused); it completes by R6.
    pub pause_noop: bool,
    /// False until S2e: the render-running interlock is kept outside the phase; the render rows
    /// have no effect.
    pub render_as_phase: bool,
}

impl Selectors {
    /// The literal matrix: every final cell.
    pub const FINAL: Selectors = Selectors { pass_guards: true, speed_invariant: true, pause_noop: true, render_as_phase: true };
    /// Slice S2d: every selector false.
    pub const S2D: Selectors = Selectors { pass_guards: false, speed_invariant: false, pause_noop: false, render_as_phase: false };
}

impl Default for Selectors {
    fn default() -> Self {
        Selectors::FINAL
    }
}

impl Facts {
    /// `exclusive_ok` (record section 8), read in Stopped: nothing tracked, owed, held or
    /// deferred, not finalizing, not faulted.
    pub fn exclusive_ok(&self) -> bool {
        self.tracked.none() && self.owed_stop_since.is_none() && self.held.is_none() && self.deferred == 0 && !self.finalizing && !self.faulted
    }
}

/// A status outcome (record section 12); the display arbitration is slice S2f's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Playing,
    Recording,
    Stopped,
    AllNotesOff,
}

/// A message a transition shows. The texts stay with the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    /// Tp, once per request identity.
    PlayerRefusal,
    /// Tf, once per ticket: the stage's own failure.
    StageFailure(StartFailure),
    Fault,
    OutputTrouble,
    InputTrouble,
    DriverReset,
    MidiTransportLost,
    InputLoss,
    SessionRejected,
    /// The lap limit's own Note (tables.md section E).
    LapLimit,
    /// The result's or the cancellation reason's message (E5).
    RenderSettled {
        result: Option<RenderOutcome>,
        reason: Option<CancelReason>,
    },
    /// The Resume's record start was refused locally (H2): the reason shown.
    ResumeRefused(Refusal),
}

/// What a transition does besides the phase, in the order its cell names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    SubmitStart(StartCommand),
    NewGroup,
    CloseGroup,
    GroupApplied,
    SetSpeed(Speed),
    SetRetained(Samples),
    SetCursor(Samples),
    SetPosition(Samples),
    /// Held until the stop completes, replacing any held start.
    Hold(Held),
    DropHeld,
    Defer,
    DiscardDeferred,
    ReleaseDeferred,
    /// `finish_recording`: a take with content is placed, an empty one discarded.
    FinishPass,
    /// Submit a Stop; the host owes it (W1) if the Player refuses it without faulting.
    SubmitStop,
    /// Submit the prepared record start (its punch is [`RecordStart::punch`]).
    SubmitRecord(RecordStart),
    SubmitLocate(Samples),
    SubmitRelease,
    SubmitSetLoop,
    MarkLoopSeen,
    KeepWantedLoop,
    CancelRender(CancelReason),
    SubmitRenderPlay,
    TrackRenderObligations,
    DisposeRenderWithoutStop,
    /// Return to Zero, with its nested Locate, inside the Park completion.
    ReturnToZero,
    /// Admit the held start (current reset generation) as a nested admission.
    AdmitHeld,
    /// Schedule the Resume check (H2) at H4; it rechecks its full precondition with fresh facts
    /// before preparation and submission.
    ResumeCheck,
    /// Perform the Reset after the render settled.
    ResetContinuation,
    /// Retire every fact and owed Stop, close every group, discard held and deferred work,
    /// finalize the prepared resources.
    RetireAll,
    SetFaulted,
    ClearFaulted,
    FaultRuntime,
    RetryOwedStop,
    CancelOffers,
    SetRecovering,
    LogAdopted,
    Message(Message),
    Outcome(Outcome),
}

/// What a command returns when it is not refused (record section 7, results).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    Submitted,
    Held,
    Deferred,
    NoEffect,
}

/// One transition: the phase entered, its effects, and the command's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub phase: TransportPhase,
    pub effects: Vec<Effect>,
    pub result: Result<Disposition, Refusal>,
}
