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
    self as lc, Applied, Disposition, Effect, Event, HostEvent, Message, Observed, Outcome, ReceiptKind, Refusal, Stage, Tagged, TransportPhase,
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
/// E1 in Rendering (D-3).
const RENDER_RUNNING: &str = "A real-time render is already running.";
/// Tx.
const RENDER_NEEDS_STOP: &str = "Stop the transport to render in real time.";
/// V5's message: today's text in S2d (the wording of record section 10 is not an S2d row).
pub(crate) const MIDI_TRANSPORT_LOST: &str = "MIDI transport input lost: stopped safely; press Play again";

/// Applied with a handler result that counts as success.
fn applied(r: &transit_playback::action_lane::Receipt<transit_playback::PlayerCommand, transit_playback::ActionResult>) -> bool {
    use transit_playback::ActionResult;
    r.outcome == transit_playback::action_lane::Outcome::Applied
        && matches!(
            r.handler_result,
            Some(
                ActionResult::Applied
                    | ActionResult::RecordingStarted(_)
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
            Some(p) => (p.is_playing(), p.position()),
            None => (self.engine.transport.playing, self.engine.transport.position),
        };
        Observed { playing, position, cursor: self.cursor(), take_resources: self.take_resources(), reopen_pending: self.reopen_pending() }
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
        self.after_transition(before, &applied);
        applied
    }

    /// Deliver a drained event with its runtime (nothing for a retired Player's).
    pub(crate) fn lifecycle_deliver(&mut self, tagged: Tagged<Event>) -> Option<Applied<TransportRequest>> {
        let before = self.lifecycle.phase;
        let (o, now) = (self.observed(), self.host_now);
        let applied = lc::deliver_on(&mut PlayerPort::new(self), tagged, o, now)?;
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
                None if applied.faulted => self.admission.note_refused(&transit_playback::PlayerError::Faulted.to_string()),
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
            Refusal::Tx => RENDER_NEEDS_STOP.into(),
            Refusal::RenderRunning => RENDER_RUNNING.into(),
            Refusal::Faulted => transit_playback::PlayerError::Faulted.to_string(),
            Refusal::DeferredFull => DEFERRED_FULL.into(),
        }
    }

    /// Today's status texts for a transition (the display arbitration is slice S2f's): the
    /// pending texts when a request was submitted, the outcomes, the stage's failure, the
    /// pending texts cleared when a pass ends before it latched. Written after the transition,
    /// except "Stop pending" for a transition that finalizes a pass: the port writes it before
    /// the finalization, as `stop_play` did, so the placement's summary replaces it.
    fn show_transition(&mut self, before: TransportPhase, applied: &Applied<TransportRequest>) {
        let after = self.lifecycle.phase;
        let clean = applied.step.result.is_ok() && applied.first_refusal.is_none();
        let effects = &applied.step.effects;
        if clean {
            if effects.iter().any(|e| matches!(e, Effect::SubmitStart(_))) {
                self.status.set("Play pending");
            }
            if let Some(start) = effects.iter().find_map(|e| if let Effect::SubmitRecord(s) = e { Some(*s) } else { None }) {
                self.status.set(if start.count_in.is_some() && start.from.is_some() { "Count-in" } else { "Record pending" });
            }
            // A transition that finalized a pass wrote it before the finalization (the port's
            // `finish_pass`, today's order), so the placement's summary is not overwritten here.
            if effects.contains(&Effect::SubmitStop)
                && !effects.contains(&Effect::FinishPass)
                && matches!(after, TransportPhase::StopPending { then: lc::AfterStop::Park { .. } | lc::AfterStop::Resume(_) })
            {
                self.status.set("Stop pending");
            }
            if effects.contains(&Effect::SubmitRelease) {
                self.status.set("All MIDI notes off pending");
            }
        }
        for effect in effects {
            match effect {
                Effect::Outcome(Outcome::Playing) if self.status.shown() == "Play pending" => self.status.set("Playing"),
                Effect::Outcome(Outcome::Recording) if self.status.shown() == "Record pending" || self.status.shown() == "Count-in" => {
                    self.status.set("Recording")
                }
                Effect::Outcome(Outcome::Stopped) if self.status.shown() == "Stop pending" => self.status.set("Stopped"),
                Effect::Outcome(Outcome::AllNotesOff) => self.status.set("All MIDI notes off"),
                Effect::Message(Message::StageFailure(failure)) => self.status.set(super::start_failure_text(*failure)),
                Effect::Message(Message::Fault) if !self.status.shown().contains("faulted") => {
                    self.player_requests.fail(&mut self.status, transit_playback::PlayerError::Faulted.to_string());
                }
                Effect::Message(Message::MidiTransportLost) => self.status.set(MIDI_TRANSPORT_LOST),
                _ => {}
            }
        }
        // B1: the clock wait shows "Record pending"; a count-in that ended without latching says so.
        if matches!(after, TransportPhase::WaitingForClock { .. })
            && !matches!(before, TransportPhase::WaitingForClock { .. })
            && self.status.shown() == "Count-in"
        {
            self.status.set("Record pending");
        }
        let pass_before =
            matches!(before, TransportPhase::RecordPending { .. } | TransportPhase::CountIn { .. } | TransportPhase::WaitingForClock { .. });
        let pass_after =
            matches!(after, TransportPhase::RecordPending { .. } | TransportPhase::CountIn { .. } | TransportPhase::WaitingForClock { .. });
        if pass_before && !pass_after && (self.status.shown() == "Count-in" || self.status.shown() == "Record pending") {
            self.status.clear();
        }
    }

    /// The capabilities and the transport flags, published to the engine (section 8): the host
    /// writes `recording` as the Recording phase and `playing` as observed playback.
    pub(crate) fn publish_transport(&mut self) {
        if self.player.is_some() {
            self.engine.transport.recording = matches!(self.lifecycle.phase, TransportPhase::Recording { .. });
        }
        self.engine.capabilities = Some(self.host_capabilities());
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
    /// then its acknowledgment frontiers. Each receipt retires its fact at once (the refusal's
    /// text shown once, as before); the events they make are returned tagged with the runtime
    /// they were drained under, for delivery after the refresh.
    pub(crate) fn drain_tagged(&mut self) -> Vec<Tagged<Event>> {
        let runtime = self.lifecycle.requests.runtime();
        let mut events = Vec::new();
        if self.player.is_none() {
            return events;
        }
        while let Some(p) = &self.player {
            let polled = p.poll_notices(&mut self.player_requests.notices);
            let count = self.player_requests.result(&mut self.status, polled).unwrap_or(0);
            for index in 0..count.min(self.player_requests.notices.len()) {
                let Some(notice) = self.player_requests.notices.get_mut(index).and_then(Option::take) else { continue };
                events.extend(self.take_notice(runtime, notice));
            }
            if count < self.player_requests.notices.len() {
                break;
            }
        }
        let progress = self.player.as_ref().map(Player::recovery_progress);
        if let Some((stop, release)) = progress.and_then(|p| self.player_requests.result(&mut self.status, p)) {
            events.extend(self.lifecycle.frontiers(runtime, stop, release));
        }
        events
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
                let ok = applied(&r);
                // The Play slot's receipt: an applied one says "Playing" over "Play pending", as
                // main did whatever the transport phase (a start still tracked when a punch-in
                // Record was admitted keeps the pass phase, so no phase change says it).
                if self.admission.play_slot == Some((runtime, r.sequence)) {
                    self.admission.play_slot = None;
                    if ok && self.status.shown() == "Play pending" {
                        self.status.set("Playing");
                    }
                }
                let kind = match r.handler_result {
                    _ if !ok => ReceiptKind::Refused,
                    Some(transit_playback::ActionResult::RecordingStarted(point)) => ReceiptKind::Started(point),
                    _ => ReceiptKind::Applied,
                };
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
            Status::Failed(failure) => Stage::Failed(failure),
            Status::Cancelled => Stage::Cancelled,
        };
        let runtime = self.lifecycle.requests.runtime();
        self.lifecycle.stage(runtime, ticket, stage)
    }

    /// Admission step 3: refresh observed playing and publish position through
    /// `publish_position`. True when playback ended since the last publication.
    pub(crate) fn refresh_playback(&mut self) -> bool {
        let Some(p) = &self.player else { return false };
        let playing = p.is_playing();
        let ended = self.engine.transport.playing && !playing;
        if ended {
            p.set_speed(1.0);
        }
        self.engine.transport.playing = playing;
        self.publish_position();
        ended
    }

    /// Publish the Player's position while playing and while stopped, except after a
    /// session reset, when the new session's start is reported until playback starts.
    /// At a natural end this reports the resting position immediately; main briefly
    /// reported the cursor first (the accepted S2d readout difference).
    /// Lifecycle decisions read `observed`, not this published field.
    pub(crate) fn publish_position(&mut self) {
        let Some(p) = &self.player else { return };
        if p.is_playing() {
            self.admission.reset_position = None;
            self.engine.transport.position = p.position();
        } else {
            self.engine.transport.position = self.admission.reset_position.unwrap_or_else(|| p.position());
        }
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
        if ended && !stop_owed {
            self.lifecycle_admit(Event::StoppedByItself, None);
        }
        self.follow_latch();
    }

    /// W1: an owed Stop retried on every host tick, its deadline checked first.
    pub(crate) fn retry_owed_stop(&mut self) {
        if self.player.is_some() && self.lifecycle.requests.owed_since().is_some() {
            let now = self.host_now;
            self.lifecycle_admit(Event::OwedStop { now }, None);
        }
    }

    /// A Player call that came back `Faulted` feeds R13 once (a runtime whose driver asked to be
    /// reset is retired by V3 and reopened instead).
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
        // Punch or stopped start from fresh playback (section 7, step 4; tables C).
        let playing = self.observed().playing;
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
            TransportPhase::Recording { count_in, .. } => count_in,
            _ => None,
        }
    }
}
