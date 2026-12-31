//! The attached lifecycle (ADR 0062 slice S2d): the one authoritative [`lifecycle::Lifecycle`] on
//! the app and the host's side of it. Every transport change with a Player open is a host event
//! admitted through the lifecycle with the Player port ([`StudioApp::lifecycle_admit`]), or a
//! drained receipt, frontier or stage delivered with its runtime ([`StudioApp::lifecycle_deliver`]);
//! the phase, the request ledger, the held start, the deferred commands and `faulted` are the
//! lifecycle's, and the capabilities are published from them after every admission and step.
//!
//! Without a Player the simulated transport keeps its own two phases (tables B); its capabilities
//! are computed from the simulation's state.

use super::lifecycle::{
    self as lc, Applied, Disposition, Effect, Event, HostEvent, Message, Observed, ReceiptKind, Refusal, Stage, Tagged, TransportPhase,
};
use super::player_port::PlayerPort;
use super::*;
use transit_engine::Capabilities;
use transit_playback::action_lane::Sequence;
use transit_playback::record::start::Status;

/// The app's lifecycle: requests keyed by the Player's sequences, deferred commands as queued.
pub(crate) type HostLifecycle = lc::Lifecycle<Sequence, TransportRequest>;

/// The 33rd deferred command's refusal (record section 4, U-3).
pub(crate) const DEFERRED_FULL: &str = "The transport is finishing a take; try again in a moment.";
/// Two Records while a take is finishing cancel each other (ADR 0069 section 9.5).
pub(crate) const RECORD_CANCELLED: &str = "Record cancelled";
/// The state while an audio take goes on whose start failed: Stop keeps it, not placed (#846).
pub(crate) const RECORDING_NOT_PLACED: &str = "Recording, not placed";
/// E1 in Rendering (D-3).
const RENDER_RUNNING: &str = "A real-time render is already running.";
/// Tx.
const RENDER_NEEDS_STOP: &str = "Stop the transport to render in real time.";
/// V5's message without a Stop to wait for (a render, the simulated transport): today's text.
pub(crate) const MIDI_TRANSPORT_LOST: &str = "MIDI transport input lost: stopped safely; press Play again";
/// V5's message while its Stop is submitted or owed (record section 10).
pub(crate) const MIDI_TRANSPORT_LOST_STOPPING: &str = "MIDI transport input lost: stopping; press Play again after recovery.";

/// Applied with a handler result that counts as success.
fn applied(r: &transit_playback::action_lane::Receipt<transit_playback::PlayerCommand, transit_playback::ActionResult>) -> bool {
    use transit_playback::ActionResult;
    r.outcome == transit_playback::action_lane::Outcome::Applied
        && matches!(
            r.handler_result,
            Some(
                ActionResult::Applied
                    | ActionResult::RecordingStarted(_)
                    | ActionResult::RecordingStopped { .. }
                    | ActionResult::Event(
                        transit_mix::EventOutcome::Queued
                            | transit_mix::EventOutcome::QueuedLate { .. }
                            | transit_mix::EventOutcome::ReleaseAdvanced { .. }
                            | transit_mix::EventOutcome::Coalesced
                    )
            )
        )
}

impl StudioApp {
    /// What the transport is doing: with a Player, the lifecycle's phase (ADR 0062 section 3);
    /// without one, the simulated transport's two phases (tables B): Playing while it plays, else
    /// Stopped.
    pub fn transport_phase(&self) -> TransportPhase {
        if self.player.is_none() {
            return if self.engine.transport.playing { TransportPhase::Playing } else { TransportPhase::Stopped };
        }
        self.lifecycle.phase
    }

    /// A take plan, a recorder take pending, or a MIDI pass prepared (`finalizing` without the
    /// tracked record-off, which the ledger adds).
    pub(crate) fn take_resources(&self) -> bool {
        self.take_plan.is_some()
            || self.recorder.as_ref().is_some_and(transit_playback::record::Recorder::has_pending_take)
            || self.player.as_ref().is_some_and(Player::midi_recording_prepared)
    }

    /// A device reopen is pending or gave up (Tr).
    pub(crate) fn reopen_pending(&self) -> bool {
        self.player.as_ref().is_some_and(|p| p.reopen_cause().is_some()) || self.reopen.gave_up()
    }

    /// Playing and position read from the Player now, with what the host owns beside them.
    pub(crate) fn observed(&self) -> Observed {
        let (playing, position) = match &self.player {
            // As in [`Self::refresh_playback`]: a dead output never says that it stopped.
            Some(p) => {
                let playing = p.is_playing() && !self.lifecycle.faulted;
                // Where the Player stands is then a place of the session before, which nothing may keep.
                (playing, if self.position_of_the_session_before() { self.retained() } else { p.position() })
            }
            None => (self.engine.transport.playing, self.engine.transport.position),
        };
        Observed { playing, position, cursor: self.cursor(), take_resources: self.take_resources(), reopen_pending: self.reopen_pending() }
    }

    /// The Player's position belongs to the session that a reset replaced: until the Player has taken the
    /// new one, whatever it plays, and has applied a position that the new one established (#846). A silent
    /// output can say for seconds that it plays the session before.
    fn position_of_the_session_before(&self) -> bool {
        self.admission.reset_position.is_some() && (self.restore_pending || !self.admission.position_established)
    }

    /// Whether `records`, in order, hold a position that the session established itself: a start of any kind, local
    /// or by the followed clock, a count-in, a Locate; heard or not. What the callback applied before the
    /// reset's own Stop was of the session before, and that Stop has always been drained when the Player
    /// is given the new session.
    fn note_established<'a>(&mut self, records: impl Iterator<Item = &'a transit_playback::player::applied::AppliedEvent>) {
        use transit_playback::player::applied::AppliedKind;
        for r in records {
            match r.kind {
                AppliedKind::Start | AppliedKind::CountIn | AppliedKind::Locate => self.admission.position_established = true,
                AppliedKind::Stop if self.restore_pending => self.admission.position_established = false,
                _ => {}
            }
        }
    }

    /// Admit a host event through the lifecycle with the Player port, observed now; what it shows
    /// and releases is taken care of, and the capabilities are published.
    pub(crate) fn lifecycle_admit(&mut self, event: Event, command: Option<TransportRequest>) -> Applied<TransportRequest> {
        let before = self.lifecycle.phase;
        let (o, now) = (self.observed(), self.host_now);
        let applied = match HostEvent::new(event) {
            Some(host) => lc::admit_on(&mut PlayerPort::new(self), host, o, command, now),
            // A drained kind is never a host event; nothing is applied.
            None => Applied {
                released: Vec::new(),
                refused: Vec::new(),
                first_refusal: None,
                faulted: false,
                overflow: Vec::new(),
                step: lc::Step { phase: before, effects: Vec::new(), result: Ok(Disposition::NoEffect) },
            },
        };
        log_stop_cause(&event, before, &applied);
        self.after_transition(before, &applied);
        applied
    }

    /// Admit the followed source's message (ADR 0043 section 2, installment 1f) through the
    /// selected-source matrix with the Player port, observed now; Start's and Continue's targets
    /// are resolved here, at admission (a Park-held start's only when Park completes).
    pub(crate) fn lifecycle_admit_source(&mut self, action: lc::SourceAction) -> Applied<TransportRequest> {
        let before = self.lifecycle.phase;
        let targets =
            lc::StartTargets { effective_cycle: self.wanted_loop(), session_start: self.engine.session().start(), retained: self.retained() };
        let (o, now) = (self.observed(), self.host_now);
        let applied = lc::admit_source_on(&mut PlayerPort::new(self), action, targets, o, now);
        log_stop_cause(&action, before, &applied);
        self.after_transition(before, &applied);
        applied
    }

    /// Deliver a drained event with its runtime (nothing for a retired Player's).
    pub(crate) fn lifecycle_deliver(&mut self, tagged: Tagged<Event>) -> Option<Applied<TransportRequest>> {
        let before = self.lifecycle.phase;
        let (o, now) = (self.observed(), self.host_now);
        let applied = lc::deliver_on(&mut PlayerPort::new(self), tagged, o, now)?;
        log_stop_cause(&tagged, before, &applied);
        self.after_transition(before, &applied);
        Some(applied)
    }

    /// After a transition: today's texts for it, a fault to feed R13, the deferred commands it
    /// released queued for admission (before any newer request), the capabilities published; then
    /// the render's part (record section 11): a writer result its cancel or poll returned fed
    /// through E3, and, when the phase left Rendering, the render's message and, after E5, the
    /// Reset continuation a session replacement left (D8).
    fn after_transition(&mut self, before: TransportPhase, applied: &Applied<TransportRequest>) {
        self.show_transition(before, applied);
        if before != TransportPhase::Stopped && applied.step.result.is_ok() && applied.step.phase == TransportPhase::Stopped {
            self.auto.playback_stopped();
        }
        if applied.faulted {
            self.player_requests.faulted = true;
        }
        if !applied.released.is_empty() {
            let mut queue: Vec<TransportRequest> = applied.released.clone();
            queue.append(&mut self.engine.transport_requests);
            self.engine.transport_requests = queue;
        }
        self.publish_transport();
        self.render_after_transition(before, applied);
    }

    /// The render's part of [`StudioApp::after_transition`].
    fn render_after_transition(&mut self, before: TransportPhase, applied: &Applied<TransportRequest>) {
        let rendering = |phase: &TransportPhase| matches!(phase, TransportPhase::Rendering { .. });
        if rendering(&self.lifecycle.phase)
            && let Some(outcome) = self.finish.realtime.feedback.take()
        {
            self.lifecycle_admit(Event::RenderResult(outcome), None);
        }
        if rendering(&before) && !rendering(&self.lifecycle.phase) {
            self.render_left();
            if applied.step.effects.contains(&Effect::ResetContinuation) {
                // The session was replaced during the render (D8): its Reset now, from Stopped.
                let applied = self.lifecycle_admit(Event::ResetSession, None);
                self.account(&applied, None);
                self.admission.reset_stop = self.lifecycle.requests.newest_stop();
            }
        }
    }

    /// One transition's part of the command's result (section 7): the refusal (its text on the
    /// status line, as before), else Held, Deferred or Submitted. `prepared`: the text a Record's
    /// preparation refused with (Ta, Te, Ts).
    pub(crate) fn account(&mut self, applied: &Applied<TransportRequest>, prepared: Option<String>) {
        match applied.step.result {
            Err(refusal) => {
                let text = self.refusal_text(refusal, prepared);
                self.status.set(&text);
                self.admission.note_refused(&text);
            }
            // The refusal's text is already on the status line (the Player error's accumulator,
            // or the precondition's own sentence), as before.
            Ok(disposition) => match &applied.first_refusal {
                Some(text) => self.admission.note_refused(text),
                // A constituent request refused with `Faulted` is the command's refusal too.
                None if applied.faulted => {
                    self.say_dead_output();
                    self.admission.note_refused(&self.fault_refusal());
                }
                None => match disposition {
                    Disposition::Held => self.admission.note_held(),
                    Disposition::Deferred => self.admission.note_deferred(),
                    Disposition::Submitted => self.admission.note_submitted(),
                    Disposition::NoEffect => {}
                },
            },
        }
    }

    /// A refusal's text (the matrix legend's refusal list).
    fn refusal_text(&mut self, refusal: Refusal, prepared: Option<String>) -> String {
        match refusal {
            Refusal::Tr => {
                self.refuse_for_reopen();
                self.status.last_text()
            }
            Refusal::Ta | Refusal::Te => prepared.unwrap_or_else(|| "Cannot record: no audio input device".into()),
            Refusal::Ts => prepared.unwrap_or_else(|| super::recording::record_speed_refusal(0.5)),
            Refusal::Th => super::recording::HALF_SPEED_WHILE_RECORDING.into(),
            Refusal::Td => crate::audio_devices::REFUSED_RECORDING.into(),
            Refusal::Tn => crate::finish::REALTIME_REFUSED_TRANSPORT.into(),
            Refusal::Tx => self.dead_refusal().unwrap_or_else(|| RENDER_NEEDS_STOP.into()),
            Refusal::RenderRunning => RENDER_RUNNING.into(),
            Refusal::Faulted => self.fault_refusal(),
            Refusal::DeferredFull => DEFERRED_FULL.into(),
        }
    }

    /// One transition's display (record section 12): first the transition's own messages (the
    /// stage's failure, the fault, MIDI transport loss: Notes), then the arbitration, the state
    /// text derived from the phase and the transition's outcome. A transition here is a change of
    /// phase or of state text, or one with an outcome of its own; a step that changes neither
    /// leaves the line alone. The line it reads is the line shown at that moment: a message the
    /// transition itself wrote (the placement report of a pass it finalized, a Player error) is
    /// on it, so a new state text keeps the old state's revision under it, as the report
    /// replaced the pending text before.
    fn show_transition(&mut self, before: TransportPhase, applied: &Applied<TransportRequest>) {
        let mut outcome = None;
        for effect in &applied.step.effects {
            match effect {
                Effect::Outcome(o) => outcome = Some(*o),
                Effect::Message(Message::StageFailure(failure)) => self.status.set(super::start_failure_text(*failure)),
                Effect::Message(Message::Fault) if !self.status.shown().contains("faulted") => {
                    self.player_requests.fail(&mut self.status, transit_playback::PlayerError::Faulted.to_string());
                }
                Effect::Message(Message::MidiTransportLost) => self.status.set(self.midi_transport_lost_text()),
                Effect::Message(Message::RecordCancelled) => self.status.set(RECORD_CANCELLED),
                _ => {}
            }
        }
        let state = self.state_text_now();
        if before != self.lifecycle.phase || state != self.status.state() || outcome.is_some() {
            self.status.transition(state, outcome);
        }
    }

    /// The state text the line shows now (record sections 5 and 12): with a Player, the phase's
    /// text over "All MIDI notes off pending" while a release is tracked; the simulated
    /// transport's fixture count-in shows "Count-in" (tables B have no other wait).
    pub(crate) fn state_text_now(&self) -> Option<&'static str> {
        if self.player.is_none() {
            return self.sim_count_in.is_some().then_some("Count-in");
        }
        // RecordEnding has no state text of its own; while commands wait for the take to be
        // placed the line says so (ADR 0069 section 9.5).
        if let TransportPhase::RecordEnding { .. } = self.lifecycle.phase
            && let Some(text) = lc::finishing_text(self.lifecycle.deferred.len())
        {
            return Some(text);
        }
        // Clock follow (slice 4): a local Play pending while the master owns transport.
        if self.lifecycle.phase == TransportPhase::Stopped && self.midi_sync.follow.clock_wait {
            return Some(crate::midi_sync::follow_wait::WAITING_FOR_CLOCK);
        }
        if self.lifecycle.phase == TransportPhase::Stopped
            && let Some(wait) = self.follow_wait()
        {
            return Some(match wait {
                crate::midi_sync::follow_wait::Wait::Join => "Play pending",
                crate::midi_sync::follow_wait::Wait::External => crate::midi_sync::follow_wait::WAITING,
            });
        }
        // The start failed and the audio goes on (#846): nothing is pending any more.
        if self.failed_start().is_some() {
            return Some(RECORDING_NOT_PLACED);
        }
        // S7: a Record held by the callback for the device's Start (Record pending, lit).
        if matches!(self.lifecycle.phase, TransportPhase::WaitingForClock { .. }) && self.master_owns_transport(self.followed_source().is_some()) {
            return Some(crate::midi_sync::follow_wait::WAITING);
        }
        lc::state_text(&self.lifecycle.phase, self.lifecycle.requests.tracked().release)
    }

    /// The derived state text, presented if a path changed the phase without a transition (the
    /// old Player's retirement, shutdown, the simulated count-in): a transition with no outcome.
    pub(crate) fn show_state(&mut self) {
        let state = self.state_text_now();
        if state != self.status.state() {
            self.status.transition(state, None);
        }
    }

    /// MIDI transport loss's message (record section 10): "stopping" while its Stop is submitted
    /// or owed (the transport is StopPending), so it does not claim a completion before the
    /// acknowledgment; without a Stop (a render, no Player) today's text.
    pub(crate) fn midi_transport_lost_text(&self) -> &'static str {
        if self.player.is_some() && matches!(self.lifecycle.phase, TransportPhase::StopPending { .. }) {
            MIDI_TRANSPORT_LOST_STOPPING
        } else {
            MIDI_TRANSPORT_LOST
        }
    }

    /// The capabilities and the transport flags, published to the engine (section 8): the host
    /// writes `recording` as the Recording phase and `playing` as observed playback.
    pub(crate) fn publish_transport(&mut self) {
        if self.player.is_some() {
            self.engine.transport.recording = matches!(self.lifecycle.phase, TransportPhase::Recording { .. });
        }
        self.engine.capabilities = Some(self.host_capabilities());
        self.show_state();
    }

    /// The four capabilities with a host (section 8). The simulated transport (no Player) answers
    /// from its own state: a pass under way or a take still to place engages recording.
    pub(crate) fn host_capabilities(&self) -> Capabilities {
        if self.player.is_none() {
            // Without a Player only the test fake renders (a render needs a device).
            let render = self.finish.realtime.running.is_some();
            let pass = self.engine.transport.recording || self.take_resources();
            return Capabilities {
                record_engaged: pass,
                finalizing: pass,
                work_outstanding: false,
                exclusive_ok: !self.engine.transport.playing && !pass && !render,
                rendering: render,
            };
        }
        let l = &self.lifecycle;
        lc::capabilities(
            &l.phase,
            &l.requests,
            lc::Beside { take_resources: self.take_resources(), held: l.held.get().is_some(), deferred: l.deferred.len(), faulted: l.faulted },
        )
    }

    /// Admission step 2: the Player's notices until a poll returns fewer than its buffer holds,
    /// then the application evidence, then its acknowledgment frontiers. The order is the one ADR
    /// 0043 section 5 needs (installment 1d): the receipts are read first, so every Locate receipt
    /// held has its applied record published already; then the evidence is drained and applied to
    /// the ledger; only then does each receipt retire its fact (the refusal's text shown once, as
    /// before), so evidence for a live operation is consumed while it is live. The events the
    /// receipts make are returned tagged with the runtime they were drained under, for delivery
    /// after the refresh.
    pub(crate) fn drain_tagged(&mut self) -> Vec<Tagged<Event>> {
        let runtime = self.lifecycle.requests.runtime();
        let mut events = Vec::new();
        if self.player.is_none() {
            return events;
        }
        let mut notices = Vec::new();
        while let Some(p) = &self.player {
            let polled = p.poll_notices(&mut self.player_requests.notices);
            let count = self.player_requests.result(&mut self.status, polled).unwrap_or(0);
            for index in 0..count.min(self.player_requests.notices.len()) {
                if let Some(notice) = self.player_requests.notices.get_mut(index).and_then(Option::take) {
                    notices.push(notice);
                }
            }
            if count < self.player_requests.notices.len() {
                break;
            }
        }
        self.take_evidence(runtime);
        for notice in notices {
            events.extend(self.take_notice(runtime, notice));
        }
        let progress = self.player.as_ref().map(Player::recovery_progress);
        if let Some((stop, release)) = progress.and_then(|p| self.player_requests.result(&mut self.status, p)) {
            events.extend(self.lifecycle.frontiers(runtime, stop, release));
        }
        events
    }

    /// Bind the ledger's current runtime to the publisher of the Player now installed (its install,
    /// and the old Player's retirement, when the ledger moves to the replacement): only that
    /// publisher's evidence is applied under it (installment 1d part 2, the part 1 review's
    /// finding 8).
    pub(crate) fn bind_evidence(&mut self) {
        let publisher = self.player.as_ref().and_then(Player::applied_lane).map(|(publisher, _)| publisher);
        self.admission.evidence_owner = publisher.map(|publisher| (self.lifecycle.requests.runtime(), publisher));
    }

    /// The application evidence the Player published since the last drain, applied to the ledger
    /// under `runtime` (the runtime its receipts are drained under): matched by action identity,
    /// never by position; a record of a retired operation creates nothing. Each record keeps the
    /// playback runtime that published it; only the publisher bound to `runtime` is applied. A new
    /// loss of the lane marks the unresolved live Locates lost first.
    fn take_evidence(&mut self, runtime: u64) {
        let Some(p) = &self.player else { return };
        let mut records = Vec::new();
        p.drain_applied(&mut records);
        let lane = p.applied_lane();
        if self.admission.evidence_owner.is_none() {
            // A Player installed without passing through the install (tests): bind it now.
            self.bind_evidence();
        }
        let publisher = self.admission.evidence_owner.filter(|(ledger, _)| *ledger == runtime).map(|(_, publisher)| publisher);
        let mut report = lc::IntakeReport::default();
        if let Some((lane_publisher, dropped)) = lane
            && Some(lane_publisher) == publisher
        {
            report = self.lifecycle.evidence_lane_loss(&mut self.admission.evidence, runtime, publisher, dropped);
        }
        self.note_established(records.iter().filter(|r| Some(r.runtime) == publisher));
        // A start or a locate the callback applied, from transit or from the followed clock.
        use transit_playback::player::applied::AppliedKind;
        if records.iter().any(|r| Some(r.runtime) == publisher && matches!(r.kind, AppliedKind::Start | AppliedKind::Locate)) {
            self.resume_following();
        }
        if !records.is_empty() {
            let drained: Vec<lc::Drained<Sequence>> = records
                .iter()
                .map(|r| lc::Drained {
                    publisher: r.runtime,
                    publication: r.publication,
                    evidence: lc::AppliedEvidence { runtime, action: r.action, epoch: r.epoch, position: r.position.sample, playing: r.playing },
                })
                .collect();
            let (admitted, _) = self.lifecycle.evidence_then_receipts(&mut self.admission.evidence, runtime, publisher, &drained, &[]);
            report.resolved += admitted.resolved;
            report.unmatched += admitted.unmatched;
            report.refused += admitted.refused;
        }
        let total = &mut self.admission.evidence_report;
        total.resolved += report.resolved;
        total.unmatched += report.unmatched;
        total.refused += report.refused;
        total.losses += report.losses;
        total.lost += report.lost;
    }

    /// One drained notice, classified: a receipt retires its fact at once and makes the event to
    /// deliver (tagged with `runtime`); a refusal's text and a rejected session's are shown, as
    /// before.
    pub(crate) fn take_notice(&mut self, runtime: u64, notice: transit_playback::PlayerNotice) -> Option<Tagged<Event>> {
        use transit_playback::PlayerNotice;
        use transit_playback::action_lane::Outcome as LaneOutcome;
        use transit_playback::player::SessionOutcome;
        match notice {
            PlayerNotice::Session(n) => {
                if let SessionOutcome::Rejected(reason) = n.outcome {
                    self.player_requests.fail(&mut self.status, format!("Audio session {} rejected: {reason:?}", n.request.get()));
                }
                None
            }
            PlayerNotice::Action(r) => {
                // Option B (B3): a receipt follows the audio thread's look that marks its pass.
                self.follow_press_interrupted();
                let ok = applied(&r);
                let kind = match r.handler_result {
                    _ if !ok => ReceiptKind::Refused,
                    Some(transit_playback::ActionResult::RecordingStarted(point)) => ReceiptKind::Started(point),
                    _ => ReceiptKind::Applied,
                };
                // The record-off that ended a pass reports the frame it was applied at: that pass's
                // end (ADR 0069 section 1.5), taken before the receipt is delivered.
                if let (true, Some(transit_playback::ActionResult::RecordingStopped { ticket, output_frame })) = (ok, r.handler_result) {
                    self.note_record_off_applied(ticket, output_frame);
                    self.note_follow_record_off(ticket);
                }
                // The audio thread publishes a failed start before it answers the Record, and both
                // can be drained here together: the stage is the fact, and it retires the Record, so
                // the refusal below finds nothing left to end. For a refused Record only, beside anything
                // else that a receipt settles here.
                if !ok && matches!(r.payload, transit_playback::PlayerCommand::Record { .. }) {
                    self.failed_start_goes_on();
                }
                let event = self.lifecycle.receipt(runtime, r.sequence, kind);
                // A Record's refusal after its Failed or Cancelled stage already retired it shows
                // nothing new for that ticket (section 4): the stage said why.
                let stale_record =
                    matches!(r.payload, transit_playback::PlayerCommand::Record { .. }) && event.is_none_or(|t| t.event() == Event::UntrackedRefusal);
                if !ok && !stale_record && !matches!(r.outcome, LaneOutcome::Stopped | LaneOutcome::NotesReleased) {
                    log::warn!("Audio action {} refused: {:?} ({:?})", r.sequence.get(), r.outcome, r.handler_result);
                    self.player_requests.fail(&mut self.status, refusal_text(r.outcome, r.handler_result));
                }
                if stale_record { None } else { event }
            }
        }
    }

    /// Test only: the notice buffer the drain reuses.
    #[cfg(test)]
    pub(crate) fn notice_buffer(&mut self) -> &mut [Option<transit_playback::PlayerNotice>; 64] {
        &mut self.player_requests.notices
    }

    /// The start of the current pass failed while audio takes record: true, and the pass goes on. The
    /// transport did not start, but whether a recording is under way is the recorder's fact, not the
    /// start's: its audio is kept, not placed, until the musician's Stop (#846). Said once, whichever
    /// comes first, the failed stage or the Record's refused receipt, and the Record is retired then.
    fn failed_start_goes_on(&mut self) -> bool {
        let Some((ticket, failure)) = self.failed_start() else { return false };
        if self.admission.failure_said.replace(ticket) != Some(ticket) {
            let runtime = self.lifecycle.requests.runtime();
            self.lifecycle.requests.terminal_stage(runtime, ticket);
            log::warn!("recording: the start failed ({failure:?}); the audio is recorded until Stop, not placed");
            self.say_still_recording(&super::start_failure_text(failure), true);
        }
        true
    }

    /// The current pass's ticket and why its start failed, while audio takes still record.
    fn failed_start(&self) -> Option<(transit_playback::record::start::Ticket, transit_playback::StartFailure)> {
        let ticket = match self.lifecycle.phase {
            TransportPhase::RecordPending { ticket, .. }
            | TransportPhase::CountIn { ticket, .. }
            | TransportPhase::WaitingForClock { ticket, .. } => ticket,
            _ => return None,
        };
        let reader = self.admission.pass_reader.as_ref().filter(|r| r.ticket() == ticket)?;
        let Status::Failed(failure) = reader.status() else { return None };
        self.recorder.as_ref().is_some_and(transit_playback::record::Recorder::has_pending_take).then_some((ticket, failure))
    }

    /// Admission step 3's stage read: the current pass's ticket, read through its ticket-owned
    /// reader (a Failed or Cancelled stage retires its Record first).
    fn read_stage(&mut self) -> Option<Tagged<Event>> {
        let ticket = match self.lifecycle.phase {
            TransportPhase::RecordPending { ticket, .. }
            | TransportPhase::CountIn { ticket, .. }
            | TransportPhase::WaitingForClock { ticket, .. } => ticket,
            _ => return None,
        };
        let reader = self.admission.pass_reader.as_ref().filter(|r| r.ticket() == ticket)?;
        let stage = match reader.status() {
            Status::Pending => return None,
            Status::CountingIn => Stage::CountingIn,
            Status::Waiting => Stage::Waiting,
            Status::Started(point) => Stage::Started(point),
            // The transport did not start; the audio recording goes on (#846). Whether a recording
            // is under way is the recorder's fact, not the start's: its audio is kept, not placed,
            // until the musician's Stop. Said once.
            Status::Failed(_) if self.failed_start_goes_on() => return None,
            Status::Failed(failure) => Stage::Failed(failure),
            Status::Cancelled => Stage::Cancelled,
        };
        let runtime = self.lifecycle.requests.runtime();
        self.lifecycle.stage(runtime, ticket, stage)
    }

    /// Admission step 3 and the step's readback (H5): sample the Player's playing and position
    /// once, together, and publish them as the one pair every readout reads (B9). True when
    /// playback ended since the last publication.
    pub(crate) fn refresh_playback(&mut self) -> bool {
        let Some(p) = &self.player else {
            self.refresh_heard();
            return false;
        };
        // A dead output never says that it stopped: once its fault is taken up nothing plays.
        let (playing, (position, map)) = (p.is_playing() && !self.lifecycle.faulted, p.position_and_map());
        let ended = self.engine.transport.playing && !playing;
        if ended {
            p.set_speed(1.0);
        }
        // A position the Player read under an earlier tempo map (the frames between a tempo edit
        // and its re-anchor) is put on its beat under the document's map (ADR 0066, the stamp).
        let position = self.played_position(position, map);
        self.publish_pair(playing, position);
        // Right after the B9 pair (ADR 0072 rule 2.12).
        self.refresh_heard();
        ended
    }

    /// Publish one sampled pair: playing, and the Player's position while playing and while
    /// stopped, except after a session reset, when the new session's start is reported until
    /// the Player's is one of that session ([`Self::position_of_the_session_before`]). At a natural
    /// end this reports the resting position immediately; main briefly reported the cursor first (the
    /// accepted S2d readout difference). Lifecycle decisions read `observed`, not this published pair.
    fn publish_pair(&mut self, playing: bool, position: Samples) {
        self.engine.transport.playing = playing;
        if !self.position_of_the_session_before() {
            self.admission.reset_position = None;
        }
        self.engine.transport.position = self.admission.reset_position.unwrap_or(position);
    }

    /// Admission steps 2 to 4 (and the step's H1): drain, refresh, read the stage, then deliver
    /// what was drained and the stage with the fresh observation; a playback that ended by itself
    /// is O6; the latched start moves the planned take.
    pub(crate) fn drain_refresh_deliver(&mut self) {
        // O6's "no Stop tracked or owed" is read before the deliveries: a Stop whose receipt is
        // delivered below stopped the playback, and a completed Stop is not also a natural end.
        let requests = &self.lifecycle.requests;
        let stop_owed = requests.tracked().stops > 0 || requests.owed_since().is_some();
        let drained = self.drain_tagged();
        let ended = self.refresh_playback();
        let stage = self.read_stage();
        for tagged in drained.into_iter().chain(stage) {
            let _ = self.lifecycle_deliver(tagged);
        }
        if ended && !stop_owed && !self.recording_waits_for_its_master() {
            self.lifecycle_admit(Event::StoppedByItself, None);
        }
        self.watch_followed_pass();
        self.follow_latch();
    }

    /// W1: an owed Stop retried on every host tick, its deadline checked first.
    pub(crate) fn retry_owed_stop(&mut self) {
        if let Some(player) = &self.player
            && self.lifecycle.requests.owed_since().is_some()
        {
            // A reset's Stop that was refused: the old session went on, and the master may have stopped
            // and continued it since. The audio thread is told again that its place ends (#928), before
            // the Stop, as at the reset itself.
            if self.lifecycle.phase == (TransportPhase::StopPending { then: lc::AfterStop::Reset }) {
                player.begin_followed_session(self.retained());
            }
            let now = self.host_now;
            self.lifecycle_admit(Event::OwedStop { now }, None);
        }
    }

    /// A Player call that came back `Faulted` feeds R13 once (a runtime whose driver asked to be
    /// reset is retired by V3 and reopened instead). The look at the output calls it too
    /// ([`Self::watch_output`]), in the middle of a step: whatever ends with the requests that a fault
    /// retires must be able to end there.
    pub(crate) fn lifecycle_fault_boundary(&mut self) {
        let faulted = std::mem::take(&mut self.player_requests.faulted);
        let reopening = self.player.as_ref().is_some_and(|p| p.reopen_cause().is_some());
        if faulted && self.player.is_some() && !self.lifecycle.faulted && !reopening {
            self.lifecycle_admit(Event::PlayerFaulted, None);
        }
    }

    /// Record (C7): prepared only where its cell starts a pass (Stopped, StartPending, Playing)
    /// and nothing refuses it first (a fault, a reopen); elsewhere the cell does not read a
    /// preparation. Returns the event and, for a local refusal, its text.
    pub(crate) fn record_event(&mut self) -> (Event, Option<String>) {
        let starts = matches!(self.lifecycle.phase, TransportPhase::Stopped | TransportPhase::StartPending | TransportPhase::Playing);
        if !starts || self.lifecycle.faulted || self.reopen_pending() {
            return (Event::Record(lc::RecordPrep::Cannot), None);
        }
        // Cycle recording while following an external clock is refused before anything is
        // prepared: its laps would not be told apart (#946).
        if let Some(text) = self.follow_cycle_record_refusal() {
            return (Event::Record(lc::RecordPrep::Cannot), Some(text));
        }
        // Punch or stopped start from the playing this admission refreshed and published (section
        // 7, step 4; tables C, B9).
        let playing = self.is_playing();
        let (prep, text) = self.prepare_record(None, playing);
        (Event::Record(prep), text)
    }

    /// The count-in plan of the pass under way (B10: it lives in the phase; the simulated count-in
    /// keeps its own), for display.
    pub(crate) fn count_in_plan(&self) -> Option<transit_playback::CountIn> {
        if self.player.is_none() {
            return self.sim_count_in_plan;
        }
        match self.lifecycle.phase {
            TransportPhase::RecordPending { count_in, from: Some(_), .. } | TransportPhase::WaitingForClock { count_in, .. } => count_in,
            TransportPhase::CountIn { plan, .. } => Some(plan),
            TransportPhase::Recording { count_in, .. } | TransportPhase::RecordEnding { count_in, .. } => count_in,
            _ => None,
        }
    }
}

/// Clock follow: every host step that submits a Stop is logged (debug level) with the event that
/// caused it and the phase it was decided in.
fn log_stop_cause(event: &dyn std::fmt::Debug, before: TransportPhase, applied: &Applied<TransportRequest>) {
    #[cfg(test)]
    submissions::count(applied);
    if applied.step.effects.iter().any(|e| matches!(e, Effect::SubmitStop | Effect::RetryOwedStop)) {
        log::debug!("clock follow: host step for {event:?} in phase {before:?} submits a Stop (phase now {:?})", applied.step.phase);
    }
}

/// Tests: the Play-family starts and the Stops the host submitted to the Player on this thread
/// (the rig's frame-loop tests pin that following never makes the host command the callback).
#[cfg(test)]
pub(crate) mod submissions {
    use super::{Applied, Effect, TransportRequest};
    use std::cell::Cell;

    thread_local! {
        static COUNT: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
    }

    pub(super) fn count(applied: &Applied<TransportRequest>) {
        for effect in &applied.step.effects {
            let (starts, stops) = match effect {
                Effect::SubmitStart(_) | Effect::SubmitRecord(_) | Effect::SubmitRenderPlay => (1, 0),
                Effect::SubmitStop | Effect::RetryOwedStop => (0, 1),
                _ => (0, 0),
            };
            COUNT.with(|c| c.set((c.get().0 + starts, c.get().1 + stops)));
        }
    }

    /// (starts, stops) submitted since the last call; resets the count.
    pub(crate) fn take() -> (u32, u32) {
        COUNT.with(|c| c.replace((0, 0)))
    }
}
