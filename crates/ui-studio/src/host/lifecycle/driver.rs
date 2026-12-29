//! The integration path (ADR 0062 slice S2d): the lifecycle's own state (the authoritative phase,
//! the request ledger, the held start and the deferred commands, `faulted`, speed, the reset
//! generation) and the adapter that applies a reducer step's effects in order through a [`Port`].
//!
//! The order the record requires, and where it is kept here:
//! - **retirement before the reducer**: [`Lifecycle::receipt`], [`Lifecycle::frontiers`] and
//!   [`Lifecycle::stage`] retire the fact in the ledger first and only then build the event (the
//!   receipts preamble of tables A);
//! - **stale work rejected, at drain and again at delivery**: they take the runtime the work was
//!   drained under and return nothing for another runtime; what they return is a [`Tagged`]
//!   event carrying that runtime through every queue (its fields private, made only here), and
//!   [`deliver_on`] checks it again and decides and applies it in the same call, so no decision
//!   made from it can be queued across a replacement. Host events go through [`admit_on`] with a
//!   [`HostEvent`], which refuses every drained kind; the raw reducer and the step application are
//!   private to the lifecycle module. So a drained event, or a decision made from one, acts only on
//!   the runtime it came from, with no caller discipline (the ledger contract: queued work never
//!   takes the runtime current when it is applied);
//! - **one ordered execution**: [`apply`] executes `Step::effects` front to back and each effect
//!   completes before the next begins, host effects included ([`Port::host`],
//!   [`Port::finish_pass`], [`Port::admit_held`]). The lifecycle is read through the [`Host`] at
//!   every effect: a nested admission made inside an effect (Park's held start, Return to Zero)
//!   runs on the same authoritative lifecycle, in place, without a second drain;
//! - **a failed submission creates no fact** (record section 6): only [`Submitted::Tracked`]
//!   reaches the ledger. A Stop refused without faulting is owed (W1) and the transition goes on
//!   (finalization still runs). A Start or Record refused without faulting applies nothing after
//!   it and goes where the record says for its cell (below, refusal destinations); a refused
//!   Record's prepared resources are cleaned up ([`Port::record_refused`]);
//!   effects before it stay applied (no rollback). A `Faulted` refusal creates neither a fact nor
//!   an owed Stop (E-4), in two cases. Outside a retirement it ends the application in the phase
//!   the transition began in, with [`Applied::faulted`] set: R13 is required next, and its cleanup
//!   finalizes the pass. Inside a retirement (a step that includes `RetireAll`: R13, the owed-Stop
//!   deadline's fault path, V3, V4b) a Faulted cleanup call does not abort: the retirement
//!   completes, and when the retirement does not itself fault (V3, V4b) [`Applied::faulted`] then
//!   means R13 is required afterward;
//! - **retirement on fault, replacement and shutdown**: `RetireAll` from the reducer (R13, V3,
//!   V4b) and [`Lifecycle::player_retired`] (the ledger's new runtime) empty the ledger, the held
//!   start and the deferred commands.
//! - **refusal destinations** (a submission refused without faulting), from the record per cell:
//!   a Start (C1 to C4, C9) or a render Play keeps the phase the
//!   transition began in; a Record from S, SP or P (C7) keeps it too and cleans up its preparation;
//!   the Resume's restart (H2) completes the Resume: Stopped, deferred commands released.
//! - **the speed invariant** (B7, record section 3): half speed only in StartPending or Playing.
//!   The reducer sets speed Normal on every transition out of those two phases; a step whose
//!   application ends outside them with half speed still set (HalfSpeed from Stopped whose start
//!   the Player refused, or refused with `Faulted`: its half speed was set before the submission
//!   and the phase went back to Stopped) sets speed Normal there too, on the Player as well.
//! - **continuation across a nested runtime replacement**: a transition installs its phase before
//!   its effects, and a submission's preconditions can replace the Player inside the submission (a
//!   session publication that needs the device reopened: V4a, the actual retirement and V4b run
//!   nested, and V4b installs Stopped for the new Player). The adapter compares the runtime number
//!   before and after each submission. When it changed and the submission was tracked, the request
//!   is a fact of the new runtime and the transition continues there: its phase is installed again
//!   over the one the nested retirement installed (a Start tracked on the new Player is StartPending,
//!   never Stopped with an executable Play). When it changed and the submission was refused or
//!   faulted, the phase the nested retirement installed stands: the phase the transition began in
//!   belonged to the retired runtime.

use super::held::{Deferred, HeldStart};
use super::intent::{PositionOrigin, continuation_of};
use super::ledger::{Ledger, Retired};
use super::phase::{AfterStop, TransportPhase};
use super::source_reducer::{SourceAction, StartTargets, next_source};
use super::types::{Effect, Event, Facts, Held, PlayOf, RecordStart, Speed, StartCommand, Step};
use std::time::Duration;
use transit_playback::CountIn;
use transit_playback::record::start::{Point, StartFailure, Ticket};
use transit_time::Samples;

/// A Player request the adapter submits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submission {
    Start(StartCommand),
    Record(RecordStart),
    /// The record-off `finish_recording` submits.
    RecordOff,
    /// The record-off entering RecordEnding submits to end the pass while playback continues
    /// (ADR 0069 section 9.2), tracked as the pass's ending record-off.
    EndingRecordOff,
    Stop,
    Locate(Samples),
    Release,
    SetLoop,
    RenderPlay,
}

/// What a submission returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Submitted<S> {
    /// It returned a sequence: a tracked fact from now on.
    Tracked(S),
    /// Refused without faulting (`Busy`, sequence exhaustion, another error): no fact. It carries
    /// the refusal's text, to show (section 6) and for the command's result (section 7).
    Refused(String),
    /// Refused with `PlayerError::Faulted`: no fact, nothing owed. Outside a retirement R13
    /// follows; inside one the retirement completes first.
    Faulted,
}

/// The host side of the adapter. Every call completes before the adapter goes on to the next
/// effect.
pub trait Port<S> {
    /// Submit one Player request.
    fn submit(&mut self, submission: Submission) -> Submitted<S>;
    /// Perform a host effect (positions, speed on the Player, messages, `fault_runtime()`, the
    /// render's cancel or obligations, ...), seeing the ledger as it stands. A render cancel or
    /// poll returns the render Stops it submitted or could not submit.
    fn host(&mut self, effect: Effect, requests: &Ledger<S>) -> Vec<Submitted<S>>;
    /// Finalize the pass (`finish_recording`), in its own internal order; returns its record-off
    /// submission when it made one. `faulted`: the runtime faulted, Player errors are ignored.
    /// `count_in`: the count-in the pass phase carried (B10: the plan lives in the phase), for the
    /// take's plan fallback. `record_off_sent`: the pass's record-off was already submitted (the
    /// pass is finalized from RecordEnding, ADR 0069 section 9.6), so none is submitted again.
    fn finish_pass(&mut self, faulted: bool, count_in: Option<CountIn>, record_off_sent: bool) -> Option<Submitted<S>>;
    /// Clean up the prepared resources of a Record whose submission was refused (preparation is
    /// not a fact, section 4).
    fn record_refused(&mut self, start: RecordStart);
    /// Admit Park's held start at completion, nested inside the transition.
    fn admit_held(&mut self, held: Held);
}

/// A port that holds the lifecycle it drives (the app's Player port: the lifecycle is the app's
/// own, so a nested admission made inside an effect, a held start's or Return to Zero's, sees and
/// changes the same authoritative lifecycle, in place, without a second drain).
pub trait Host<S, C>: Port<S> {
    fn lifecycle(&mut self) -> &mut Lifecycle<S, C>;
}

/// A lifecycle and a separate port (tests, and any port that does not hold its lifecycle).
struct Pair<'a, S, C, P> {
    lifecycle: &'a mut Lifecycle<S, C>,
    port: &'a mut P,
}

impl<S, C, P: Port<S>> Port<S> for Pair<'_, S, C, P> {
    fn submit(&mut self, submission: Submission) -> Submitted<S> {
        self.port.submit(submission)
    }
    fn host(&mut self, effect: Effect, requests: &Ledger<S>) -> Vec<Submitted<S>> {
        self.port.host(effect, requests)
    }
    fn finish_pass(&mut self, faulted: bool, count_in: Option<CountIn>, record_off_sent: bool) -> Option<Submitted<S>> {
        self.port.finish_pass(faulted, count_in, record_off_sent)
    }
    fn record_refused(&mut self, start: RecordStart) {
        self.port.record_refused(start);
    }
    fn admit_held(&mut self, held: Held) {
        self.port.admit_held(held);
    }
}

impl<S, C, P: Port<S>> Host<S, C> for Pair<'_, S, C, P> {
    fn lifecycle(&mut self) -> &mut Lifecycle<S, C> {
        self.lifecycle
    }
}

/// An event with the runtime it was drained under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tagged<T> {
    runtime: u64,
    event: T,
}

impl<T: Copy> Tagged<T> {
    /// The runtime the event was drained under.
    pub fn runtime(&self) -> u64 {
        self.runtime
    }

    /// The event, read only: it can act only through [`deliver_on`] (the raw reducer and the step
    /// application are private to the lifecycle module).
    pub fn event(&self) -> T {
        self.event
    }

    /// Test only: an event as if drained under `runtime`.
    #[cfg(test)]
    pub(crate) fn for_test(runtime: u64, event: T) -> Self {
        Self { runtime, event }
    }
}

/// An event that is not drained from a Player (a command, an observation, a timer, a device or
/// host event): the only kind [`Lifecycle::next`] and [`admit_on`] take. Receipts, frontiers,
/// stages and session notices are refused here and reach the reducer through [`deliver_on`] with
/// their runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostEvent(Event);

impl HostEvent {
    /// `None` for an event drained from a Player.
    pub fn new(event: Event) -> Option<Self> {
        let drained = matches!(
            event,
            Event::PlayApplied(_)
                | Event::PlayRefused(_)
                | Event::RecordAdmitted(_)
                | Event::RecordStarted { .. }
                | Event::RecordRefused { .. }
                | Event::StopFrontier
                | Event::RecordOffApplied
                | Event::RecordOffRefused
                | Event::EndingRecordOffApplied
                | Event::EndingRecordOffRefused
                | Event::LocateOrLoopReceipt { .. }
                | Event::ReleaseFrontier
                | Event::SessionRejected
                | Event::UntrackedRefusal
                | Event::StageCountingIn(_)
                | Event::StageWaiting(_)
                | Event::StageStarted { .. }
                | Event::StageFailed { .. }
                | Event::StageCancelled(_)
        );
        (!drained).then_some(Self(event))
    }

    /// The event.
    pub fn event(&self) -> Event {
        self.0
    }
}

/// The lifecycle's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lifecycle<S, C> {
    pub phase: TransportPhase,
    pub requests: Ledger<S>,
    pub held: HeldStart,
    pub deferred: Deferred<C>,
    pub faulted: bool,
    pub speed: Speed,
    pub reset_generation: u64,
}

impl<S, C> Default for Lifecycle<S, C> {
    fn default() -> Self {
        Self {
            phase: TransportPhase::Stopped,
            requests: Ledger::default(),
            held: HeldStart::default(),
            deferred: Deferred::default(),
            faulted: false,
            speed: Speed::Normal,
            reset_generation: 0,
        }
    }
}

/// What the host observes and owns besides the lifecycle's state, sampled for one transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Observed {
    pub playing: bool,
    pub position: Samples,
    pub cursor: Samples,
    /// A take plan, a recorder take pending, or a MIDI pass prepared.
    pub take_resources: bool,
    pub reopen_pending: bool,
    /// A track is silenced by a plug-in the engine took out.
    pub silenced: bool,
}

/// What applying one step did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied<C> {
    /// Commands released from the deferred list, in order, for the host to admit.
    pub released: Vec<C>,
    /// Submissions refused without faulting, in order (a refused Start or Record is the
    /// command's refusal).
    pub refused: Vec<Submission>,
    /// The first refusal's text (section 7: the command answers the first constituent refusal);
    /// later refusals never replace it.
    pub first_refusal: Option<String>,
    /// R13 is required next. Outside a retirement: a submission was refused with `Faulted`, and
    /// nothing after it was applied (the phase is the one the transition began in). Inside a
    /// retirement that does not fault (V3, V4b): a cleanup call came back `Faulted`, the
    /// retirement was nevertheless completed, and R13 is required afterward. An R13 application
    /// never sets it.
    pub faulted: bool,
    /// A command the deferred list refused (the reducer refuses the 33rd before it emits `Defer`,
    /// so this stays empty; kept so nothing is lost silently).
    pub overflow: Vec<C>,
    /// The step's command result.
    pub step: Step,
}

/// The receipt an action reported, as the host classified it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptKind {
    Applied,
    /// The Record's receipt reported the latch (`RecordingStarted`).
    Started(Point),
    Refused,
}

impl<S: Copy + Ord, C> Lifecycle<S, C> {
    /// The facts the reducer reads, after any retirement already applied.
    pub fn facts(&self, o: Observed) -> Facts {
        Facts {
            tracked: self.requests.tracked(),
            group: self.requests.group(),
            owed_stop_since: self.requests.owed_since(),
            held: self.held.get(),
            deferred: self.deferred.len(),
            reset_generation: self.reset_generation,
            speed: self.speed,
            playing: o.playing,
            position: o.position,
            cursor: o.cursor,
            faulted: self.faulted,
            finalizing: o.take_resources || self.requests.tracked().record_off,
            reopen_pending: o.reopen_pending,
            record_deferred: self.deferred.has_record(),
            silenced: o.silenced,
        }
    }

    /// The step for a command or host event (not drained from a Player) with the current facts.
    pub fn next(&self, event: &HostEvent, o: Observed) -> Step {
        self.step(&event.0, o)
    }

    fn step(&self, event: &Event, o: Observed) -> Step {
        super::next(&self.phase, event, &self.facts(o))
    }

    /// Admit a host event: decide and apply it in one call. `command` is the host command it
    /// admits (deferred when the step defers it); `now` stamps an owed Stop.
    pub fn admit(&mut self, event: HostEvent, o: Observed, command: Option<C>, now: Duration, port: &mut impl Port<S>) -> Applied<C> {
        admit_on(&mut Pair { lifecycle: self, port }, event, o, command, now)
    }

    /// ADR 0043 slice 1: the step for the source-aware event `action` with the current facts.
    pub fn next_source(&self, action: &SourceAction, targets: &StartTargets, o: Observed) -> Step {
        next_source(&self.phase, action, &self.facts(o), targets)
    }

    /// ADR 0043 slice 1: admit the source-aware event `action`, decided and applied in one call
    /// like [`Lifecycle::admit`]. It carries no host command, so it never defers one.
    pub fn admit_source(&mut self, action: SourceAction, targets: StartTargets, o: Observed, now: Duration, port: &mut impl Port<S>) -> Applied<C> {
        admit_source_on(&mut Pair { lifecycle: self, port }, action, targets, o, now)
    }

    /// Deliver an event drained from a Player: checked against the current runtime, then decided
    /// and applied in the same call, so no decision made from it can outlive a replacement. `None`
    /// (nothing applied) when it was drained under another runtime (a retired Player's), however
    /// long it was queued.
    pub fn deliver(&mut self, tagged: Tagged<Event>, o: Observed, now: Duration, port: &mut impl Port<S>) -> Option<Applied<C>> {
        deliver_on(&mut Pair { lifecycle: self, port }, tagged, o, now)
    }

    /// Test only: apply a step decided earlier (the driver's unit tests build steps by hand).
    #[cfg(test)]
    pub(super) fn apply(&mut self, step: Step, command: Option<C>, now: Duration, port: &mut impl Port<S>) -> Applied<C> {
        apply(&mut Pair { lifecycle: self, port }, step, command, now, Observed::default())
    }

    fn track(&mut self, submission: Submission, s: S) {
        match submission {
            Submission::Start(_) => self.requests.start(s),
            Submission::Record(start) => self.requests.record(s, start.ticket),
            Submission::RecordOff => self.requests.record_off(s),
            Submission::EndingRecordOff => self.requests.ending_record_off(s),
            Submission::Stop => self.requests.stop(s),
            Submission::Locate(at) => {
                // ADR 0043 slice 1: the Locate's position intention is kept with its reset
                // generation (observational; a local Locate has no source generation).
                self.requests.locate_from(s, at, PositionOrigin { reset_generation: self.reset_generation, ..PositionOrigin::default() })
            }
            Submission::Release => self.requests.release(s),
            Submission::SetLoop => self.requests.set_loop(s),
            Submission::RenderPlay => self.requests.render_play(s),
        }
    }

    /// An action receipt drained under `runtime`: the fact retires first, then the event it makes,
    /// tagged with that runtime (none for stale work, or for an applied receipt with no live fact).
    pub fn receipt(&mut self, runtime: u64, s: S, kind: ReceiptKind) -> Option<Tagged<Event>> {
        if runtime != self.requests.runtime() {
            return None;
        }
        let applied = kind != ReceiptKind::Refused;
        let event = match self.requests.receipt(runtime, s) {
            Retired::Start { current } if applied => Event::PlayApplied(PlayOf::Group { current }),
            Retired::Start { current } => Event::PlayRefused(PlayOf::Group { current }),
            Retired::RenderPlay if applied => Event::PlayApplied(PlayOf::Render),
            Retired::RenderPlay => Event::PlayRefused(PlayOf::Render),
            Retired::Record(ticket) => match kind {
                ReceiptKind::Started(latch) => Event::RecordStarted { ticket, latch },
                ReceiptKind::Applied => Event::RecordAdmitted(ticket),
                ReceiptKind::Refused => Event::RecordRefused { ticket, retired_by_stage: false },
            },
            Retired::RecordOff if applied => Event::RecordOffApplied,
            Retired::RecordOff => Event::RecordOffRefused,
            Retired::EndingRecordOff if applied => Event::EndingRecordOffApplied,
            Retired::EndingRecordOff => Event::EndingRecordOffRefused,
            Retired::Locate | Retired::SetLoop => Event::LocateOrLoopReceipt { applied },
            Retired::Nothing if applied => return None,
            Retired::Nothing => Event::UntrackedRefusal,
        };
        Some(Tagged { runtime, event })
    }

    /// The acknowledgment frontiers drained under `runtime`: the Stops and releases at or before
    /// them retire first; the tagged events they make, in order (the Stop frontier, then the
    /// release's).
    pub fn frontiers(&mut self, runtime: u64, stop: S, release: S) -> Vec<Tagged<Event>> {
        let retired = self.requests.frontiers(runtime, stop, release);
        let mut events = Vec::new();
        if retired.stops {
            events.push(Tagged { runtime, event: Event::StopFrontier });
        }
        if retired.release {
            events.push(Tagged { runtime, event: Event::ReleaseFrontier });
        }
        events
    }

    /// The record start's stage read under `runtime` for `ticket`. A Failed or Cancelled stage
    /// retires its Record first; the event names the ticket, and the reducer acts on it only when
    /// it is the current pass's.
    pub fn stage(&mut self, runtime: u64, ticket: Ticket, stage: Stage) -> Option<Tagged<Event>> {
        if runtime != self.requests.runtime() {
            return None;
        }
        let event = match stage {
            Stage::CountingIn => Event::StageCountingIn(ticket),
            Stage::Waiting => Event::StageWaiting(ticket),
            Stage::Started(latch) => Event::StageStarted { ticket, latch },
            Stage::Failed(failure) => {
                self.requests.terminal_stage(runtime, ticket);
                Event::StageFailed { ticket, failure }
            }
            Stage::Cancelled => {
                self.requests.terminal_stage(runtime, ticket);
                Event::StageCancelled(ticket)
            }
        };
        Some(Tagged { runtime, event })
    }

    /// The old Player's actual retirement: every fact retired and a new runtime, the held start
    /// and the deferred commands discarded (V4b's own `RetireAll` and `ClearFaulted` follow
    /// through the application).
    pub fn player_retired(&mut self) {
        self.requests.retire_runtime();
        self.held.drop_held();
        self.deferred.discard();
    }
}

/// A host effect, seeing the ledger as it stands (a snapshot: the host may change the lifecycle
/// through a nested admission while it runs).
fn host_effect<S: Copy + Ord, C, H: Host<S, C>>(h: &mut H, effect: Effect) -> Vec<Submitted<S>> {
    let requests = h.lifecycle().requests.clone();
    h.host(effect, &requests)
}

/// The count-in a pass phase carries (B10), for the take's plan fallback.
fn pass_count_in(phase: &TransportPhase) -> Option<CountIn> {
    match *phase {
        TransportPhase::RecordPending { count_in, .. }
        | TransportPhase::WaitingForClock { count_in, .. }
        | TransportPhase::Recording { count_in, .. }
        | TransportPhase::RecordEnding { count_in, .. } => count_in,
        TransportPhase::CountIn { plan, .. } => Some(plan),
        _ => None,
    }
}

/// Admit a host event on the lifecycle `h` holds: decide and apply it in one call. `command` is the
/// host command it admits (deferred when the step defers it); `now` stamps an owed Stop.
pub fn admit_on<S: Copy + Ord, C, H: Host<S, C>>(h: &mut H, event: HostEvent, o: Observed, command: Option<C>, now: Duration) -> Applied<C> {
    let step = h.lifecycle().step(&event.0, o);
    apply(h, step, command, now, o)
}

/// Admit the source-aware event `action` on the lifecycle `h` holds (ADR 0043 slice 1; the host's
/// `Cause::Source` from installment 1f): decided and applied in one call.
pub fn admit_source_on<S: Copy + Ord, C, H: Host<S, C>>(
    h: &mut H,
    action: SourceAction,
    targets: StartTargets,
    o: Observed,
    now: Duration,
) -> Applied<C> {
    let step = h.lifecycle().next_source(&action, &targets, o);
    apply(h, step, None, now, o)
}

/// Deliver an event drained from a Player on the lifecycle `h` holds: checked against the current
/// runtime, then decided and applied in the same call. `None` (nothing applied) for another
/// runtime's.
pub fn deliver_on<S: Copy + Ord, C, H: Host<S, C>>(h: &mut H, tagged: Tagged<Event>, o: Observed, now: Duration) -> Option<Applied<C>> {
    if tagged.runtime != h.lifecycle().requests.runtime() {
        return None;
    }
    let step = h.lifecycle().step(&tagged.event, o);
    Some(apply(h, step, None, now, o))
}

/// Apply `step` in order, each effect completing before the next, then keep the speed invariant
/// (B7, module notes). Private: a step is applied only by [`admit_on`] and [`deliver_on`], right
/// where it is decided. The lifecycle is read through the host at every effect, so what a nested
/// admission inside an effect changed is what the next effect sees. `o`: what the step was decided
/// with, for a transition the application itself requires (R8 after a refused ending record-off).
fn apply<S: Copy + Ord, C, H: Host<S, C>>(h: &mut H, step: Step, command: Option<C>, now: Duration, o: Observed) -> Applied<C> {
    let out = apply_effects(h, step, command, now, o);
    let l = h.lifecycle();
    // ADR 0043 slice 1, observational: the continuation (Park's or Resume's target) the phase now
    // carries; it changes nothing the ledger submits, retires, counts or blocks on.
    l.requests.observe_continuation(continuation_of(&l.phase), l.reset_generation, None);
    if l.speed == Speed::Half && !matches!(l.phase, TransportPhase::StartPending | TransportPhase::Playing) {
        l.speed = Speed::Normal;
        host_effect(h, Effect::SetSpeed(Speed::Normal));
    }
    out
}

/// The effects of `step`, in order (see [`apply`]).
fn apply_effects<S: Copy + Ord, C, H: Host<S, C>>(h: &mut H, step: Step, command: Option<C>, now: Duration, o: Observed) -> Applied<C> {
    let mut out =
        Applied { released: Vec::new(), refused: Vec::new(), first_refusal: None, faulted: false, overflow: Vec::new(), step: step.clone() };
    if step.result.is_err() {
        // A refusal keeps the phase and has no effect.
        return out;
    }
    // A retirement (R13, the owed-Stop deadline's fault path, V3, V4b) completes despite a
    // Faulted submission among its cleanup calls (section 4: "cleanup calls that fail create
    // no facts"; section 11: "R13 and V3 cancel the render first and then retire every fact,
    // including what the cancel returned"). Outside one, a Faulted refusal ends the application
    // and requests R13. A Faulted refusal inside a retirement that does not fault (V3, V4b)
    // still requests R13 once it is done.
    let retirement = step.effects.contains(&Effect::RetireAll);
    let fault_path = step.effects.contains(&Effect::SetFaulted);
    let began = h.lifecycle().phase;
    let count_in = pass_count_in(&began);
    h.lifecycle().phase = step.phase;
    let mut command = command;
    for effect in step.effects {
        let submission = match effect {
            Effect::SubmitStart(start) => Some(Submission::Start(start)),
            Effect::SubmitRecord(start) => Some(Submission::Record(start)),
            Effect::SubmitStop | Effect::RetryOwedStop => Some(Submission::Stop),
            Effect::SubmitRecordOff => Some(Submission::EndingRecordOff),
            Effect::SubmitLocate(at) => Some(Submission::Locate(at)),
            Effect::SubmitRelease => Some(Submission::Release),
            Effect::SubmitSetLoop => Some(Submission::SetLoop),
            Effect::SubmitRenderPlay => Some(Submission::RenderPlay),
            _ => None,
        };
        if let Some(submission) = submission {
            // The continuation rule across a nested runtime replacement (see the module notes): a
            // submission whose preconditions replaced the Player is tracked on the new runtime.
            let runtime = h.lifecycle().requests.runtime();
            let result = h.submit(submission);
            let replaced = h.lifecycle().requests.runtime() != runtime;
            // W1 in Rendering retries the render's own owed Stop: once sent it is a render Stop,
            // which E5 waits for until its frontier acknowledges it (record section 11).
            let render_retry = effect == Effect::RetryOwedStop && matches!(began, TransportPhase::Rendering { .. });
            match result {
                Submitted::Tracked(s) if render_retry => h.lifecycle().requests.render_stop(s),
                Submitted::Tracked(s) => {
                    if replaced {
                        h.lifecycle().phase = step.phase;
                    }
                    h.lifecycle().track(submission, s);
                }
                Submitted::Refused(text) => {
                    out.refused.push(submission);
                    out.first_refusal.get_or_insert(text);
                    match submission {
                        Submission::Stop => h.lifecycle().requests.owe_stop(now),
                        Submission::Start(_) | Submission::RenderPlay => {
                            if !replaced {
                                h.lifecycle().phase = began;
                            }
                            return out;
                        }
                        Submission::Record(start) => {
                            h.record_refused(start);
                            if let TransportPhase::StopPending { then: AfterStop::Resume(_) } = began {
                                // H2: the Resume's restart refused locally completes the Resume:
                                // Stopped, the finished take preserved, the reason shown (the
                                // host's refusal text), the deferred commands released (section
                                // 10; tables A H2).
                                let l = h.lifecycle();
                                l.phase = TransportPhase::Stopped;
                                out.released.extend(l.deferred.release(l.reset_generation));
                            } else if !replaced {
                                h.lifecycle().phase = began;
                            }
                            return out;
                        }
                        Submission::EndingRecordOff if !replaced => {
                            // ADR 0069 section 9.2: a record-off submission that fails without a
                            // fault is handled as R8 in RecordEnding (STp!, Tp; deferred
                            // discarded), applied here, in the phase this transition entered.
                            let r8 = h.lifecycle().step(&Event::EndingRecordOffRefused, o);
                            let nested = apply_effects(h, r8, None, now, o);
                            out.released.extend(nested.released);
                            out.refused.extend(nested.refused);
                            out.overflow.extend(nested.overflow);
                            out.faulted |= nested.faulted;
                            return out;
                        }
                        Submission::RecordOff | Submission::EndingRecordOff | Submission::Locate(_) | Submission::Release | Submission::SetLoop => {}
                    }
                }
                Submitted::Faulted if retirement => out.faulted |= !fault_path,
                Submitted::Faulted => {
                    out.faulted = true;
                    if !replaced {
                        h.lifecycle().phase = began;
                    }
                    return out;
                }
            }
            continue;
        }
        match effect {
            Effect::FinishPass => {
                let faulted = h.lifecycle().faulted;
                // From RecordEnding the pass's record-off is submitted already (ADR 0069 section
                // 9.6: "the record-off already tracked is not submitted again").
                let record_off_sent = matches!(began, TransportPhase::RecordEnding { .. });
                match h.finish_pass(faulted, count_in, record_off_sent) {
                    Some(Submitted::Tracked(s)) if !faulted => h.lifecycle().requests.record_off(s),
                    Some(Submitted::Refused(text)) => {
                        out.refused.push(Submission::RecordOff);
                        out.first_refusal.get_or_insert(text);
                    }
                    Some(Submitted::Faulted) if retirement => out.faulted |= !fault_path && !faulted,
                    Some(Submitted::Faulted) if !faulted => {
                        out.faulted = true;
                        h.lifecycle().phase = began;
                        return out;
                    }
                    _ => {}
                }
            }
            Effect::NewGroup => h.lifecycle().requests.new_group(),
            Effect::CloseGroup => h.lifecycle().requests.close_group(),
            Effect::GroupApplied => h.lifecycle().requests.group_applied(),
            Effect::RetireAll => {
                // The host's part (finalizing prepared resources) sees the facts it retires;
                // then every fact, the held start and the deferred commands are retired.
                host_effect(h, effect);
                let l = h.lifecycle();
                l.requests.retire_all();
                l.held.drop_held();
                l.deferred.discard();
            }
            Effect::SetFaulted => h.lifecycle().faulted = true,
            Effect::ClearFaulted => h.lifecycle().faulted = false,
            Effect::SetSpeed(speed) => {
                h.lifecycle().speed = speed;
                host_effect(h, effect);
            }
            Effect::Hold(held) => h.lifecycle().held.hold(held),
            Effect::DropHeld => h.lifecycle().held.drop_held(),
            Effect::Defer => {
                if let Some(c) = command.take() {
                    let l = h.lifecycle();
                    let generation = l.reset_generation;
                    out.overflow.extend(l.deferred.defer_all([c], generation));
                }
            }
            Effect::DeferRecord => {
                if let Some(c) = command.take() {
                    let l = h.lifecycle();
                    let generation = l.reset_generation;
                    if let Err((_, c)) = l.deferred.defer_record(c, generation) {
                        out.overflow.push(c);
                    }
                }
            }
            Effect::CancelDeferredRecord => h.lifecycle().deferred.cancel_record(),
            Effect::DiscardDeferred => h.lifecycle().deferred.discard(),
            Effect::ReleaseDeferred => {
                let l = h.lifecycle();
                let generation = l.reset_generation;
                out.released.extend(l.deferred.release(generation));
            }
            Effect::AdmitHeld => {
                let l = h.lifecycle();
                let generation = l.reset_generation;
                if let Some(held) = l.held.take_current(generation) {
                    h.admit_held(held);
                }
            }
            Effect::CancelRender(_) | Effect::TrackRenderObligations => {
                // Every returned Stop is booked first (a Faulted one creates no fact and is not
                // owed). A fault among them ends the application outside a retirement (R13
                // required); inside one the retirement goes on and covers what was booked.
                let mut faulted = false;
                for stop in host_effect(h, effect) {
                    match stop {
                        Submitted::Tracked(s) => h.lifecycle().requests.render_stop(s),
                        Submitted::Refused(_) => h.lifecycle().requests.owe_stop(now),
                        Submitted::Faulted => faulted = true,
                    }
                }
                if faulted && retirement {
                    out.faulted |= !fault_path;
                } else if faulted {
                    out.faulted = true;
                    h.lifecycle().phase = began;
                    return out;
                }
            }
            other => {
                host_effect(h, other);
            }
        }
    }
    out
}

/// A record start's stage as the host read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    CountingIn,
    Waiting,
    Started(Point),
    Failed(StartFailure),
    Cancelled,
}

#[cfg(test)]
#[path = "driver_tests.rs"]
mod driver_tests;
