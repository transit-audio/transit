//! The reducer's data (ADR 0062, slice S2a): the events, the facts it reads, the effects and
//! results it gives. Split from the interpreter ([`super::reducer`]) unchanged.

use super::matrix::{Refusal, Row};
use super::phase::{CancelReason, RenderOutcome, TransportPhase};
use super::source_reducer::SourceStart;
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

impl Speed {
    /// The playback rate: 1 at normal speed, 0.5 at half.
    pub fn rate(self) -> f64 {
        match self {
            Speed::Normal => 1.0,
            Speed::Half => 0.5,
        }
    }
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
    /// ADR 0043 slice 1: a selected-source Start or Continue held in Park's one held-start slot,
    /// with its kind and generations, its target not yet resolved (resolved only when Park
    /// completes and the held request is admitted). Never submitted as itself.
    Source(SourceStart),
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
    /// A start group's member; `current` when its group is the current one.
    Group { current: bool },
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
    /// The receipt of the record-off RecordEnding submitted to end the current pass, applied (R7;
    /// ADR 0069 section 9). Another record-off's receipt is [`Event::RecordOffApplied`].
    EndingRecordOffApplied,
    /// That record-off refused, by its receipt or at its submission (R8; ADR 0069 section 9.2).
    EndingRecordOffRefused,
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
    /// The audio thread ended the pass itself: following took the playback away from under it (#940).
    PassEndedByCallback,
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
            Event::RecordOffApplied | Event::EndingRecordOffApplied => Row::R7,
            Event::RecordOffRefused | Event::EndingRecordOffRefused => Row::R8,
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
            Event::PassEndedByCallback => Row::O8,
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
    /// A Record is among the deferred commands (ADR 0069 section 9.5: a second one cancels both).
    pub record_deferred: bool,
}

impl Facts {
    /// `exclusive_ok` (record section 8), read in Stopped: nothing tracked, owed, held or
    /// deferred, not finalizing, not faulted.
    pub fn exclusive_ok(&self) -> bool {
        self.tracked.none() && self.owed_stop_since.is_none() && self.held.is_none() && self.deferred == 0 && !self.finalizing && !self.faulted
    }
}

/// A status outcome (record section 12), written by [`super::StatusLine::transition`].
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
    /// A Record arrived in RecordEnding while a Record was deferred: both are removed (ADR 0069
    /// section 9.5), "Record cancelled".
    RecordCancelled,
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
    /// Defer the Record being admitted, marked as a Record (ADR 0069 section 9.5).
    DeferRecord,
    /// Remove the deferred Record: a second Record in RecordEnding cancels the first (ADR 0069
    /// section 9.5).
    CancelDeferredRecord,
    DiscardDeferred,
    ReleaseDeferred,
    /// `finish_recording`: a take with content is placed, an empty one discarded.
    FinishPass,
    /// Submit the record-off that ends the pass while playback continues, tracked as the pass's
    /// ending record-off (RecordEnding's entry, ADR 0069 section 9.2).
    SubmitRecordOff,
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
