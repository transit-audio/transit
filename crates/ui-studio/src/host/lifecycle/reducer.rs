//! The pure reducer `next(phase, event, facts)` of ADR 0062 (slice S2a): the transition matrix of
//! tables.md section A ([`super::matrix`]) applied to plain data. Since slice S2d the app's one
//! lifecycle ([`crate::host::drive`]) applies every transport event through it.
//!
//! Conventions, from the matrix's preambles:
//! - The host applies a receipt's own retirement (and an older ticket's terminal stage) to the
//!   facts before calling `next`: a receipt "first retires its fact in every column". A receipt
//!   with no live fact is not an event (it has no lifecycle effect), except an untracked refusal
//!   (R12).
//! - The facts are read, never written: what the transition does to them is in
//!   [`Step::effects`], in the order the cell names it. Submitting a request is an effect; the host
//!   tracks it (or owes a Stop it could not send, W1).
//! - The record start's ticket is prepared by the host, outside the reducer: Record (C7) and the
//!   Resume check (H2) carry it as [`RecordPrep`]. The preparation contract (record section 3):
//!   `from: None` is a punch into existing playback, `from: Some(at)` an explicit start, and a
//!   count-in is prepared only with `from: Some(at)`. The reducer leaves a pass whose payloads
//!   break the contract unchanged (R3 and O1 in RP).
//! - R6, R7 and R8 in StopPending Resume only schedule the Resume check ([`Effect::ResumeCheck`]):
//!   the host runs H2 at its H4 step with fresh facts and a prepared start, and H2 rechecks its
//!   whole precondition.
//! - Render result feedback: the host feeds a writer result a cancel returned through E3 before
//!   it allows E5 or another admission (record section 11).
//! - With `speed_invariant=true` (the final cells), a transition out of StartPending or Playing
//!   into any other phase sets speed Normal (record section 3, the matrix legend): [`next`] adds
//!   `SetSpeed(Normal)` first when the cell did not. With `speed_invariant=false` (until S2g)
//!   today's speed changes are kept instead: normal speed before every submitted Stop and at a
//!   natural end (O6), half speed by HalfSpeed; a refused Play and a fault leave the speed alone.
//!
//! The effect interface the host applies (slices S2c and S2d):
//! - Each effect appears at most once in a step: a second occurrence of an equal effect is
//!   dropped, so a host never sees, and must not expect, two equal effects in one step (two
//!   Stops in one step are one `SubmitStop`).
//! - Effects are applied strictly in the order given. Identity and ordering are carried by order:
//!   `NewGroup` precedes the `SubmitStart` that opens the group, `CancelRender` precedes the
//!   retirement in Rendering (D-6), and C9's `SetSpeed(Half)` precedes its `SubmitStart`, as
//!   today's code sets the speed before starting (`host/transport.rs:300-303`).
//! - `SubmitRecord` carries the prepared start; whether it punches in is `RecordStart::punch`,
//!   derived from its `from` (`None` is a punch, record section 3's preparation contract), never
//!   from observed playback.
//! - No clock: the owed-Stop deadline compares the monotonic time the event carries with the
//!   first-owed stamp in the facts.

use super::matrix::{self, Col, Op, Refusal, Row};
use super::phase::{AfterStop, ParkEnd, RenderJob, TransportPhase};
use super::types::*;
use transit_playback::CountIn;
use transit_playback::record::start::{Point, Ticket};

/// The cell of `row` in `col` (tables.md section A).
pub fn cell(row: Row, col: Col) -> &'static [Op] {
    matrix::row(row)[col.index()]
}

/// The transition for `event` in `phase` with `facts` (ADR 0062, tables.md section A). Total: every
/// phase and event has a cell, and a refusal keeps the phase.
pub fn next(phase: &TransportPhase, event: &Event, facts: &Facts) -> Step {
    let mut run = Run { col: Col::of(phase), phase: *phase, effects: Vec::new(), event, facts };
    let result = if !run.holds() {
        Ok(false)
    } else if let Some(compat) = run.compat() {
        compat
    } else {
        run.row_ops(event.row())
    };
    match result {
        // A refusal keeps the phase and has no effect, except the retained write an attempted
        // PlayExact makes before its preconditions while `pass_guards=false` (section 9).
        Err(refusal) => {
            let effects = run.effects.into_iter().filter(|e| matches!(e, Effect::SetRetained(_))).collect();
            Step { phase: *phase, effects, result: Err(refusal) }
        }
        Ok(_) => {
            // Stop first (tables A legend, `!`): for a pass-ending transition that requests Stop,
            // the Stop submission is attempted first and the pass finalization (with its
            // record-off) follows it.
            if let (Some(finish), Some(stop)) =
                (run.effects.iter().position(|e| *e == Effect::FinishPass), run.effects.iter().position(|e| *e == Effect::SubmitStop))
                && finish < stop
            {
                let effect = run.effects.remove(finish);
                run.effects.insert(stop, effect);
            }
            let normal = Effect::SetSpeed(Speed::Normal);
            if facts.selectors.speed_invariant {
                let left_start_or_play = matches!(phase, TransportPhase::StartPending | TransportPhase::Playing)
                    && !matches!(run.phase, TransportPhase::StartPending | TransportPhase::Playing);
                if left_start_or_play && !run.effects.contains(&normal) {
                    run.effects.insert(0, normal);
                }
            } else if let Some(stop) = run.effects.iter().position(|e| *e == Effect::SubmitStop)
                && !run.effects.contains(&normal)
            {
                // `speed_invariant=false`: today's speed changes, among them normal speed stored
                // before every Stop is sent (`stop_play`, the reset's Stop).
                run.effects.insert(stop, normal);
            }
            let has = |f: fn(&Effect) -> bool| run.effects.iter().any(f);
            let disposition = if has(|e| matches!(e, Effect::Hold(_))) {
                Disposition::Held
            } else if has(|e| matches!(e, Effect::Defer)) {
                Disposition::Deferred
            } else if has(|e| {
                matches!(
                    e,
                    Effect::SubmitStart(_)
                        | Effect::SubmitStop
                        | Effect::SubmitRecord(_)
                        | Effect::SubmitLocate(_)
                        | Effect::SubmitRelease
                        | Effect::SubmitSetLoop
                        | Effect::SubmitRenderPlay
                )
            }) {
                Disposition::Submitted
            } else {
                Disposition::NoEffect
            };
            Step { phase: run.phase, effects: run.effects, result: Ok(disposition) }
        }
    }
}

/// The ticket of the current pass, in the phases that carry one.
fn pass_ticket(phase: &TransportPhase) -> Option<Ticket> {
    match *phase {
        TransportPhase::RecordPending { ticket, .. } | TransportPhase::CountIn { ticket, .. } | TransportPhase::WaitingForClock { ticket, .. } => {
            Some(ticket)
        }
        _ => None,
    }
}

/// A Rendering phase whose job is retired and whose Play and Stops are all retired, none owed,
/// playback not observed (E5's condition).
fn settled(phase: &TransportPhase, f: &Facts) -> bool {
    matches!(phase, TransportPhase::Rendering { job: RenderJob::Retired { .. } })
        && !f.tracked.render_play
        && f.tracked.render_stops == 0
        && f.owed_stop_since.is_none()
        && !f.playing
}

/// One transition in progress.
struct Run<'a> {
    col: Col,
    phase: TransportPhase,
    effects: Vec<Effect>,
    event: &'a Event,
    facts: &'a Facts,
}

impl Run<'_> {
    fn push(&mut self, effect: Effect) {
        if !self.effects.contains(&effect) {
            self.effects.push(effect);
        }
    }

    /// The conditions an event's name states, and the current-identity rule of the receipt and
    /// observation preambles.
    fn holds(&self) -> bool {
        let f = self.facts;
        if let (Some(event), Some(pass)) = (self.event.ticket(), pass_ticket(&self.phase))
            && event != pass
        {
            return false;
        }
        match self.event {
            Event::StopFrontier => !f.playing,
            Event::StoppedByItself => !f.playing && f.tracked.stops == 0 && f.owed_stop_since.is_none(),
            Event::PlaybackObserved => f.tracked.none() && f.owed_stop_since.is_none() && !f.faulted,
            Event::RenderSettled => settled(&self.phase, f),
            Event::OwedStop { .. } => f.owed_stop_since.is_some(),
            Event::ResumeCheck(_) => super::readers::resume_ready(&f.tracked, f.owed_stop_since.is_some(), f.playing),
            _ => true,
        }
    }

    /// The row's every-column header, then its cell. D-6: in Rendering, where the header retires
    /// every fact (R13, V3), the cell's render cancel comes first, so the retirement covers what
    /// the cancel returned (its Stops are retired, neither tracked nor owed).
    fn row_ops(&mut self, row: Row) -> Result<bool, Refusal> {
        let header = matrix::header(row);
        let cell = cell(row, self.col);
        if self.col == Col::Rnd
            && header.contains(&Op::RetireAll)
            && let Some((&Op::CancelRender, rest)) = cell.split_first()
        {
            return Ok(self.ops(&[Op::CancelRender])? && self.ops(header)? && self.ops(rest)?);
        }
        Ok(self.ops(header)? && self.ops(cell)?)
    }

    /// Apply `ops` in order; `Ok(false)` when a guard stopped the cell.
    fn ops(&mut self, ops: &[Op]) -> Result<bool, Refusal> {
        for &op in ops {
            if !self.op(op)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The compatibility cells of the selectors that are false (the record's Slices, S2d's
    /// activation, and the legend of tables.md section A); `None` where the final cell applies.
    fn compat(&mut self) -> Option<Result<bool, Refusal>> {
        let f = self.facts;
        let s = f.selectors;
        if !s.render_as_phase && matches!(self.event.row(), Row::E1 | Row::E2 | Row::E3a | Row::E3 | Row::E5) {
            // The render-running interlock stays outside the phase until S2e.
            return Some(Ok(true));
        }
        if !s.pause_noop && self.col == Col::S && *self.event == Event::Pause {
            // "stopped Pause enters StopPending Park with end=AtCursor, submits Stop or owes it
            // under W1, and completes under R6".
            self.stop_into(AfterStop::Park { end: ParkEnd::AtCursor });
            return Some(Ok(true));
        }
        if s.pass_guards {
            return None;
        }
        // Section 9 while `pass_guards=false`: a PlayExact that is attempted writes retained := at
        // before its start preconditions and submission, including when either refuses locally (as
        // today's admission wrote it before `start_play`). Held, deferred and no-effect cells do not
        // write here; a held or deferred PlayExact writes when it is admitted again.
        if let Event::PlayExact(at) = *self.event
            && matches!(self.col, Col::S | Col::Sp | Col::P | Col::Rp | Col::Ci | Col::W | Col::R)
        {
            self.push(Effect::SetRetained(at));
        }
        // S2d's activation rule: the matching `Cancelled` stage of a clock wait an admitted
        // compatibility start cancelled retires the Record fact (already done when it was read)
        // and keeps the pass: no phase change, no finalization, no deferred release.
        if let (Event::StageCancelled(ticket), Col::W) = (*self.event, self.col)
            && f.compat_cancel == Some(ticket)
        {
            return Some(Ok(true));
        }
        // S2d's activation rule: a refusal of the newest compatibility start (the host's Play slot,
        // by runtime and sequence) with no Stop tracked ends the pass as today's code collected
        // its take: `!` (finalized once, its record-off submitted), by 4, Tp, deferred released
        // once. Any other start's refusal keeps R2's Tp only; a fault takes R13.
        if let (Event::PlayRefused(PlayOf::Group { newest: true, .. }), Col::Rp | Col::Ci | Col::W | Col::R) = (*self.event, self.col)
            && f.tracked.stops == 0
            && !f.faulted
        {
            self.push(Effect::FinishPass);
            self.phase = self.by_four();
            self.push(Effect::Message(Message::PlayerRefusal));
            self.push(Effect::ReleaseDeferred);
            return Some(Ok(true));
        }
        // Today's observed-playing and pending-start conditions (a tracked member of the current
        // group is a pending start).
        let running = f.playing || f.group.members > 0;
        match (*self.event, self.col) {
            (Event::Play, Col::W) => Some(if running { Ok(true) } else { self.compat_play() }),
            (Event::TogglePlay, Col::W) if !running => Some(self.compat_play()),
            // Retained := at was written above, before the start's preconditions.
            (Event::PlayExact(_), Col::Rp | Col::Ci | Col::W | Col::R) => Some(self.compat_play()),
            (Event::PlaySelection, Col::Rp | Col::W | Col::R) => Some(self.compat_play()),
            _ => None,
        }
    }

    /// `pass_guards=false`: the start is submitted as a tracked Play that joins the current start
    /// group (record section 4: Play-family requests join it, only a Stop closes it; its members
    /// and `applied` bit are kept) while the pass phase and its resources stay owned. An applied
    /// start that cancels a count-in or a clock wait causes a `Cancelled` stage: O5 finalizes the
    /// pass in RecordPending and CountIn, and the exception above keeps it in WaitingForClock; in
    /// Recording the pass records on. A refusal of the newest such start ends the pass (above).
    fn compat_play(&mut self) -> Result<bool, Refusal> {
        self.start_allowed()?;
        if self.facts.reopen_pending {
            return Err(Refusal::Tr);
        }
        if let Some(start) = self.event.start() {
            self.push(Effect::SubmitStart(start));
        }
        Ok(true)
    }

    /// Every start refuses while `faulted` (the matrix's global rule).
    fn start_allowed(&self) -> Result<(), Refusal> {
        if self.facts.faulted { Err(Refusal::Faulted) } else { Ok(()) }
    }

    /// Enter StopPending with `then` and submit its Stop; a Stop closes the current group.
    fn stop_into(&mut self, then: AfterStop) {
        self.phase = TransportPhase::StopPending { then };
        self.push(Effect::SubmitStop);
        if self.facts.group.members > 0 {
            self.push(Effect::CloseGroup);
        }
    }

    fn submit_start(&mut self) -> Result<(), Refusal> {
        self.start_allowed()?;
        if let Some(start) = self.event.start() {
            self.push(Effect::SubmitStart(start));
            self.phase = TransportPhase::StartPending;
        }
        Ok(())
    }

    fn record(&mut self) -> Result<(), Refusal> {
        self.start_allowed()?;
        // The cells name Ta and Te before RP; an unprepared start reaching here (an event without
        // a preparation) refuses defensively, since RecordPending needs a prepared ticket.
        match self.event.prep() {
            Some(RecordPrep::Ready(s)) => {
                self.phase = TransportPhase::RecordPending { ticket: s.ticket, from: s.from, count_in: s.count_in };
                self.push(Effect::SubmitRecord(s));
                Ok(())
            }
            Some(RecordPrep::NoArmedTrack) => Err(Refusal::Ta),
            Some(RecordPrep::Cannot) | None => Err(Refusal::Te),
        }
    }

    fn cancel_render(&mut self) {
        if let TransportPhase::Rendering { job: RenderJob::Live } = self.phase {
            let reason = self.event.cancel_reason();
            self.phase = TransportPhase::Rendering { job: RenderJob::Retired { result: None, reason: Some(reason), then_reset: false } };
            self.push(Effect::CancelRender(reason));
        }
    }

    /// The destination after a failed, refused or cancelled start (record section 4, D-4).
    fn by_four(&self) -> TransportPhase {
        // D-4: an outstanding member of the current group decides first, whatever its `applied`
        // bit; a tracked member counts as outstanding until its receipt retires it.
        let f = self.facts;
        if f.group.members > 0 {
            TransportPhase::StartPending
        } else if f.playing {
            TransportPhase::Playing
        } else {
            TransportPhase::Stopped
        }
    }

    fn latch(&self) -> Option<Point> {
        match *self.event {
            Event::RecordStarted { latch, .. } | Event::StageStarted { latch, .. } => Some(latch),
            _ => None,
        }
    }

    /// The count-in the pass phase carries.
    fn pass_count_in(&self) -> Option<CountIn> {
        match self.phase {
            TransportPhase::RecordPending { count_in, .. } | TransportPhase::WaitingForClock { count_in, .. } => count_in,
            TransportPhase::CountIn { plan, .. } => Some(plan),
            _ => None,
        }
    }

    fn op(&mut self, op: Op) -> Result<bool, Refusal> {
        let f = self.facts;
        let at = self.event.at();
        match op {
            Op::Dash | Op::Same | Op::Retired => {}
            // While `faulted` every start refuses with the fault's text (the legend's global
            // rule), before any other refusal its cell names.
            Op::Tr | Op::Ta | Op::Te | Op::Ts | Op::Refuse(Refusal::Th) if f.faulted && self.event.start().is_some() => {
                return Err(Refusal::Faulted);
            }
            Op::Tr if f.reopen_pending => return Err(Refusal::Tr),
            Op::Ta if self.event.prep() == Some(RecordPrep::NoArmedTrack) => return Err(Refusal::Ta),
            Op::Te if self.event.prep() == Some(RecordPrep::Cannot) => return Err(Refusal::Te),
            Op::Ts if f.speed == Speed::Half => return Err(Refusal::Ts),
            Op::Tr | Op::Ta | Op::Te | Op::Ts => {}
            Op::Refuse(refusal) => return Err(refusal),
            Op::Sp => {
                self.start_allowed()?;
                self.push(Effect::NewGroup);
                self.submit_start()?;
            }
            Op::Join => self.submit_start()?,
            Op::NewGroup => {
                self.start_allowed()?;
                self.push(Effect::CloseGroup);
                self.push(Effect::NewGroup);
                self.submit_start()?;
            }
            Op::Half => self.push(Effect::SetSpeed(Speed::Half)),
            Op::Retained => at.into_iter().for_each(|at| self.push(Effect::SetRetained(at))),
            Op::RetainObserved => self.push(Effect::SetRetained(f.position)),
            Op::Cursor => at.into_iter().for_each(|at| self.push(Effect::SetCursor(at))),
            Op::Position => at.into_iter().for_each(|at| self.push(Effect::SetPosition(at))),
            Op::Hold => {
                self.start_allowed()?;
                if let Some(start) = self.event.start() {
                    self.push(Effect::Hold(Held { start, generation: f.reset_generation }));
                }
            }
            Op::Defer => {
                if self.event.start().is_some() {
                    self.start_allowed()?;
                }
                if f.deferred >= DEFERRED_LIMIT {
                    return Err(Refusal::DeferredFull);
                }
                self.push(Effect::Defer);
            }
            Op::Finish => self.push(Effect::FinishPass),
            Op::Park => self.stop_into(AfterStop::Park { end: ParkEnd::AtCursor }),
            Op::ParkRtz => self.stop_into(AfterStop::Park { end: ParkEnd::ReturnToZero }),
            Op::CloseGroup => self.push(Effect::CloseGroup),
            Op::EndRtz => self.phase = TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::ReturnToZero } },
            Op::EndTarget => {
                if let Some(at) = at {
                    self.phase = TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::Target(at) } };
                }
            }
            Op::DropHeld => self.push(Effect::DropHeld),
            Op::DiscardDeferred => self.push(Effect::DiscardDeferred),
            Op::ResendStop => self.push(Effect::SubmitStop),
            // RP and "RP punch" submit the prepared start alike: the host prepared a punch
            // (`from: None`) where the cell says punch; the effect carries it either way.
            Op::Rp | Op::RpPunch => self.record()?,
            Op::LocatePlayer => at.into_iter().for_each(|at| self.push(Effect::SubmitLocate(at))),
            Op::TakeSafe => {
                if let Some(at) = at {
                    self.stop_into(AfterStop::Resume(at));
                }
            }
            Op::Retarget => {
                if let Some(at) = at {
                    self.phase = TransportPhase::StopPending { then: AfterStop::Resume(at) };
                }
            }
            Op::Release => self.push(Effect::SubmitRelease),
            Op::CancelRender => self.cancel_render(),
            Op::ThenReset => {
                if let TransportPhase::Rendering { job: RenderJob::Retired { result, reason, .. } } = self.phase {
                    // C12 in RND: "job Retired: keep result and reason; in either case
                    // then_reset := true".
                    self.phase = TransportPhase::Rendering { job: RenderJob::Retired { result, reason, then_reset: true } };
                }
            }
            Op::Reset => self.stop_into(AfterStop::Reset),
            Op::AsC8 => return self.ops(cell(Row::C8, self.col)),
            Op::GroupApplied => {
                if let Event::PlayApplied(PlayOf::Group { current: true, .. }) = self.event {
                    self.push(Effect::GroupApplied);
                    if f.group.members == 0 {
                        self.phase = TransportPhase::Playing;
                        self.push(Effect::Outcome(Outcome::Playing));
                    }
                }
            }
            Op::GroupRefused => {
                if let Event::PlayRefused(PlayOf::Group { current: true, .. }) = self.event
                    && f.group.members == 0
                {
                    if f.group.applied || f.playing {
                        self.phase = TransportPhase::Playing;
                    } else {
                        self.phase = TransportPhase::Stopped;
                        // B7: today a refused Play leaves the speed as it is.
                        if f.selectors.speed_invariant {
                            self.push(Effect::SetSpeed(Speed::Normal));
                        }
                    }
                }
            }
            Op::DisposeRender => {
                // R2 in RND: a live job is disposed without Stop and retired empty (E5 settles it);
                // an already retired job keeps its entire payload.
                if let (Event::PlayRefused(PlayOf::Render), TransportPhase::Rendering { job: RenderJob::Live }) = (self.event, self.phase) {
                    self.phase = TransportPhase::Rendering { job: RenderJob::Retired { result: None, reason: None, then_reset: false } };
                    self.push(Effect::DisposeRenderWithoutStop);
                }
            }
            Op::Tp => self.push(Effect::Message(Message::PlayerRefusal)),
            Op::Tf => {
                if let Event::StageFailed { failure, .. } = *self.event {
                    self.push(Effect::Message(Message::StageFailure(failure)));
                }
            }
            Op::Admitted => match self.phase {
                TransportPhase::RecordPending { ticket, from: Some(from), count_in: Some(plan) } => {
                    self.phase = TransportPhase::CountIn { ticket, from, plan };
                }
                TransportPhase::RecordPending { ticket, from, count_in: None } => {
                    self.phase = TransportPhase::WaitingForClock { ticket, from, count_in: None };
                }
                _ => return Ok(false),
            },
            Op::CountIn => match self.phase {
                TransportPhase::RecordPending { ticket, from: Some(from), count_in: Some(plan) } => {
                    self.phase = TransportPhase::CountIn { ticket, from, plan };
                }
                _ => return Ok(false),
            },
            Op::Wait => match self.phase {
                TransportPhase::RecordPending { ticket, from, count_in } | TransportPhase::WaitingForClock { ticket, from, count_in } => {
                    self.phase = TransportPhase::WaitingForClock { ticket, from, count_in };
                }
                TransportPhase::CountIn { ticket, from, plan } => {
                    self.phase = TransportPhase::WaitingForClock { ticket, from: Some(from), count_in: Some(plan) };
                }
                _ => return Ok(false),
            },
            Op::Latch => {
                if let Some(latch) = self.latch() {
                    self.phase = TransportPhase::Recording { latch, count_in: self.pass_count_in() };
                    self.push(Effect::Outcome(Outcome::Recording));
                }
            }
            Op::ReleaseDeferred => self.push(Effect::ReleaseDeferred),
            Op::UnlessStageRetired => {
                if let Event::RecordRefused { retired_by_stage: true, .. } = self.event {
                    return Ok(false);
                }
            }
            Op::ByFour => self.phase = self.by_four(),
            Op::StopsSettled => {
                if f.tracked.stops > 0 || f.owed_stop_since.is_some() || f.playing {
                    return Ok(false);
                }
            }
            Op::ApplyEnd => {
                if let TransportPhase::StopPending { then: AfterStop::Park { end } } = self.phase {
                    match end {
                        ParkEnd::Target(at) => {
                            self.push(Effect::SetRetained(at));
                            self.push(Effect::SetPosition(at));
                            self.push(Effect::SetCursor(at));
                        }
                        ParkEnd::ReturnToZero => {
                            self.push(Effect::ReturnToZero);
                            self.push(Effect::SetRetained(f.position));
                        }
                        ParkEnd::AtCursor => {
                            self.push(Effect::SetRetained(f.position));
                            self.push(Effect::SetPosition(f.cursor));
                        }
                    }
                }
            }
            Op::ToStopped => self.phase = TransportPhase::Stopped,
            Op::Stopped => {
                // "Unless a state is live": Stopped has no state text of its own; a tracked
                // release keeps "All MIDI notes off pending" live.
                if !f.tracked.release {
                    self.push(Effect::Outcome(Outcome::Stopped));
                }
            }
            Op::AdmitHeld => match f.held {
                Some(held) if held.generation == f.reset_generation => self.push(Effect::AdmitHeld),
                Some(_) => self.push(Effect::DropHeld),
                None => {}
            },
            Op::ResumeCheck => self.push(Effect::ResumeCheck),
            Op::Settle => {
                if !settled(&self.phase, f) {
                    return Ok(false);
                }
                if let TransportPhase::Rendering { job: RenderJob::Retired { result, reason, then_reset } } = self.phase {
                    self.phase = TransportPhase::Stopped;
                    self.push(Effect::Message(Message::RenderSettled { result, reason }));
                    if then_reset {
                        self.push(Effect::ResetContinuation);
                    }
                }
            }
            Op::NotesOff => self.push(Effect::Outcome(Outcome::AllNotesOff)),
            Op::Msg => {
                if let Some(message) = self.event.message() {
                    self.push(Effect::Message(message));
                }
            }
            Op::RetireAll => self.push(Effect::RetireAll),
            Op::Faulted => self.push(Effect::SetFaulted),
            Op::NewPlayer => {
                self.push(Effect::RetireAll);
                self.push(Effect::ClearFaulted);
                self.phase = TransportPhase::Stopped;
            }
            Op::Normal => self.push(Effect::SetSpeed(Speed::Normal)),
            Op::Adopt => {
                self.phase = TransportPhase::Playing;
                self.push(Effect::LogAdopted);
            }
            Op::RenderStart => {
                if !f.exclusive_ok() {
                    return Err(Refusal::Tx);
                }
                self.phase = TransportPhase::Rendering { job: RenderJob::Live };
                self.push(Effect::SubmitRenderPlay);
            }
            Op::RenderPoll => self.push(Effect::TrackRenderObligations),
            Op::RenderResult => {
                // E3: Live becomes Retired with the result; a Retired job with no result gains it,
                // keeping its reason and Reset continuation; a collected result stands.
                if let (Event::RenderResult(result), TransportPhase::Rendering { job }) = (self.event, self.phase) {
                    let job = match job {
                        RenderJob::Live => RenderJob::Retired { result: Some(*result), reason: None, then_reset: false },
                        RenderJob::Retired { result: None, reason, then_reset } => RenderJob::Retired { result: Some(*result), reason, then_reset },
                        retired @ RenderJob::Retired { result: Some(_), .. } => retired,
                    };
                    self.phase = TransportPhase::Rendering { job };
                }
            }
            Op::RetryOwed => {
                if let (Event::OwedStop { now }, Some(since)) = (self.event, f.owed_stop_since) {
                    if now.saturating_sub(since) >= OWED_STOP_DEADLINE {
                        // The expired deadline is checked first: fault_runtime(), then R13.
                        self.push(Effect::FaultRuntime);
                        return self.row_ops(Row::R13);
                    }
                    self.push(Effect::RetryOwedStop);
                }
            }
            Op::CancelOffers => self.push(Effect::CancelOffers),
            Op::Recovering => self.push(Effect::SetRecovering),
            Op::LoopSeen => self.push(Effect::MarkLoopSeen),
            Op::SetLoop => self.push(Effect::SubmitSetLoop),
            Op::KeepLoop => self.push(Effect::KeepWantedLoop),
            Op::LapNote => self.push(Effect::Message(Message::LapLimit)),
            Op::ResumeStart => match self.event.prep() {
                Some(RecordPrep::Ready(s)) => {
                    self.phase = TransportPhase::RecordPending { ticket: s.ticket, from: s.from, count_in: s.count_in };
                    self.push(Effect::SubmitRecord(s));
                }
                Some(refused) => {
                    let reason = if refused == RecordPrep::NoArmedTrack { Refusal::Ta } else { Refusal::Te };
                    self.phase = TransportPhase::Stopped;
                    self.push(Effect::Message(Message::ResumeRefused(reason)));
                    self.push(Effect::ReleaseDeferred);
                }
                None => {}
            },
            Op::LocateReceipt => {
                if let Event::LocateOrLoopReceipt { applied: false } = self.event {
                    self.push(Effect::Message(Message::PlayerRefusal));
                }
            }
        }
        Ok(true)
    }
}
