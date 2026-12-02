//! The real Player port of the lifecycle's integration path (ADR 0062 S2d staging (d)), UNATTACHED:
//! nothing in the app constructs or calls it outside tests until the activation commit. It
//! implements [`lifecycle::Port`] over the app by calling the shared helpers the legacy paths call
//! (`submit.rs`, `start_preconditions`, `prepare_pass`'s ticket, `end_pass_capture`,
//! `place_pass`), so there is one implementation of each submission.
//!
//! Result mapping, for every Player call it makes (`PlayerError` variants): `Ok(sequence)` is
//! tracked; `Faulted` is Faulted; every other variant (`Busy`, `SessionBackpressure`,
//! `SessionPending`, `Action(_)` (the lane's backpressure and full queues), `Source(_)`,
//! `NoSession`, `SequenceExhausted`, `NeedsReopen`, `NoPreparedRecording`, `RecordingActive`,
//! `InvalidNote`, `NoInstrument`) is a refusal without a fault, carrying the error's text. A start
//! refused by its preconditions is a refusal with the text they wrote (a device reopen, the session
//! still updating), unless a session publication inside them refused with `Faulted`: that is
//! Faulted (the precondition result is typed, `start_preconditions_typed`).
//!
//! The four retained recording-data reads (the round-5 inventory) are read only through the app's
//! current recorder and Player, so only under the current runtime: `queue_autosave`'s latch (called
//! from `place_pass`), `pass_clock`'s latch (from `end_pass_capture`), the placement's latch (in
//! `place_pass`); the legacy start-failure signal is not read here (the activation deletes it).
//! What the host drains is stamped with [`PlayerPort::runtime`], `Admission::player_runtime`.

use super::lifecycle::{Effect, Held, Ledger, Port, RecordStart, StartCommand, Submission, Submitted};
use super::submit;
use crate::StudioApp;
use transit_engine::TransportRequest;
use transit_playback::PlayerError;
use transit_playback::action_lane::Sequence;
use transit_playback::realtime_render::RenderReport;

/// The refusal of a submission with no Player open.
const NO_PLAYER: &str = "No audio device is open.";
/// Record is never a Play-family start (an internal mismatch, never shown in practice).
const NOT_A_START: &str = "The transport could not start that.";

/// The app as the lifecycle's Player port.
pub struct PlayerPort<'a> {
    app: &'a mut StudioApp,
    /// The writer result a render cancel or poll returned, for the render's own collection (S2e).
    pub render_result: Option<RenderReport>,
}

impl<'a> PlayerPort<'a> {
    pub fn new(app: &'a mut StudioApp) -> Self {
        Self { app, render_result: None }
    }

    /// The runtime number what is drained from the current Player is stamped with.
    pub fn runtime(&self) -> u64 {
        self.app.admission.player_runtime
    }
}

/// `Ok` is tracked, `Faulted` is Faulted, everything else is a refusal without a fault.
fn map(result: Result<Sequence, PlayerError>) -> Submitted<Sequence> {
    match result {
        Ok(sequence) => Submitted::Tracked(sequence),
        Err(PlayerError::Faulted) => Submitted::Faulted,
        Err(error) => Submitted::Refused(error.to_string()),
    }
}

/// A render report's Stops: each submitted one tracked, an unsent one refused (owed by the
/// adapter); a Stop refused by a fault is not reported (the fault retires everything).
fn render_stops(report: &RenderReport) -> Vec<Submitted<Sequence>> {
    let mut stops: Vec<_> = report.stops.submitted.iter().copied().map(Submitted::Tracked).collect();
    if report.stops.owed {
        stops.push(Submitted::Refused("The audio engine could not take the render's Stop yet.".into()));
    }
    stops
}

impl Port<Sequence> for PlayerPort<'_> {
    fn submit(&mut self, submission: Submission) -> Submitted<Sequence> {
        let app = &mut *self.app;
        if let Submission::Start(start) = submission {
            match app.start_preconditions_typed() {
                Ok(()) => {}
                Err(refusal) if refusal.error == Some(PlayerError::Faulted) => return Submitted::Faulted,
                // The first diagnostic the legacy command result keeps.
                Err(refusal) => return Submitted::Refused(refusal.text),
            }
            let (from, end, looped) = match start {
                StartCommand::Play | StartCommand::TogglePlay | StartCommand::HalfSpeed => app.cursor_start(),
                StartCommand::PlayExact(at) => (at, None, app.wanted_loop()),
                StartCommand::PlaySelection => app.selection_start(),
                // Record is never a Play-family submission.
                StartCommand::Record => return Submitted::Refused(NOT_A_START.into()),
            };
            let Some(p) = &app.player else { return Submitted::Refused(NO_PLAYER.into()) };
            return map(submit::play(p, app.engine.session(), from, end, looped));
        }
        let Some(p) = &app.player else { return Submitted::Refused(NO_PLAYER.into()) };
        match submission {
            Submission::Start(_) => Submitted::Refused(NOT_A_START.into()),
            Submission::Record(RecordStart { from, count_in, .. }) => {
                // As `begin_pass` and `plan_recording` submit it: no end; a stopped start loops the
                // range Play loops (none without Cycle), a punch none.
                let looped = from.and(app.wanted_loop());
                let midi_only = app.take_plan.as_ref().is_some_and(|plan| plan.takes.is_empty()) && p.midi_recording_prepared();
                match submit::record(p, app.recorder.as_ref(), midi_only, from, None, looped, count_in) {
                    Some(result) => map(result),
                    None => Submitted::Refused(PlayerError::NoPreparedRecording.to_string()),
                }
            }
            Submission::RecordOff => map(submit::record_off(p)),
            Submission::Stop => map(submit::stop(p)),
            Submission::Locate(at) => {
                super::transport::prime_disk(app.engine.session(), at);
                map(submit::locate(p, at))
            }
            Submission::Release => map(submit::release(p)),
            Submission::SetLoop => map(submit::set_loop(p, app.wanted_loop())),
            // The render starts through its own orchestration until it is a phase (S2e).
            Submission::RenderPlay => Submitted::Refused("The real-time render is started by its own command.".into()),
        }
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
            Effect::SetRetained(at) => app.midi_transport.retained = at,
            Effect::MarkLoopSeen => app.loop_seen = app.wanted_loop(),
            Effect::FaultRuntime => {
                if let Some(p) = &app.player {
                    p.fault_runtime();
                }
            }
            Effect::CancelRender(_) => {
                if let Some(report) = app.cancel_realtime() {
                    let stops = render_stops(&report);
                    self.render_result = Some(report);
                    return stops;
                }
            }
            Effect::TrackRenderObligations => {
                if let Some(report) = app.player.as_ref().map(transit_playback::Player::realtime_render_poll) {
                    let stops = render_stops(&report);
                    self.render_result = Some(report);
                    return stops;
                }
            }
            Effect::ReturnToZero => {
                // Nested inside the Park completion, as today's second Stop runs it.
                let _ = app.run("transport.rtz", serde_json::json!({}));
            }
            Effect::LogAdopted => log::info!("transport: playback observed with nothing tracked; adopted as Playing"),
            // Left to the activation's host wiring and later slices, listed in the note: the
            // display (Message, Outcome: S2f), the Resume check's scheduling at H4, the MIDI
            // ingress (CancelOffers, SetRecovering), the render's own disposal and Reset
            // continuation (S2e), the loop kept during a pass (no action), the retirement's host
            // part. Group, held, deferred and fault effects never reach the port.
            _ => {}
        }
        Vec::new()
    }

    fn finish_pass(&mut self, _faulted: bool) -> Option<Submitted<Sequence>> {
        // `finish_recording`'s own order: the capture's end, its record-off, the take's placement.
        let app = &mut *self.app;
        app.end_pass_capture();
        let record_off = app.player.as_ref().map(|p| map(submit::record_off(p)));
        app.place_pass();
        record_off
    }

    fn record_refused(&mut self, _start: RecordStart) {
        // The prepared pass is released without a record-off (its start was never submitted).
        self.app.end_pass_capture();
        self.app.place_pass();
    }

    fn admit_held(&mut self, held: Held) {
        let request = match held.start {
            StartCommand::Play => TransportRequest::Play,
            StartCommand::PlayExact(at) => TransportRequest::PlayExact(at),
            StartCommand::PlaySelection => TransportRequest::PlaySelection,
            StartCommand::TogglePlay => TransportRequest::TogglePlay,
            StartCommand::Record => TransportRequest::Record,
            StartCommand::HalfSpeed => TransportRequest::HalfSpeed,
        };
        // A nested admission of the held start, inside the transition that released it.
        self.app.engine.transport_requests.push(request);
        let _ = self.app.admit(super::Cause::Commands);
    }
}

#[cfg(test)]
#[path = "player_port_ingress_tests.rs"]
mod player_port_ingress_tests;
#[cfg(test)]
#[path = "player_port_tests.rs"]
mod player_port_tests;
