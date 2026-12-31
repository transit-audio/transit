//! The admission boundary (ADR 0062 section 7): every transport change reaches the host through
//! [`StudioApp::admit`], inside the change and before its caller's next guard, in one order:
//! supersede (the reset generation moves here), drain the Player's receipts (each retires its
//! fact), refresh playing, position and the record start's stage, deliver what was drained with
//! that fresh observation, then apply the requests in order through the lifecycle (slice S2d:
//! the phase, the tracked requests and the capabilities are the lifecycle's). Also the reset
//! generation that the readers which looked for a queued `ResetSession` read instead.

use super::transport::prime_disk;
use super::*;
use lifecycle::{AfterStop, Disposition, Event, RecordPrep, TransportPhase};

/// What reaches the host through [`StudioApp::admit`].
pub(crate) enum Cause {
    /// The transport requests the engine commands just queued.
    Commands,
    /// A click on the ruler or on empty timeline space: a Locate to `at` (B14). The click keeps
    /// its own cursor and selection handling.
    Locate(Samples),
    /// A Stop the host requires: before a session replacement or a quit while a pass is under
    /// way, when the autosave closes, and before a Player replacement.
    Stop,
    /// A real-time render (`file.bounce_mix` in real time) with its parameters.
    RenderStart(serde_json::Value),
    /// The running real-time render cancelled (its dialog, All Notes Off, an export cancelled,
    /// quit).
    RenderCancel,
    /// The first Player installed (the launch open).
    Install(Box<Player>),
    /// A Player replacement asked for: refused while a pass is under way (Td).
    ReplaceRequested,
    /// The old Player was dropped for a new one: what was tracked on it is gone.
    OldPlayerRetired,
    /// The app quits: the take is finished, the input returned, the Player dropped.
    Shutdown,
    /// A message of the followed sync source, after ingress validation (ADR 0043 section 2,
    /// installment 1f): admitted through the selected-source matrix. A source Stop supersedes in
    /// step 1, before any receipt can release held or deferred work.
    Source(lifecycle::SourceAction),
    /// Nothing to apply: the drain and the refresh alone, so a decision about to be made outside
    /// the lifecycle (the button path's duplicate Locate filtering) reads fresh state; what a
    /// delivery released waits for the next admission of commands, as after any other cause.
    Refresh,
}

/// What the host keeps across admissions (ADR 0062 section 7).
#[derive(Default)]
pub(crate) struct Admission {
    /// Counts the session replacements applied: each `ResetSession` increments it once (the
    /// lifecycle's own generation follows it).
    pub(crate) reset_generation: u64,
    /// The generation the plug-in editors' edits were last drained in: the first successful drain
    /// after a reset drops what the old document's editors still report.
    pub(crate) editor_generation: u64,
    /// The generation `copied` was made in.
    pub(crate) copied_generation: u64,
    /// A reset whose Stop could not be submitted yet: the replacement session is not published
    /// until a Stop is submitted or the old Player is retired.
    pub(crate) reset_preparation_pending: bool,
    /// The newest reset's Stop: while it is tracked (or a Stop is owed in StopPending Reset) the
    /// replacement session is not published (section 7, from S2d).
    pub(crate) reset_stop: Option<transit_playback::action_lane::Sequence>,
    /// The Player error the last session publication refused with (`sync_player_session`), kept
    /// so a start refused by its preconditions keeps the error's fault classification. Read only
    /// by `start_preconditions_typed`.
    pub(crate) publication_error: Option<transit_playback::PlayerError>,
    /// While `start_preconditions_typed` runs: the first refusal text noted for the command (what
    /// the command's result answers), whatever the status line shows afterward.
    pub(crate) noted_during: Option<Option<String>>,
    /// While the Player port checks a submission's preconditions: the port owns the refusal of
    /// the session publication and of the nested reopen's returned error (it returns it to the
    /// lifecycle, which answers the command), so those are not also counted here.
    pub(crate) port_owned: bool,
    /// The current Record was submitted as a stopped start (`from` given), until a Play-family
    /// start or a Stop is submitted. While its fact is tracked, whatever stage the pass has
    /// reached, it is not a pending Play (B6), but the Play button still ignores a click and a
    /// stuck plug-in still gives Play its reason ([`StudioApp::stopped_record_outstanding`]).
    pub(crate) record_from_stopped: bool,
    /// The record start of the pass under way: its ticket-owned reader, for the stage read.
    pub(crate) pass_reader: Option<transit_playback::record::start::Reader>,
    /// The document the take under way records into; the placement takes it.
    pub(crate) pass_document: Option<super::recording::PassDocument>,
    /// The start whose failure was said while its audio goes on being recorded until Stop (#846).
    pub(crate) failure_said: Option<transit_playback::record::start::Ticket>,
    /// The pass's end, in session samples since its latch, from the receipt of the record-off that
    /// ended it while playback continued (ADR 0069 section 1.5): the frame the audio thread applied
    /// it at. Set only for the pass whose ticket the receipt names; the placement takes it.
    pub(crate) pass_end: Option<Samples>,
    /// Clock follow (S7): the same record-off's FOLLOWED position, latch-relative in
    /// session samples, when the pass latched at a followed position and following played: the
    /// MIDI's end and cut (the audio's stays `pass_end`). Rewritten at every receipt that sets
    /// `pass_end`; the placement takes it only with `pass_end`.
    pub(crate) follow_midi_end: Option<Samples>,
    /// When it was last saved how far the pass over a followed clock has come (#940).
    pub(crate) reach_saved: Option<std::time::Duration>,
    /// The last recording was ended by the master's Stop, moments ago: it may be starting again (#940).
    pub(crate) master_stopped: Option<crate::midi_sync::follow_record::MasterStopped>,
    /// The application evidence reader (ADR 0043 section 5): the runtime it reads and the newest
    /// publication it applied to the ledger.
    pub(crate) evidence: lifecycle::EvidenceIntake,
    /// The evidence intake's counts so far.
    pub(crate) evidence_report: lifecycle::IntakeReport,
    /// The ledger runtime and the playback runtime whose evidence is applied under it (the
    /// Player that owns it), bound at the install and at the old Player's retirement.
    pub(crate) evidence_owner: Option<(u64, u64)>,
    /// The Resume check (H2) is scheduled for the next H4.
    pub(crate) resume_check: bool,
    /// After a session reset, while the Player's position still belongs to the session before: the new
    /// session's start, published in its place. Nothing of the Player's is kept or heard then (#846).
    /// Cleared once the Player has taken the session and [`Self::position_established`] holds.
    pub(crate) reset_position: Option<Samples>,
    /// The Player has applied a position the session established itself: a start of any kind, a
    /// count-in, a Locate. Read from the application evidence, the one place all of them go through
    /// ([`StudioApp::take_evidence`]).
    pub(crate) position_established: bool,
    /// The text the Resume's local refusal showed (H2).
    pub(crate) resume_refusal: Option<String>,
    /// An admission is running: one a transition makes (a second Stop's Return to Zero) leaves its
    /// requests to it, applied inside that transition without draining again.
    pub(crate) active: bool,
    /// What the admission's requests did so far (section 7, results): a request reached the
    /// transport (the Player, or the simulated transport without one), was held or deferred, or
    /// was refused with this text (the first refusal).
    submitted: bool,
    held: bool,
    deferred: bool,
    refusal: Option<String>,
    /// A started real-time render's reply.
    render_reply: Option<serde_json::Value>,
    /// This admission's source Stop already re-sent the Reset's Stop in step 1 (ADR 0043 section
    /// 2, "selected-source Stop while a Stop is pending"): step 5 applies nothing more for it.
    source_stop_applied: bool,
}

/// What requests did: (submitted, held, deferred, first refusal).
type Accounting = (bool, bool, bool, Option<String>);

impl Admission {
    /// A request reached the transport.
    pub(crate) fn note_submitted(&mut self) {
        self.submitted = true;
    }

    /// A start was held until the stop completes.
    pub(crate) fn note_held(&mut self) {
        self.held = true;
    }

    /// A command was deferred until the take-safe locate resumes.
    pub(crate) fn note_deferred(&mut self) {
        self.deferred = true;
    }

    /// A request was refused with `text` (also on the status line, as before). The first refusal
    /// is the command's.
    pub(crate) fn note_refused(&mut self, text: &str) {
        self.refusal.get_or_insert_with(|| text.to_owned());
        if let Some(first @ None) = &mut self.noted_during {
            *first = Some(text.to_owned());
        }
    }

    /// The first refusal noted in the admission under way, if any (its cause).
    pub(crate) fn noted_cause(&self) -> Option<&str> {
        self.noted_during.as_ref().and_then(|n| n.as_deref())
    }

    /// A refusal of the session publication, the nested reopen's returned error, or a start
    /// precondition: kept for the port's diagnostic, and counted for the command only when the
    /// Player port is not the one that owns it.
    pub(crate) fn note_publication_refused(&mut self, text: &str) {
        if let Some(first @ None) = &mut self.noted_during {
            *first = Some(text.to_owned());
        }
        if !self.port_owned {
            self.refusal.get_or_insert_with(|| text.to_owned());
        }
    }

    /// A started real-time render's reply, for the command that started it.
    pub(crate) fn set_render_reply(&mut self, reply: serde_json::Value) {
        self.render_reply = Some(reply);
    }

    /// Test only: the first refusal noted for the command so far (what its result will answer).
    #[cfg(test)]
    pub(crate) fn refusal_for_test(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// Test only: start a command's accounting afresh, as an admission's step 5 does.
    #[cfg(test)]
    pub(crate) fn clear_accounting_for_test(&mut self) {
        let _ = self.take_accounting();
    }

    /// An admission is running.
    pub(crate) fn admitting(&self) -> bool {
        self.active
    }

    /// Takes what the requests did so far, leaving none.
    fn take_accounting(&mut self) -> Accounting {
        (std::mem::take(&mut self.submitted), std::mem::take(&mut self.held), std::mem::take(&mut self.deferred), self.refusal.take())
    }

    /// Adds what other requests did (a refusal already noted stays the first).
    fn add(&mut self, (submitted, held, deferred, refusal): Accounting) {
        self.submitted |= submitted;
        self.held |= held;
        self.deferred |= deferred;
        if let Some(text) = refusal {
            self.note_refused(&text);
        }
    }

    /// The command's result from its requests: `Err` if any was refused (the requests before it
    /// stay applied), else `Held` or `Deferred` if any was, else `Submitted` if any reached the
    /// transport, else `NoEffect`.
    fn result(&mut self) -> Result<Disposition, String> {
        Self::outcome(self.take_accounting())
    }

    /// The result of what requests did.
    fn outcome((submitted, held, deferred, refusal): Accounting) -> Result<Disposition, String> {
        match refusal {
            Some(text) => Err(text),
            None if held => Ok(Disposition::Held),
            None if deferred => Ok(Disposition::Deferred),
            None if submitted => Ok(Disposition::Submitted),
            None => Ok(Disposition::NoEffect),
        }
    }
}

/// The `"transport"` field of a command's reply.
pub(crate) fn reply(disposition: Disposition) -> &'static str {
    match disposition {
        Disposition::Submitted => "submitted",
        Disposition::Held => "held",
        Disposition::Deferred => "deferred",
        Disposition::NoEffect => "no_effect",
    }
}

impl StudioApp {
    /// The one entry for a transport change, synchronous: what it did is decided before this
    /// returns.
    pub(crate) fn admit(&mut self, cause: Cause) -> Result<Disposition, String> {
        if matches!(cause, Cause::Commands) && self.engine.transport_requests.is_empty() {
            return Ok(Disposition::NoEffect);
        }
        if matches!(cause, Cause::RenderCancel) && self.finish.realtime.running.is_none() {
            return Ok(Disposition::NoEffect);
        }
        if self.admission.active {
            // A cause a transition makes (a second Stop's Return to Zero, Park's held start, the
            // Player replaced while a reset publishes its session) is applied inside the running
            // admission, without draining again; what it did also counts for the running one.
            let outer = self.admission.take_accounting();
            self.supersede(&cause);
            self.apply_cause(cause);
            self.lifecycle_fault_boundary();
            let inner = self.admission.take_accounting();
            let nested = Admission::outcome(inner.clone());
            self.admission.add(outer);
            self.admission.add(inner);
            return nested;
        }
        // What was noted before this admission (a session publication refused outside any
        // admission) is not this command's result (section 7).
        let _ = self.admission.take_accounting();
        self.admission.active = true;
        // 1. Supersede. What it applied (a Record consumed while a take-safe locate waits, and its
        // Stop) is part of this command's result (section 7), kept apart from the drain's work.
        self.supersede(&cause);
        let superseded = self.admission.take_accounting();
        // The command's own requests wait for step 5: a nested request a delivery makes (Park's
        // held start, Return to Zero) is applied inside its transition, never ahead of them.
        let queued = std::mem::take(&mut self.engine.transport_requests);
        // 2 to 4. Drain (each receipt retires its fact), refresh playing, position and the stage,
        // then deliver what was drained with the fresh observation.
        self.drain_refresh_deliver();
        self.lifecycle_fault_boundary();
        // 5. Apply: deferred commands a delivery released first, then the command's requests.
        // What the drain released above is not the command's.
        self.engine.transport_requests.extend(queued);
        let _ = self.admission.take_accounting();
        self.admission.add(superseded);
        self.apply_cause(cause);
        self.lifecycle_fault_boundary();
        self.publish_transport();
        self.admission.active = false;
        self.admission.result()
    }

    /// Admission step 1: a Reset, Stop or Pause discards the held start and the deferred commands
    /// before any receipt can release them and disables a pending Resume restart (the command's
    /// own cell then ends the Resume in step 5, its Stop requirement kept, D-1); each
    /// `ResetSession` increments the reset generation. A Record while a take-safe locate waits to
    /// resume is applied here (C7 in StopPending Resume) and consumed, never held or started.
    fn supersede(&mut self, cause: &Cause) {
        let resets = self.engine.transport_requests.iter().filter(|r| matches!(r, TransportRequest::ResetSession)).count();
        self.admission.reset_generation += resets as u64;
        self.lifecycle.reset_generation = self.admission.reset_generation;
        let reset = resets > 0;
        // The hosted transport sender's reset fence, before the reset is applied (step 5): every
        // fence read after this cancels the old session's stopped SPP; one already past its read
        // may still be in flight (ADR 0043 amendment 2026-12-07).
        if reset && let Some(player) = &self.player {
            player.fence_midi_sync(self.admission.reset_generation);
        }
        // The old session's queued input is rejected at its reset (ADR 0043 amendment 2026-12-07
        // (2), item 3, rule 10, with the Player retained): every open input's ingress cutoff is
        // taken here, before any receipt can complete the Reset, so nothing a port offered before
        // the replacement acts in the new session on either path; the button messages waiting
        // behind a pending Stop are the old session's too. The guard, its revisions and the routes
        // are untouched.
        if reset {
            if let Some(player) = &self.player {
                player.cancel_midi_buttons();
            }
            self.midi_transport.waiting.clear();
        }
        let source_stop = matches!(cause, Cause::Source(lifecycle::SourceAction::Stop));
        let stop = matches!(cause, Cause::Stop)
            || source_stop
            || self.engine.transport_requests.iter().any(|r| matches!(r, TransportRequest::Stop | TransportRequest::Pause));
        if reset || stop {
            self.lifecycle.held.drop_held();
            self.lifecycle.deferred.discard();
            self.admission.resume_check = false;
        }
        // A followed Stop's ingress cancellation (record section 2, amended 2026-12-05): its
        // ingress cutoff was taken just before this admission (`admit_source_message`), so what is
        // still in ingress is refused at the take; the button messages queued behind a pending
        // Stop arrived before it, so they are canceled here (an older Play or Record never runs
        // after this Stop).
        if source_stop {
            self.midi_transport.waiting.clear();
        }
        // The same section: in Reset a source Stop re-sends Stop, and that required Stop is
        // executed exactly once even if the receipt delivery of this admission would complete the
        // Reset. It is executed here, before the drain, so the pre-drain phase (Reset) is the one
        // it acts in and Reset completion waits for it too; step 5 applies nothing more for it.
        if source_stop && self.player.is_some() && self.lifecycle.phase == (TransportPhase::StopPending { then: AfterStop::Reset }) {
            let applied = self.lifecycle_admit_source(lifecycle::SourceAction::Stop);
            self.account(&applied, None);
            self.admission.source_stop_applied = true;
        }
        if self.player.is_some()
            && matches!(self.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Resume(_) })
            && let Some(at) = self.engine.transport_requests.iter().position(|r| *r == TransportRequest::Record)
        {
            self.engine.transport_requests.remove(at);
            self.admission.resume_check = false;
            let applied = self.lifecycle_admit(Event::Record(RecordPrep::Cannot), Some(TransportRequest::Record));
            self.account(&applied, None);
            self.midi_transport.waiting.clear();
        }
    }

    /// Admission step 5 for `cause`.
    fn apply_cause(&mut self, cause: Cause) {
        match cause {
            Cause::Commands => self.apply_queued_requests(),
            // A Stop the host requires keeps the cursor (no Return to Zero): the Pause row, whose
            // stopped cell has no effect (D6, since S2g).
            Cause::Stop if self.player.is_some() => self.transport_event(Event::Pause, None),
            Cause::Stop => self.stop_play(),
            // With a Player the Rendering phase refuses the click (C13 in Rendering: Tn); without
            // one only the test fake renders, and it refuses it the same way.
            Cause::Locate(at) if self.player.is_some() => self.transport_event(Event::RulerClick(at), Some(TransportRequest::Locate(at))),
            Cause::Locate(_) if self.finish.realtime.running.is_some() => {
                self.status.set(crate::finish::REALTIME_REFUSED_TRANSPORT);
                self.admission.note_refused(crate::finish::REALTIME_REFUSED_TRANSPORT);
            }
            Cause::Locate(at) => self.sim_locate(at),
            // ADR 0043 amendment 2026-12-07 (2), item 6: a real-time render needs transit on its own
            // transport; while there is an effective source (missing, pending or following) it is
            // refused before anything else. An inert stored request never blocks it.
            Cause::RenderStart(_) if self.ext_refuses_render() => {
                self.status.set(crate::midi_sync::follow::RENDER_REFUSED);
                self.admission.note_refused(crate::midi_sync::follow::RENDER_REFUSED);
            }
            // E1: the phase becomes Rendering and the render's Play is tracked, or the start is
            // refused (Tx, a render already running, or the render's own checks).
            Cause::RenderStart(p) if self.player.is_some() => {
                self.finish.realtime.spec = Some(p);
                self.transport_event(Event::RenderStart, None);
                self.finish.realtime.spec = None;
                // Render admission fences Resync (ADR 0043 amendment 2026-12-07 (2), item 4): a
                // request still in the output worker's mailbox is canceled before this admission
                // completes, and the worker publishes it stale.
                if matches!(self.lifecycle.phase, TransportPhase::Rendering { .. })
                    && let Some(player) = &self.player
                {
                    player.cancel_midi_sync_resyncs();
                }
            }
            Cause::RenderStart(p) => match self.start_realtime(&p) {
                Ok(reply) => {
                    self.admission.render_reply = Some(reply);
                    self.admission.note_submitted();
                }
                Err(why) => self.admission.note_refused(&why),
            },
            // E2 from the dialog (its Cancel, an export cancelled, quit): the cancel's Stops tracked
            // or owed, a writer result it returned fed through E3.
            Cause::RenderCancel if self.player.is_some() => {
                self.transport_event(Event::RenderCancel(lifecycle::CancelReason::Dialog), None);
                self.admission.note_submitted();
            }
            Cause::RenderCancel => {
                self.cancel_realtime();
                self.admission.note_submitted();
            }
            Cause::Install(player) => {
                self.player = Some(*player);
                self.bind_evidence();
            }
            Cause::ReplaceRequested if self.player.is_some() => self.transport_event(Event::ReplaceRequested, None),
            Cause::ReplaceRequested => {
                if self.record_engaged() {
                    self.admission.note_refused(crate::audio_devices::REFUSED_RECORDING);
                }
            }
            Cause::OldPlayerRetired => {
                // Actual retirement: every fact retired and a new runtime, then V4b's cleanup. The new
                // runtime is the replacement's: only its evidence is applied from now on.
                self.lifecycle.player_retired();
                self.bind_evidence();
                if self.player.is_some() {
                    self.lifecycle_admit(Event::OldPlayerRetired, None);
                }
                self.player_requests.player_replaced();
                self.admission.pass_reader = None;
                self.admission.resume_check = false;
                self.admission.reset_stop = None;
                self.admission.reset_position = None;
                // Nothing of the old Player's reset is left to submit.
                self.admission.reset_preparation_pending = false;
                self.publish_transport();
            }
            // Re-sent in step 1 already (a source Stop in Reset): exactly once.
            Cause::Source(lifecycle::SourceAction::Stop) if std::mem::take(&mut self.admission.source_stop_applied) => {}
            // Duplicate filtering after the matrix's precedence and against fresh state: this
            // admission drained every receipt (an applied intention is retired) and refreshed the
            // position before this step (record section 2, pending-locate equivalence).
            Cause::Source(lifecycle::SourceAction::Locate(at)) if self.player.is_some() && self.locate_duplicate(at) => {}
            Cause::Source(action) if self.player.is_some() => {
                let applied = self.lifecycle_admit_source(action);
                self.account(&applied, None);
            }
            // Only a Player's MIDI side delivers a source's messages.
            Cause::Source(_) => {}
            Cause::Refresh => {}
            Cause::Shutdown => {
                self.close_input();
                self.player = None;
                // Dropping the Player discharges every request and owed Stop.
                self.lifecycle.player_retired();
                self.admission.evidence_owner = None;
                self.lifecycle.phase = TransportPhase::Stopped;
                self.lifecycle.speed = lifecycle::Speed::Normal;
                self.publish_transport();
            }
        }
    }

    /// The reply of the real-time render the last [`Cause::RenderStart`] started.
    pub(crate) fn take_render_reply(&mut self) -> serde_json::Value {
        self.admission.render_reply.take().unwrap_or_default()
    }

    /// A frame begins outside every admission: one a panic left unfinished (`guarded` catches
    /// it) must not hold back the next frame's admissions.
    pub(crate) fn admission_frame_boundary(&mut self) {
        self.admission.active = false;
    }

    /// One command's event through the lifecycle, its result counted for the command.
    fn transport_event(&mut self, event: Event, command: Option<TransportRequest>) {
        let applied = self.lifecycle_admit(event, command);
        self.account(&applied, None);
    }

    /// The transport event of a queued request (Record is prepared separately).
    fn request_event(r: &TransportRequest) -> Event {
        match r {
            TransportRequest::Play => Event::Play,
            TransportRequest::PlayExact(at) => Event::PlayExact(*at),
            TransportRequest::PlaySelection => Event::PlaySelection,
            TransportRequest::TogglePlay => Event::TogglePlay,
            TransportRequest::Stop => Event::Stop,
            TransportRequest::Pause => Event::Pause,
            TransportRequest::Record => Event::Record(RecordPrep::Cannot),
            TransportRequest::Locate(at) => Event::Locate(*at),
            TransportRequest::HalfSpeed => Event::HalfSpeed,
            TransportRequest::Scrub(at) => Event::Scrub(*at),
            TransportRequest::AllNotesOff => Event::AllNotesOff,
            TransportRequest::ResetSession => Event::ResetSession,
        }
    }

    /// Apply the queued transport requests in order, each seeing the effects of those before it.
    pub(crate) fn apply_queued_requests(&mut self) {
        let mut reqs: std::collections::VecDeque<TransportRequest> = std::mem::take(&mut self.engine.transport_requests).into();
        if !reqs.is_empty() {
            // The callback services these under the follow settings as they are now, not as the
            // last frame handed them over.
            self.push_follow_intent();
        }
        while let Some(r) = reqs.pop_front() {
            self.followed_end_seen(&r);
            if self.player.is_none() {
                self.apply_sim_request(r, &mut reqs);
                continue;
            }
            // Clock follow (slice 4): while the followed master owns transport a local
            // Play joins it or waits for its Start; the Player is not commanded.
            if self.follow_local_request(&r) {
                continue;
            }
            // For every request, before any of them is applied, whatever the arms below do with it: once
            // the Stop is submitted the count-in can no longer be told to discard its audio. A Record that
            // is refused has captured audio too, which `end_refused_record` keeps.
            self.cancel_count_in_by_user(&r);
            if r == TransportRequest::Record && self.record_waits_its_turn() {
                continue;
            }
            self.restarts.record_waits = false;
            match r {
                TransportRequest::ResetSession => self.reset_session(),
                TransportRequest::Record => {
                    let (event, prepared) = self.record_event();
                    let ready = matches!(event, Event::Record(RecordPrep::Ready(_)));
                    let applied = self.lifecycle_admit(event, Some(r));
                    let kept = if ready && applied.step.result.is_err() { self.end_refused_record() } else { None };
                    self.account(&applied, prepared);
                    if let Some(kept) = kept {
                        // The refusal, then what became of the audio captured by then.
                        let line = format!("{} {kept}", self.status.last_text());
                        self.status.set(&line);
                    }
                }
                TransportRequest::AllNotesOff => {
                    self.live_clear();
                    self.transport_event(Event::AllNotesOff, Some(r));
                }
                TransportRequest::Stop | TransportRequest::Pause => {
                    self.live_clear();
                    self.transport_event(Self::request_event(&r), Some(r));
                }
                r => self.transport_event(Self::request_event(&r), Some(r)),
            }
        }
    }

    /// A Record refused before its submission (a fault, a reopen) or by it: the preparation is not a fact and
    /// is cleaned up (section 4). Audio that arrived since its takes were armed is kept, not placed
    /// (#846): the report of that, when there is any.
    pub(super) fn end_refused_record(&mut self) -> Option<String> {
        if let Some(player) = &self.player {
            player.refuse_record_start();
        }
        let listed = self.engine.session().unplaced_takes.len();
        self.end_pass_capture();
        self.place_pass(None);
        self.admission.pass_reader = None;
        let kept = self.engine.session().unplaced_takes.len() > listed;
        self.pass_report.clone().filter(|_| kept)
    }

    /// The musician's own cancel of a count-in: Stop, Pause, the Play/Stop key, or Record again
    /// (which cancels a pending Record). Only here, where a command's request is applied: a stop the
    /// host requires, a source's, a session reset, a device event and a Locate end a count-in too,
    /// and the audio captured since the press is then kept (#846). A device's own command is not the
    /// musician's (a drum machine reaching its end sends Stop); a button taught to the application is.
    /// Nor is any command while the output, or the input that is recorded, is not known to deliver: a
    /// count-in whose clicks have stopped, or that records nothing any more, failed before the musician
    /// stopped it. The same after a hang of the application, long enough for a device to have died in it
    /// unseen. The Player finds nothing to cancel when the start already failed or its count-in is
    /// over.
    fn cancel_count_in_by_user(&mut self, r: &TransportRequest) {
        let cancels = matches!(r, TransportRequest::Stop | TransportRequest::Pause | TransportRequest::TogglePlay | TransportRequest::Record);
        let now = self.watch_now();
        // Only of a recording that has not begun: how an ordinary one ended is judged when it is finished.
        let Some(player) = self.player.as_ref().filter(|player| cancels && player.record_start_undecided()) else { return };
        let input = self.recorder.as_mut().and_then(|recorder| recorder.failing_at(now));
        let input = input.or_else(|| player.unconfirmed_at(now).then_some(transit_playback::record::InputFailing::Unconfirmed));
        let unheard = !player.delivers_at(now);
        if unheard || input.is_some() {
            // What this command leaves of the recording is said again with what is wrong.
            (self.player_requests.unheard, self.player_requests.input_failed) = (unheard, input);
            self.pass_not_placed = None;
        } else if !self.midi_transport.from_device {
            player.cancel_count_in_by_user();
        }
    }

    /// ResetSession (C12) and the host's own reset of the old document's view and capture.
    fn reset_session(&mut self) {
        // The new session begins at 0. The audio thread keeps a place of its own for a followed
        // master's Continue: it is told before the reset's Stop, which writes that place down (#928).
        if let Some(player) = &self.player {
            player.begin_followed_session(0);
        }
        let applied = self.lifecycle_admit(Event::ResetSession, Some(TransportRequest::ResetSession));
        self.account(&applied, None);
        // The reset's Stop, while it is tracked, holds back the replacement session's
        // publication; a Stop that could not be submitted is owed and holds it back too.
        self.admission.reset_stop = self.lifecycle.requests.newest_stop();
        self.retain(0);
        self.restore_pending = true;
        self.sim = None;
        self.sim_speed = lifecycle::Speed::Normal;
        // The old capture belongs to the replaced document, never to the new one.
        self.close_input();
        self.input_failure = None;
        self.punch = None;
        self.arrange.gesture = None;
        // Copies made before this reset are the old document's.
        if self.admission.copied_generation < self.admission.reset_generation {
            self.copied.clear();
        }
        self.meters.clear();
        self.main_meter = MeterDisplay::default();
        // The Player's last snapshot is keyed by the old document's track ids, which the new
        // document reuses: fed on, it lit an idle strip's clip latch (#326).
        self.meter_snapshot = transit_playback::MeterSnapshot::default();
        // The cursor is per-session view state.
        self.place_cursor(0);
        self.ui.cursor_track = None;
        self.ui.focus_track = None;
        self.mixer.gesture = None;
        self.auto.gesture = None;
        crate::automation::discard(self);
        self.auto.selection.clear();
        self.engine.transport.position = self.cursor();
        prime_disk(self.engine.session(), self.engine.transport.position);
        self.admission.reset_position = Some(self.engine.transport.position);
        self.admission.position_established = false;
        // What was published as heard is of the session before.
        self.publish_heard();
        // The new session's view as it was last open here (`project_view`).
        self.project_view_reset();
        let _ = self.sync_player_session();
    }

    /// The newest reset's Stop is still outstanding: the replacement session waits (section 7).
    /// StopPending Reset lasts while the reset's Stop is tracked or owed (or playback still runs
    /// after it); a Reset Stop still tracked after another transition holds it back too.
    /// A reset that waits for a render to settle first (D8: `then_reset`) holds it back too.
    pub(crate) fn reset_stop_outstanding(&self) -> bool {
        let tracked = self.admission.reset_stop.is_some_and(|s| self.lifecycle.requests.stop_tracked(s));
        tracked
            || self.lifecycle.phase == (TransportPhase::StopPending { then: AfterStop::Reset })
            || matches!(self.lifecycle.phase, TransportPhase::Rendering { job: lifecycle::RenderJob::Retired { then_reset: true, .. } })
    }

    /// One request on the simulated transport (no Player; tables B): today's meanings.
    fn apply_sim_request(&mut self, r: TransportRequest, reqs: &mut std::collections::VecDeque<TransportRequest>) {
        match r {
            TransportRequest::ResetSession => {
                self.retain(0);
                self.restore_pending = true;
                self.sim = None;
                self.sim_speed = lifecycle::Speed::Normal;
                self.close_input();
                self.input_failure = None;
                self.punch = None;
                self.arrange.gesture = None;
                if self.admission.copied_generation < self.admission.reset_generation {
                    self.copied.clear();
                }
                self.meters.clear();
                self.main_meter = MeterDisplay::default();
                self.meter_snapshot = transit_playback::MeterSnapshot::default();
                self.place_cursor(0);
                self.ui.cursor_track = None;
                self.ui.focus_track = None;
                self.mixer.gesture = None;
                self.auto.gesture = None;
                crate::automation::discard(self);
                self.auto.selection.clear();
                self.engine.transport.position = self.cursor();
                self.project_view_reset();
                let _ = self.sync_player_session();
            }
            TransportRequest::Play => {
                if self.count_in_state().is_some() {
                    self.stop_play();
                } else if !self.is_playing() {
                    self.play_from_cursor();
                }
            }
            TransportRequest::PlayExact(at) => {
                self.retain(at);
                self.start_play(at, None, self.wanted_loop());
            }
            TransportRequest::Stop => {
                let was_stopped = !self.is_playing() && !self.engine.transport.recording && self.count_in_state().is_none();
                self.stop_play();
                if was_stopped {
                    // A second Stop returns to zero through the engine, before any later request.
                    let _ = self.run("transport.rtz", json!({}));
                    for request in std::mem::take(&mut self.engine.transport_requests).into_iter().rev() {
                        reqs.push_front(request);
                    }
                }
            }
            TransportRequest::Pause => self.stop_play(),
            TransportRequest::TogglePlay => {
                if self.is_playing() || self.count_in_state().is_some() {
                    self.stop_play();
                } else {
                    self.play_from_cursor();
                }
            }
            TransportRequest::Record => {
                if self.engine.transport.recording && self.is_playing() && self.sim_count_in.is_none() {
                    // Tables B (ADR 0069 section 9.9): Record while a pass records punches out at
                    // once; the simulation keeps playing.
                    self.admission.note_submitted();
                    self.finish_recording();
                } else if self.record_engaged() {
                    self.stop_play();
                } else {
                    self.start_recording();
                }
            }
            TransportRequest::Locate(at) => self.sim_locate(at),
            TransportRequest::PlaySelection => {
                if self.count_in_state().is_some() {
                    self.stop_play();
                } else {
                    let (from, end, looped) = self.selection_start();
                    self.start_play(from, end, looped);
                }
            }
            TransportRequest::HalfSpeed => {
                if self.count_in_state().is_some() {
                    self.stop_play();
                } else if self.record_engaged() {
                    self.status.set(super::recording::HALF_SPEED_WHILE_RECORDING);
                    self.admission.note_refused(super::recording::HALF_SPEED_WHILE_RECORDING);
                } else {
                    // Tables B: playing from the cursor at half speed (B7), restarted when playing.
                    let (from, end, looped) = self.cursor_start();
                    if self.start_sim(from, end, looped) {
                        self.sim_speed = lifecycle::Speed::Half;
                    }
                }
            }
            TransportRequest::Scrub(at) => self.engine.transport.position = at,
            TransportRequest::AllNotesOff => {
                self.live_clear();
                self.status.set("All MIDI notes off");
                self.admission.note_submitted();
            }
        }
    }

    /// A Locate on the simulated transport: position, cursor and retained position (tables B).
    /// A fixture's simulated pass under way keeps today's take-safe locate: finalized here and
    /// resumed at `at` by the next step (tables B are silent on a recording without a Player).
    fn sim_locate(&mut self, at: Samples) {
        self.retain(at);
        if self.record_engaged() {
            self.midi_transport.sim_resume = Some(at);
            self.complete_stop();
            self.admission.note_submitted();
            return;
        }
        self.set_cursor(at, None);
        self.locate_playing(at);
        self.resume_following();
        self.engine.transport.position = at;
    }
}

#[cfg(test)]
#[path = "admission_tests.rs"]
mod admission_tests;

#[cfg(test)]
#[path = "admission_fence_tests.rs"]
mod admission_fence_tests;
