//! The unattached integration path (ADR 0062 slice S2d, before the activation): the lifecycle's
//! own state (the authoritative phase, the request ledger, the held start and the deferred
//! commands, `faulted`, speed, the reset generation) and the adapter that applies a reducer step's
//! effects in order through a [`Port`].
//!
//! The order the record requires, and where it is kept here:
//! - **retirement before the reducer**: [`Lifecycle::receipt`], [`Lifecycle::frontiers`] and
//!   [`Lifecycle::stage`] retire the fact in the ledger first and only then build the event (the
//!   receipts preamble of tables A);
//! - **stale work rejected, at drain and again at delivery**: they take the runtime the work was
//!   drained under and return nothing for another runtime; what they return is a [`Tagged`]
//!   event carrying that runtime through every queue (its fields private, made only here), and
//!   [`Lifecycle::deliver`] checks it again and decides and applies it in the same call, so no
//!   decision made from it can be queued across a replacement. Host events go through
//!   [`Lifecycle::admit`] with a [`HostEvent`], which refuses every drained kind; the raw reducer
//!   and the step application are private to the lifecycle module. So a drained event, or a
//!   decision made from one, acts only on the runtime it came from, with no caller discipline (the
//!   ledger contract: queued work never takes the runtime current when it is applied);
//! - **one ordered execution**: [`Lifecycle::apply`] executes `Step::effects` front to back and
//!   each effect completes before the next begins, host effects included ([`Port::host`],
//!   [`Port::finish_pass`], [`Port::admit_held`]);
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
//!   a Start (C1 to C4, C9, the compatibility starts) or a render Play keeps the phase the
//!   transition began in; a Record from S, SP or P (C7) keeps it too and cleans up its preparation;
//!   the Resume's restart (H2) completes the Resume: Stopped, deferred commands released.
//!
//! Unused by the app until the activation commit.

use super::held::{Deferred, HeldStart};
use super::ledger::{Ledger, Retired};
use super::phase::{AfterStop, TransportPhase};
use super::types::{Effect, Event, Facts, Held, PlayOf, RecordStart, Selectors, Speed, StartCommand, Step};
use std::time::Duration;
use transit_playback::record::start::{Point, StartFailure, Ticket};
use transit_time::Samples;

/// A Player request the adapter submits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submission {
    Start(StartCommand),
    Record(RecordStart),
    /// The record-off `finish_recording` submits.
    RecordOff,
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
    fn finish_pass(&mut self, faulted: bool) -> Option<Submitted<S>>;
    /// Clean up the prepared resources of a Record whose submission was refused (preparation is
    /// not a fact, section 4).
    fn record_refused(&mut self, start: RecordStart);
    /// Admit Park's held start at completion, nested inside the transition.
    fn admit_held(&mut self, held: Held);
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

    /// The event, read only: it can act only through [`Lifecycle::deliver`] (the raw reducer and
    /// the step application are private to the lifecycle module).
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
/// host event): the only kind [`Lifecycle::next`] takes. Receipts, frontiers, stages and session
/// notices are refused here and reach the reducer through [`Lifecycle::deliver`] with their
/// runtime.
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
    pub selectors: Selectors,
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
            selectors: Selectors::S2D,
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
            selectors: self.selectors,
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
        let step = self.step(&event.0, o);
        self.apply(step, command, now, port)
    }

    /// Deliver an event drained from a Player: checked against the current runtime, then decided
    /// and applied in the same call, so no decision made from it can outlive a replacement. `None`
    /// (nothing applied) when it was drained under another runtime (a retired Player's), however
    /// long it was queued.
    pub fn deliver(&mut self, tagged: Tagged<Event>, o: Observed, now: Duration, port: &mut impl Port<S>) -> Option<Applied<C>> {
        if tagged.runtime != self.requests.runtime() {
            return None;
        }
        let step = self.step(&tagged.event, o);
        Some(self.apply(step, None, now, port))
    }

    /// Apply `step` in order, each effect completing before the next. Private: a step is applied
    /// only by [`Lifecycle::admit`] and [`Lifecycle::deliver`], right where it is decided.
    fn apply(&mut self, step: Step, command: Option<C>, now: Duration, port: &mut impl Port<S>) -> Applied<C> {
        let mut out =
            Applied { released: Vec::new(), refused: Vec::new(), first_refusal: None, faulted: false, overflow: Vec::new(), step: step.clone() };
        if step.result.is_err() {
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
        let began = self.phase;
        self.phase = step.phase;
        let mut command = command;
        for effect in step.effects {
            let submission = match effect {
                Effect::SubmitStart(start) => Some(Submission::Start(start)),
                Effect::SubmitRecord(start) => Some(Submission::Record(start)),
                Effect::SubmitStop | Effect::RetryOwedStop => Some(Submission::Stop),
                Effect::SubmitLocate(at) => Some(Submission::Locate(at)),
                Effect::SubmitRelease => Some(Submission::Release),
                Effect::SubmitSetLoop => Some(Submission::SetLoop),
                Effect::SubmitRenderPlay => Some(Submission::RenderPlay),
                _ => None,
            };
            if let Some(submission) = submission {
                match port.submit(submission) {
                    Submitted::Tracked(s) => self.track(submission, s),
                    Submitted::Refused(text) => {
                        out.refused.push(submission);
                        out.first_refusal.get_or_insert(text);
                        match submission {
                            Submission::Stop => self.requests.owe_stop(now),
                            Submission::Start(_) | Submission::RenderPlay => {
                                self.phase = began;
                                return out;
                            }
                            Submission::Record(start) => {
                                port.record_refused(start);
                                if let TransportPhase::StopPending { then: AfterStop::Resume(_) } = began {
                                    // H2: the Resume's restart refused locally completes the Resume:
                                    // Stopped, the finished take preserved, the reason shown (the
                                    // host's refusal text), the deferred commands released (section
                                    // 10; tables A H2).
                                    self.phase = TransportPhase::Stopped;
                                    out.released.extend(self.deferred.release(self.reset_generation));
                                } else {
                                    self.phase = began;
                                }
                                return out;
                            }
                            Submission::RecordOff | Submission::Locate(_) | Submission::Release | Submission::SetLoop => {}
                        }
                    }
                    Submitted::Faulted if retirement => out.faulted |= !fault_path,
                    Submitted::Faulted => {
                        out.faulted = true;
                        self.phase = began;
                        return out;
                    }
                }
                continue;
            }
            match effect {
                Effect::FinishPass => match port.finish_pass(self.faulted) {
                    Some(Submitted::Tracked(s)) if !self.faulted => self.requests.record_off(s),
                    Some(Submitted::Refused(text)) => {
                        out.refused.push(Submission::RecordOff);
                        out.first_refusal.get_or_insert(text);
                    }
                    Some(Submitted::Faulted) if retirement => out.faulted |= !fault_path && !self.faulted,
                    Some(Submitted::Faulted) if !self.faulted => {
                        out.faulted = true;
                        self.phase = began;
                        return out;
                    }
                    _ => {}
                },
                Effect::NewGroup => self.requests.new_group(),
                Effect::CloseGroup => self.requests.close_group(),
                Effect::GroupApplied => self.requests.group_applied(),
                Effect::RetireAll => {
                    // The host's part (finalizing prepared resources) sees the facts it retires;
                    // then every fact, the held start and the deferred commands are retired.
                    port.host(effect, &self.requests);
                    self.requests.retire_all();
                    self.held.drop_held();
                    self.deferred.discard();
                }
                Effect::SetFaulted => self.faulted = true,
                Effect::ClearFaulted => self.faulted = false,
                Effect::SetSpeed(speed) => {
                    self.speed = speed;
                    port.host(effect, &self.requests);
                }
                Effect::Hold(held) => self.held.hold(held),
                Effect::DropHeld => self.held.drop_held(),
                Effect::Defer => {
                    if let Some(c) = command.take() {
                        out.overflow.extend(self.deferred.defer_all([c], self.reset_generation));
                    }
                }
                Effect::DiscardDeferred => self.deferred.discard(),
                Effect::ReleaseDeferred => out.released.extend(self.deferred.release(self.reset_generation)),
                Effect::AdmitHeld => {
                    if let Some(held) = self.held.take_current(self.reset_generation) {
                        port.admit_held(held);
                    }
                }
                Effect::CancelRender(_) | Effect::TrackRenderObligations => {
                    // Every returned Stop is booked first (a Faulted one creates no fact and is not
                    // owed). A fault among them ends the application outside a retirement (R13
                    // required); inside one the retirement goes on and covers what was booked.
                    let mut faulted = false;
                    for stop in port.host(effect, &self.requests) {
                        match stop {
                            Submitted::Tracked(s) => self.requests.render_stop(s),
                            Submitted::Refused(_) => self.requests.owe_stop(now),
                            Submitted::Faulted => faulted = true,
                        }
                    }
                    if faulted && retirement {
                        out.faulted |= !fault_path;
                    } else if faulted {
                        out.faulted = true;
                        self.phase = began;
                        return out;
                    }
                }
                other => {
                    port.host(other, &self.requests);
                }
            }
        }
        out
    }

    fn track(&mut self, submission: Submission, s: S) {
        match submission {
            Submission::Start(_) => self.requests.start(s),
            Submission::Record(start) => self.requests.record(s, start.ticket),
            Submission::RecordOff => self.requests.record_off(s),
            Submission::Stop => self.requests.stop(s),
            Submission::Locate(_) => self.requests.locate(s),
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
        let applied = !matches!(kind, ReceiptKind::Refused);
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
    /// through [`Lifecycle::apply`]).
    pub fn player_retired(&mut self) {
        self.requests.retire_runtime();
        self.held.drop_held();
        self.deferred.discard();
    }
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
