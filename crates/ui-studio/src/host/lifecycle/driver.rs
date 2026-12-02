//! The unattached integration path (ADR 0062 slice S2d, before the activation): the lifecycle's
//! own state (the authoritative phase, the request ledger, the held start and the deferred
//! commands, `faulted`, speed, the reset generation) and the adapter that applies a reducer step's
//! effects to it in order, submitting through a [`Port`].
//!
//! The order the record requires, and where it is kept here:
//! - **retirement before the reducer**: [`Lifecycle::receipt`], [`Lifecycle::frontiers`] and
//!   [`Lifecycle::stage`] retire the fact in the ledger first and only then build the event and
//!   call [`super::next`] with facts read after the retirement (the receipts preamble of tables A);
//! - **stale work rejected first**: each of them takes the runtime the work was drained under and
//!   returns no event when it is not the ledger's current runtime (the ledger contract);
//! - **effects in order**: [`Lifecycle::apply`] walks `Step::effects` front to back;
//! - **a failed submission creates no fact**: only [`Submitted::Tracked`] reaches the ledger; a
//!   Stop the Player refused without faulting is owed (W1); a `Faulted` refusal creates neither a
//!   fact nor an owed Stop (E-4) and ends the application with [`Applied::faulted`] set, so the
//!   host feeds R13 next (section 6: "`PlayerError::Faulted` applies row R13");
//! - **retirement on fault, replacement and shutdown**: `RetireAll` from the reducer (R13, V3,
//!   V4b) and [`Lifecycle::player_retired`] (the ledger's new runtime) empty the ledger, the held
//!   start and the deferred commands.
//!
//! What needs the host (positions, the take's finalization, messages, nested admissions, render
//! work, speed on the Player) is returned in [`Applied::host`] in order, for the host to perform.
//! Unused by the app until the activation commit.

use super::held::{Deferred, HeldStart};
use super::ledger::{Ledger, Retired};
use super::phase::TransportPhase;
use super::types::{Effect, Event, Facts, PlayOf, RecordStart, Selectors, Speed, StartCommand, Step};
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
    /// Refused without faulting (`Busy`, sequence exhaustion, another error): no fact; a Stop is
    /// owed.
    Refused,
    /// Refused with `PlayerError::Faulted`: no fact, nothing owed; R13 follows.
    Faulted,
}

/// The Player side of the adapter: submits one request.
pub trait Port<S> {
    fn submit(&mut self, submission: Submission) -> Submitted<S>;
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
    /// The effects the host performs, in order (everything with no meaning to the lifecycle's own
    /// state, and the nested and deferred work it releases).
    pub host: Vec<Effect>,
    /// Commands released from the deferred list, in order, for the host to admit.
    pub released: Vec<C>,
    /// Submissions refused without faulting, in order (their text is the host's).
    pub refused: Vec<Submission>,
    /// A submission was refused with `Faulted`: nothing after it was applied; the host feeds R13.
    pub faulted: bool,
    /// A command the deferred list could not take (the reducer refuses the 33rd before it emits
    /// `Defer`, so this stays empty; kept so nothing is lost silently).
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

    /// The step for `event` with the current facts.
    pub fn next(&self, event: &Event, o: Observed) -> Step {
        super::next(&self.phase, event, &self.facts(o))
    }

    /// Apply `step` (the result of [`Lifecycle::next`]) in order. `command` is the host command
    /// the step admitted, deferred when the step defers it; `now` stamps an owed Stop.
    pub fn apply(&mut self, step: Step, command: Option<C>, now: Duration, port: &mut impl Port<S>) -> Applied<C> {
        let mut out =
            Applied { host: Vec::new(), released: Vec::new(), refused: Vec::new(), faulted: false, overflow: Vec::new(), step: step.clone() };
        if step.result.is_err() {
            return out;
        }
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
                        if submission == Submission::Stop {
                            self.requests.owe_stop(now);
                        }
                        out.refused.push(submission);
                    }
                    Submitted::Faulted => {
                        out.faulted = true;
                        return out;
                    }
                }
                continue;
            }
            match effect {
                // The take is finalized by the host; with a Player, its record-off is submitted
                // here, after the host's finalization effect, unless the runtime faulted (cleanup
                // on a faulted runtime creates no fact).
                Effect::FinishPass => {
                    out.host.push(effect);
                    if !self.faulted {
                        match port.submit(Submission::RecordOff) {
                            Submitted::Tracked(s) => self.requests.record_off(s),
                            Submitted::Refused => out.refused.push(Submission::RecordOff),
                            Submitted::Faulted => {
                                out.faulted = true;
                                return out;
                            }
                        }
                    }
                }
                Effect::NewGroup => self.requests.new_group(),
                Effect::CloseGroup => self.requests.close_group(),
                Effect::GroupApplied => self.requests.group_applied(),
                Effect::RetireAll => {
                    self.requests.retire_all();
                    self.held.drop_held();
                    self.deferred.discard();
                    out.host.push(effect);
                }
                Effect::SetFaulted => self.faulted = true,
                Effect::ClearFaulted => self.faulted = false,
                Effect::SetSpeed(speed) => {
                    self.speed = speed;
                    out.host.push(effect);
                }
                Effect::Hold(held) => self.held.hold(held),
                Effect::DropHeld => self.held.drop_held(),
                Effect::Defer => {
                    // The reducer refuses the 33rd before it emits `Defer`; the container checks
                    // again (the one checked insertion).
                    if let Some(c) = command.take() {
                        out.overflow.extend(self.deferred.defer_all([c], self.reset_generation));
                    }
                }
                Effect::DiscardDeferred => self.deferred.discard(),
                Effect::ReleaseDeferred => out.released.extend(self.deferred.release(self.reset_generation)),
                Effect::AdmitHeld => {
                    if let Some(held) = self.held.take_current(self.reset_generation) {
                        out.host.push(Effect::Hold(held));
                    }
                    out.host.push(Effect::AdmitHeld);
                }
                other => out.host.push(other),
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

    /// An action receipt drained under `runtime`: the fact retires first, then the event it makes
    /// (none for stale work or a receipt with no live fact that was applied).
    pub fn receipt(&mut self, runtime: u64, s: S, kind: ReceiptKind) -> Option<Event> {
        if runtime != self.requests.runtime() {
            return None;
        }
        let applied = !matches!(kind, ReceiptKind::Refused);
        Some(match self.requests.receipt(runtime, s) {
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
        })
    }

    /// The acknowledgment frontiers drained under `runtime`: the Stops and releases at or before
    /// them retire first; the events they make, in order (the Stop frontier, then the release's).
    pub fn frontiers(&mut self, runtime: u64, stop: S, release: S) -> Vec<Event> {
        let retired = self.requests.frontiers(runtime, stop, release);
        let mut events = Vec::new();
        if retired.stops {
            events.push(Event::StopFrontier);
        }
        if retired.release {
            events.push(Event::ReleaseFrontier);
        }
        events
    }

    /// The record start's stage read under `runtime` for `ticket`. A Failed or Cancelled stage
    /// retires its Record first; the event names the ticket, and the reducer acts on it only when
    /// it is the current pass's.
    pub fn stage(&mut self, runtime: u64, ticket: Ticket, stage: Stage) -> Option<Event> {
        if runtime != self.requests.runtime() {
            return None;
        }
        Some(match stage {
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
        })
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
