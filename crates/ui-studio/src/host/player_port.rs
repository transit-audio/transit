//! The real Player port of the lifecycle (ADR 0062 slice S2d): it implements [`lifecycle::Port`]
//! and [`lifecycle::Host`] over the app, whose own lifecycle it drives, by calling the shared
//! helpers (`submit.rs`, the typed start and record preconditions, `end_pass_capture`,
//! `place_pass`), so there is one implementation of each submission.
//!
//! Result mapping, for every Player call it makes (`PlayerError` variants): `Ok(sequence)` is
//! tracked; `Faulted` is Faulted; every other variant (`Busy`, `SessionBackpressure`,
//! `SessionPending`, `Action(_)` (the lane's backpressure and full queues), `Source(_)`,
//! `NoSession`, `SequenceExhausted`, `NeedsReopen`, `NoPreparedRecording`, `RecordingActive`,
//! `InvalidNote`, `NoInstrument`) is a refusal without a fault, carrying the error's text. A start
//! refused by its preconditions is a refusal with the text they wrote (a device reopen, the session
//! still updating), unless a session publication inside them refused with `Faulted`: that is
//! Faulted (the precondition result is typed). The port owns those precondition refusals: the
//! admission's own refusal note is not also counted for them (`Admission::port_owned`).
//!
//! The retained recording-data reads are read only through the app's current recorder and
//! Player, so only under the current runtime: `queue_autosave`'s latch (from `place_pass`),
//! `pass_clock`'s latch (from `end_pass_capture`), the placement's latch (in `place_pass`).

use super::lifecycle::{Effect, Held, Host, Ledger, Port, RecordStart, StartCommand, Submission, Submitted};
use super::submit;
use crate::StudioApp;
use transit_engine::TransportRequest;
use transit_playback::action_lane::Sequence;
use transit_playback::{CountIn, PlayerError};

/// The refusal of a submission with no Player open.
const NO_PLAYER: &str = "No audio device is open.";
/// Record is never a Play-family start (an internal mismatch, never shown in practice).
const NOT_A_START: &str = "The transport could not start that.";

/// The app as the lifecycle's Player port.
pub struct PlayerPort<'a> {
    app: &'a mut StudioApp,
}

impl<'a> PlayerPort<'a> {
    pub fn new(app: &'a mut StudioApp) -> Self {
        Self { app }
    }

    /// The runtime number what is drained from the current Player is stamped with.
    pub fn runtime(&self) -> u64 {
        self.app.lifecycle.requests.runtime()
    }
}

/// `Ok` is tracked, `Faulted` is Faulted, everything else is a refusal without a fault. Either
/// error's text goes to the status line's error accumulator, as every Player error did before.
fn map(app: &mut StudioApp, result: Result<Sequence, PlayerError>) -> Submitted<Sequence> {
    match result {
        Ok(sequence) => Submitted::Tracked(sequence),
        Err(error) => {
            app.player_requests.fail(&mut app.status, error.to_string());
            if error == PlayerError::Faulted { Submitted::Faulted } else { Submitted::Refused(error.to_string()) }
        }
    }
}

// Test only: the Stop submissions the ports on this thread were asked to make, counted before
// any check or Player call, so a Stop the Player refuses (a faulted or reset runtime) or that has
// no Player to go to is counted too.
#[cfg(test)]
thread_local! {
    static STOP_ATTEMPTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Test only: how many Stop submissions the ports on this thread have attempted so far.
#[cfg(test)]
pub(crate) fn stop_attempts_for_test() -> u64 {
    STOP_ATTEMPTS.with(std::cell::Cell::get)
}

impl Port<Sequence> for PlayerPort<'_> {
    fn submit(&mut self, submission: Submission) -> Submitted<Sequence> {
        #[cfg(test)]
        if submission == Submission::Stop {
            STOP_ATTEMPTS.with(|n| n.set(n.get() + 1));
        }
        let app = &mut *self.app;
        if let Submission::Start(start) = submission {
            match app.start_preconditions_typed() {
                Ok(()) => {}
                Err(refusal) if refusal.error == Some(PlayerError::Faulted) => return Submitted::Faulted,
                // The first diagnostic the command's result answers.
                Err(refusal) => return Submitted::Refused(refusal.text),
            }
            let (from, end, looped) = match start {
                StartCommand::Play | StartCommand::TogglePlay | StartCommand::HalfSpeed => app.cursor_start(),
                StartCommand::PlayExact(at) => (at, None, app.wanted_loop()),
                StartCommand::PlaySelection => app.selection_start(),
                // Record is never a Play-family submission, and a held selected-source start is
                // resolved to an exact start before it is submitted (ADR 0043 slice 1).
                StartCommand::Record | StartCommand::Source(_) => return Submitted::Refused(NOT_A_START.into()),
            };
            let Some(p) = &app.player else { return Submitted::Refused(NO_PLAYER.into()) };
            let result = submit::play(p, app.engine.session(), from, end, looped);
            if result.is_ok() {
                // A newer start: the stopped Record no longer holds the Play button's clicks.
                app.admission.record_from_stopped = false;
            }
            return map(app, result);
        }
        if let Submission::RenderPlay = submission {
            // E1: the render start's checks and its Play, from the parameters being admitted.
            let Some(spec) = app.finish.realtime.spec.take() else { return Submitted::Refused(NO_PLAYER.into()) };
            return match app.begin_realtime(&spec, true) {
                Ok((reply, Some(sequence))) => {
                    app.admission.set_render_reply(reply);
                    Submitted::Tracked(sequence)
                }
                Ok((_, None)) => Submitted::Refused(NO_PLAYER.into()),
                Err(why) => Submitted::Refused(why),
            };
        }
        if let Submission::Record(RecordStart { ticket, .. }) = submission {
            // Ticket ownership: the start submitted is the one prepared for this pass; nothing
            // prepared is refused before any Player call.
            let Some(p) = &app.player else { return Submitted::Refused(NO_PLAYER.into()) };
            let midi_only = app.take_plan.as_ref().is_some_and(|plan| plan.takes.is_empty()) && p.midi_recording_prepared();
            let prepared = if midi_only {
                p.midi_recording_reader().map(|r| r.ticket())
            } else {
                app.recorder.as_ref().and_then(transit_playback::record::Recorder::start_reader).map(|r| r.ticket())
            };
            if prepared != Some(ticket) {
                return Submitted::Refused(PlayerError::NoPreparedRecording.to_string());
            }
            match app.record_preconditions_typed() {
                Ok(()) => {}
                Err(refusal) if refusal.error == Some(PlayerError::Faulted) => return Submitted::Faulted,
                Err(refusal) => return Submitted::Refused(refusal.text),
            }
        }
        if let Submission::SetLoop = submission {
            // The loop sent is the loop seen (L1).
            app.loop_seen = app.wanted_loop();
        }
        // The admission fence (ADR 0066 section 5, step 1): a Locate's position comes from the
        // document, so a tempo-map change made earlier in this step is requested first and the
        // Locate's plan prerequisite is that plan (a start's preconditions already request it).
        // The request only declines while the session is being reset or the device reopened (the
        // old document's transport stopping, or this Player about to be replaced); a Locate then
        // is refused with the text a start gets there, rather than held for a Player or document
        // that will not be the one it was meant for. A Locate during a tempo drag always goes.
        if let Submission::Locate(_) = submission
            && app.player.as_ref().is_some_and(|p| !p.requested_tempo_is(&app.engine.session().tempo))
            && !app.sync_player_session()
        {
            return Submitted::Refused(super::plugin_state::STILL_UPDATING.into());
        }
        let Some(p) = &app.player else { return Submitted::Refused(NO_PLAYER.into()) };
        let result = match submission {
            Submission::Start(_) | Submission::RenderPlay => return Submitted::Refused(NOT_A_START.into()),
            Submission::Record(RecordStart { from, count_in, .. }) => {
                // As the pass was planned: no end; a stopped start loops the range Play loops
                // (none without Cycle), a punch none.
                let looped = from.and(app.wanted_loop());
                // A stopped start holds the Play button's clicks until its receipt (B6 keeps it).
                app.admission.record_from_stopped = from.is_some();
                let midi_only = app.take_plan.as_ref().is_some_and(|plan| plan.takes.is_empty()) && p.midi_recording_prepared();
                match submit::record(p, app.recorder.as_ref(), midi_only, from, None, looped, count_in) {
                    Some(result) => result,
                    None => return Submitted::Refused(PlayerError::NoPreparedRecording.to_string()),
                }
            }
            Submission::RecordOff => submit::record_off(p),
            // RecordEnding's entry (ADR 0069 section 9.2): the record-off that ends the pass while
            // playback continues; the take waits for its receipt's applied frame.
            Submission::EndingRecordOff => submit::record_off(p),
            Submission::Stop => {
                // Clock follow (rig builds): every Stop the host submits is logged with the host's
                // phase and the call path, so a stop of followed playback names its source.
                #[cfg(feature = "clock-follow-rig")]
                log::info!(
                    "clock follow (rig): host Stop submitted in phase {:?} (following {}); from:\n{}",
                    app.lifecycle.phase,
                    app.following_clock(),
                    std::backtrace::Backtrace::force_capture()
                );
                let result = submit::stop(p);
                if result.is_ok() {
                    app.admission.record_from_stopped = false;
                }
                result
            }
            Submission::Locate(at) => {
                super::transport::prime_disk(app.engine.session(), at);
                submit::locate(p, at)
            }
            Submission::Release => submit::release(p),
            Submission::SetLoop => submit::set_loop(p, app.loop_seen),
        };
        map(app, result)
    }

    fn host(&mut self, effect: Effect, _requests: &Ledger<Sequence>) -> Vec<Submitted<Sequence>> {
        let app = &mut *self.app;
        match effect {
            Effect::SetSpeed(speed) => {
                if let Some(p) = &app.player {
                    p.set_speed(if speed == super::lifecycle::Speed::Half { 0.5 } else { 1.0 });
                }
            }
            Effect::SetCursor(at) => app.set_cursor(at, None),
            Effect::SetPosition(at) => app.engine.transport.position = at,
            Effect::SetRetained(at) => app.retain(at),
            Effect::MarkLoopSeen => app.loop_seen = app.wanted_loop(),
            Effect::FaultRuntime => {
                if let Some(p) = &app.player {
                    p.fault_runtime();
                }
            }
            // The render's cancel and poll return the Stops to track or owe; a writer result they
            // returned is kept for E3 and the settled message (record section 11).
            Effect::CancelRender(reason) => return crate::finish::realtime_render_stops(&app.cancel_render_report(reason)),
            Effect::TrackRenderObligations => return crate::finish::realtime_render_stops(&app.poll_render_report()),
            Effect::DisposeRenderWithoutStop => app.dispose_render(),
            Effect::ReturnToZero => {
                // Nested inside the Park completion, as today's second Stop runs it: the engine's
                // Locate is admitted inside this transition, without draining again.
                let _ = app.run("transport.rtz", serde_json::json!({}));
            }
            Effect::ResumeCheck => app.admission.resume_check = true,
            Effect::CancelOffers => app.cancel_midi_offers(),
            Effect::SetRecovering => app.set_midi_recovering(),
            Effect::RetireAll => {
                // The retirement's host part: the prepared resources finalized once, without a
                // record-off (cleanup creates no new facts); the pass's reader dropped.
                if app.take_resources() {
                    app.end_pass_capture();
                    app.place_pass(None);
                }
                app.admission.pass_reader = None;
                app.admission.resume_check = false;
            }
            Effect::LogAdopted => log::info!("transport: playback observed with nothing tracked; adopted as Playing"),
            // The display (Message, Outcome) is shown after the transition by the host, which
            // arbitrates the line once per transition (record section 12), the render's settled
            // message and its Reset continuation too; the loop kept during a pass needs no
            // action. Group, held, deferred and fault effects never reach the port.
            _ => {}
        }
        Vec::new()
    }

    fn finish_pass(&mut self, faulted: bool, count_in: Option<CountIn>, record_off_sent: bool) -> Option<Submitted<Sequence>> {
        // `finish_recording`'s own order: the capture's end, its record-off, the take's placement.
        // With nothing left to finalize (a retirement's host part already did, V3 and V4b) no
        // record-off is submitted: cleanup driven by finalizing is idempotent (section 8). On a
        // faulted runtime the record-off is attempted and its result ignored (section 6). From
        // RecordEnding the pass's record-off was submitted on entry and is not submitted again
        // (ADR 0069 section 9.6).
        let app = &mut *self.app;
        // The placement's report is a Note written during the transition: the "Stop pending" the
        // arbitration derives after it stays under it (record section 12, rule 1), as the report
        // replaced the pending text before.
        // Test only: what runs between the Stop's submission and the pass's finalization.
        #[cfg(test)]
        if let Some(hook) = app.test_before_finish.take() {
            hook(app);
        }
        if !faulted && !app.take_resources() {
            return None;
        }
        app.end_pass_capture();
        let record_off = if record_off_sent { None } else { app.player.as_ref().map(submit::record_off).map(|result| map(app, result)) };
        app.place_pass(count_in);
        app.admission.pass_reader = None;
        record_off
    }

    fn record_refused(&mut self, _start: RecordStart) {
        // The prepared pass is released without a record-off (its start was never submitted).
        self.app.end_pass_capture();
        self.app.place_pass(None);
        self.app.admission.pass_reader = None;
    }

    fn admit_held(&mut self, held: Held) {
        let request = match held.start {
            // ADR 0043 section 2: the followed source's held start, checked again (generations,
            // opening, cutoff, feedback) and its target resolved only now; one source-aware exact
            // start at it, or dropped when stale.
            StartCommand::Source(start) => match self.app.held_source_target(start) {
                Some(at) => TransportRequest::PlayExact(at),
                None => {
                    log::info!("transport: a held source start was stale at its release and was dropped");
                    return;
                }
            },
            StartCommand::Play => TransportRequest::Play,
            StartCommand::PlayExact(at) => TransportRequest::PlayExact(at),
            StartCommand::PlaySelection => TransportRequest::PlaySelection,
            StartCommand::TogglePlay => TransportRequest::TogglePlay,
            StartCommand::Record => TransportRequest::Record,
            StartCommand::HalfSpeed => TransportRequest::HalfSpeed,
        };
        // A nested admission of the held start, inside the transition that released it.
        self.app.engine.transport_requests.push(request);
        let outer = std::mem::replace(&mut self.app.admission.active, true);
        let _ = self.app.admit(super::Cause::Commands);
        self.app.admission.active = outer;
    }
}

impl Host<Sequence, TransportRequest> for PlayerPort<'_> {
    fn lifecycle(&mut self) -> &mut super::drive::HostLifecycle {
        &mut self.app.lifecycle
    }
}

#[cfg(test)]
#[path = "player_port_ingress_tests.rs"]
mod player_port_ingress_tests;
#[cfg(test)]
#[path = "player_port_tests.rs"]
mod player_port_tests;
