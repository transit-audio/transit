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
//!   event carrying that runtime through every queue, and [`Lifecycle::deliver`] checks it again
//!   before the reducer sees it (the ledger contract: queued work never takes the runtime current
//!   when it is applied);
//! - **one ordered execution**: [`Lifecycle::apply`] executes `Step::effects` front to back and
//!   each effect completes before the next begins, host effects included ([`Port::host`],
//!   [`Port::finish_pass`], [`Port::admit_held`]);
//! - **a failed submission creates no fact** (record section 6): only [`Submitted::Tracked`]
//!   reaches the ledger. A Stop refused without faulting is owed (W1) and the transition goes on
//!   (finalization still runs). A Start or Record refused without faulting keeps the phase the
//!   transition began in and applies nothing after it ("Any other error keeps the phase and shows
//!   the error"); a refused Record's prepared resources are cleaned up ([`Port::record_refused`]);
//!   effects before it stay applied (no rollback). A `Faulted` refusal creates neither a fact nor
//!   an owed Stop (E-4), keeps the phase the transition began in and ends the application with
//!   [`Applied::faulted`] set: the host feeds R13 next, whose cleanup finalizes the pass;
//! - **retirement on fault, replacement and shutdown**: `RetireAll` from the reducer (R13, V3,
//!   V4b) and [`Lifecycle::player_retired`] (the ledger's new runtime) empty the ledger, the held
//!   start and the deferred commands.
//!
//! Unused by the app until the activation commit.

use super::held::{Deferred, HeldStart};
use super::ledger::{Ledger, Retired};
use super::phase::TransportPhase;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submitted<S> {
    /// It returned a sequence: a tracked fact from now on.
    Tracked(S),
    /// Refused without faulting (`Busy`, sequence exhaustion, another error): no fact.
    Refused,
    /// Refused with `PlayerError::Faulted`: no fact, nothing owed; R13 follows.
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
    pub runtime: u64,
    pub event: T,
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
    /// Submissions refused without faulting, in order (the text is the host's; a refused Start or
    /// Record is the command's refusal).
    pub refused: Vec<Submission>,
    /// A submission was refused with `Faulted`: nothing after it was applied; the host feeds R13.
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
    pub fn next(&self, event: &Event, o: Observed) -> Step {
        super::next(&self.phase, event, &self.facts(o))
    }

    /// The step for an event drained from a Player, or `None` when it was drained under another
    /// runtime (a retired Player's): checked again at delivery, however long it was queued.
    pub fn deliver(&self, tagged: &Tagged<Event>, o: Observed) -> Option<Step> {
        (tagged.runtime == self.requests.runtime()).then(|| self.next(&tagged.event, o))
    }

    /// Apply `step` in order, each effect completing before the next. `command` is the host
    /// command the step admitted (deferred when the step defers it); `now` stamps an owed Stop.
    pub fn apply(&mut self, step: Step, command: Option<C>, now: Duration, port: &mut impl Port<S>) -> Applied<C> {
        let mut out = Applied { released: Vec::new(), refused: Vec::new(), faulted: false, overflow: Vec::new(), step: step.clone() };
        if step.result.is_err() {
            return out;
        }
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
                    Submitted::Refused => {
                        out.refused.push(submission);
                        match submission {
                            Submission::Stop => self.requests.owe_stop(now),
                            Submission::Start(_) | Submission::RenderPlay => {
                                self.phase = began;
                                return out;
                            }
                            Submission::Record(start) => {
                                port.record_refused(start);
                                self.phase = began;
                                return out;
                            }
                            Submission::RecordOff | Submission::Locate(_) | Submission::Release | Submission::SetLoop => {}
                        }
                    }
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
                    Some(Submitted::Refused) => out.refused.push(Submission::RecordOff),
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
                    self.requests.retire_all();
                    self.held.drop_held();
                    self.deferred.discard();
                    port.host(effect, &self.requests);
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
                    for stop in port.host(effect, &self.requests) {
                        match stop {
                            Submitted::Tracked(s) => self.requests.render_stop(s),
                            Submitted::Refused => self.requests.owe_stop(now),
                            Submitted::Faulted => {}
                        }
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
