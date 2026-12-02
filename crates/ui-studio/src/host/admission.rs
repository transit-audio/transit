//! The admission boundary (ADR 0062 section 7, slice S2c): every transport change reaches the
//! host through [`StudioApp::admit`], inside the change and before its caller's next guard, in one
//! order: supersede (the reset generation moves here), classify the Player's receipts, refresh
//! playing and position, run the effects the receipts queued, then apply the requests in order. The requests keep today's meanings. Also the
//! reset generation that the readers which looked for a queued `ResetSession` read instead.

use super::transport::prime_disk;
use super::*;
use lifecycle::Disposition;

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
}

/// What the host keeps across admissions (ADR 0062 section 7).
#[derive(Default)]
pub(crate) struct Admission {
    /// Counts the session replacements applied: each `ResetSession` increments it once.
    pub(crate) reset_generation: u64,
    /// The generation the plug-in editors' edits were last drained in: the first successful drain
    /// after a reset drops what the old document's editors still report.
    pub(crate) editor_generation: u64,
    /// The generation `copied` was made in.
    pub(crate) copied_generation: u64,
    /// The generation the pass under way was planned in: a pass of an older generation belongs to
    /// a replaced document.
    pub(crate) pass_generation: u64,
    /// A reset whose Stop could not be submitted yet: the replacement session is not published
    /// until a Stop is submitted or the old Player is retired.
    pub(crate) reset_preparation_pending: bool,
    /// The runtime number of the current Player: advanced at each actual retirement of a Player
    /// (a replacement's old Player dropped, shutdown), so what was drained from a retired Player is
    /// recognized as stale wherever it is delivered (ADR 0062 section 4, the ledger contract).
    pub(crate) player_runtime: u64,
    /// The Player error the last session publication refused with (`sync_player_session`), kept
    /// so a start refused by its preconditions keeps the error's fault classification. Read only
    /// by `start_preconditions_typed`.
    pub(crate) publication_error: Option<transit_playback::PlayerError>,
    /// While `start_preconditions_typed` runs: the first refusal text noted for the command (what
    /// the legacy command result keeps), whatever the status line shows afterward.
    pub(crate) noted_during: Option<Option<String>>,
    /// An admission is running: one a transition makes (a second Stop's Return to Zero) leaves its
    /// requests to it, applied inside that transition without draining again.
    active: bool,
    /// What the admission's requests did so far (section 7, results): a request reached the
    /// transport (the Player, or the simulated transport without one), waits deferred, or was
    /// refused with this text (the first refusal).
    submitted: bool,
    deferred: bool,
    refusal: Option<String>,
    /// A started real-time render's reply.
    render_reply: Option<serde_json::Value>,
}

impl Admission {
    /// A request reached the transport.
    pub(crate) fn note_submitted(&mut self) {
        self.submitted = true;
    }

    /// A request was refused with `text` (also on the status line, as before). The first refusal
    /// is the command's.
    pub(crate) fn note_refused(&mut self, text: &str) {
        self.refusal.get_or_insert_with(|| text.to_owned());
        if let Some(first @ None) = &mut self.noted_during {
            *first = Some(text.to_owned());
        }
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
    fn take_accounting(&mut self) -> (bool, bool, Option<String>) {
        (std::mem::take(&mut self.submitted), std::mem::take(&mut self.deferred), self.refusal.take())
    }

    /// Adds what other requests did (a refusal already noted stays the first).
    fn add(&mut self, (submitted, deferred, refusal): (bool, bool, Option<String>)) {
        self.submitted |= submitted;
        self.deferred |= deferred;
        if let Some(text) = refusal {
            self.note_refused(&text);
        }
    }

    /// The command's result from its requests: `Err` if any was refused (the requests before it
    /// stay applied), else `Deferred` if any waits, else `Submitted` if any reached the transport,
    /// else `NoEffect`.
    fn result(&mut self) -> Result<Disposition, String> {
        Self::outcome(self.take_accounting())
    }

    /// The result of what requests did: (submitted, deferred, first refusal).
    fn outcome((submitted, deferred, refusal): (bool, bool, Option<String>)) -> Result<Disposition, String> {
        match refusal {
            Some(text) => Err(text),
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
            // A cause a transition makes (a second Stop's Return to Zero, the Player replaced while
            // a reset publishes its session) is applied inside the running admission, without
            // draining again; what it did also counts for the running one.
            let outer = self.admission.take_accounting();
            self.supersede(&cause);
            self.apply_cause(cause);
            let inner = self.admission.take_accounting();
            let nested = Admission::outcome(inner.clone());
            self.admission.add(outer);
            self.admission.add(inner);
            return nested;
        }
        self.admission.active = true;
        self.supersede(&cause);
        // 2. Classify the receipts and frontiers; what they release is queued, not run.
        let released = self.drain_receipts();
        // 3. Refresh playing and position from the Player.
        let ended = self.refresh_playback();
        // 4. Run the queued effects with the refreshed observation: a completed Stop parks at the
        // refreshed position, a playback that ended by itself completes as the step's readback
        // completes it, and a record start that failed at the end of its count-in is collected
        // (the legacy start-failure signal; the ticket's stage drives this from S2d).
        self.run_released(released, self.engine.transport.playing);
        if ended && !released.stopped && self.player_requests.stop.is_none() {
            self.complete_stop();
        }
        self.collect_start_failure();
        // 5. Apply. What the drain released above is not the command's.
        let _ = self.admission.take_accounting();
        self.apply_cause(cause);
        self.admission.active = false;
        self.admission.result()
    }

    /// Admission step 1: a Reset, Stop or Pause disables a pending Resume restart and discards
    /// the commands it deferred before any receipt can release them; each `ResetSession`
    /// increments the reset generation.
    fn supersede(&mut self, cause: &Cause) {
        let resets = self.engine.transport_requests.iter().filter(|r| matches!(r, TransportRequest::ResetSession)).count();
        self.admission.reset_generation += resets as u64;
        let reset = resets > 0;
        let stop = matches!(cause, Cause::Stop)
            || self.engine.transport_requests.iter().any(|r| matches!(r, TransportRequest::Stop | TransportRequest::Pause));
        if reset || stop {
            self.midi_transport.take_locate = None;
            self.midi_transport.deferred.clear();
        }
        // A Record while a take-safe locate waits to resume: the resume is disabled and its
        // deferred commands discarded, and the Record is consumed here, never started.
        if self.midi_transport.take_locate.is_some()
            && let Some(at) = self.engine.transport_requests.iter().position(|r| *r == TransportRequest::Record)
        {
            self.engine.transport_requests.remove(at);
            self.midi_transport.take_locate = None;
            self.midi_transport.deferred.clear();
            self.midi_transport.waiting.clear();
        }
    }

    /// Admission step 5 for `cause`. While a take-safe locate waits to resume the pass, commands
    /// wait for it, as before.
    fn apply_cause(&mut self, cause: Cause) {
        match cause {
            Cause::Commands if self.midi_transport.take_locate.is_some() => {
                let queued = std::mem::take(&mut self.engine.transport_requests);
                self.admission.deferred |= !queued.is_empty();
                self.midi_transport.deferred.extend(queued);
            }
            Cause::Commands => self.apply_queued_requests(),
            Cause::Stop => self.stop_play(),
            // A running real-time render owns the transport (Tn).
            Cause::Locate(_) if self.finish.realtime.running.is_some() => {
                self.status = crate::finish::REALTIME_REFUSED_TRANSPORT.into();
                self.admission.note_refused(crate::finish::REALTIME_REFUSED_TRANSPORT);
            }
            Cause::Locate(at) if self.midi_transport.take_locate.is_some() => {
                self.midi_transport.deferred.push(TransportRequest::Locate(at));
                self.admission.deferred = true;
            }
            Cause::Locate(at) => {
                self.apply_locate(at, true);
            }
            Cause::RenderStart(p) => match self.start_realtime(&p) {
                Ok(reply) => {
                    self.admission.render_reply = Some(reply);
                    self.admission.note_submitted();
                }
                Err(why) => self.admission.note_refused(&why),
            },
            Cause::RenderCancel => {
                // The cancel's Stops and result are tracked once the render is a phase (S2e).
                let _ = self.cancel_realtime();
                self.admission.note_submitted();
            }
            Cause::Install(player) => self.player = Some(*player),
            Cause::ReplaceRequested => {
                if self.record_engaged() {
                    self.admission.note_refused(crate::audio_devices::REFUSED_RECORDING);
                }
            }
            Cause::OldPlayerRetired => {
                self.admission.player_runtime = self.admission.player_runtime.wrapping_add(1);
                self.player_requests.reset();
                // Nothing of the old Player's reset is left to submit.
                self.admission.reset_preparation_pending = false;
            }
            Cause::Shutdown => {
                self.close_input();
                self.player = None;
                self.admission.player_runtime = self.admission.player_runtime.wrapping_add(1);
            }
        }
    }

    /// The reply of the real-time render the last [`Cause::RenderStart`] started.
    pub(crate) fn take_render_reply(&mut self) -> serde_json::Value {
        self.admission.render_reply.take().unwrap_or_default()
    }

    /// A Locate to `at`: during a pass of the current reset generation a take-safe locate (the pass is finalized and resumed at
    /// `at`; true, and the rest of the command waits for it), otherwise the cursor, the retained
    /// position and a running playhead move. A `click` (ruler or empty space, B14) while a start
    /// is pending sends the Player no Locate: the start is not moved.
    fn apply_locate(&mut self, at: Samples, click: bool) -> bool {
        self.midi_transport.retained = at;
        // Only a pass of the current document is resumed: one a session replacement has since
        // ended belongs to the replaced document (D3).
        if self.recording_active() && self.admission.pass_generation == self.admission.reset_generation {
            self.midi_transport.take_locate = Some(at);
            self.stop_play_for(lifecycle::StopReason::Locate);
            return true;
        }
        // Adapted: a locate command (Return to Zero, `transport.locate`) also moves the cursor.
        self.set_cursor(at, None);
        if !(click && self.player_requests.play.is_some()) {
            self.locate_playing(at);
        }
        self.engine.transport.position = at;
        false
    }

    /// A frame begins outside every admission: one a panic left unfinished (`guarded` catches
    /// it) must not hold back the next frame's admissions.
    pub(crate) fn admission_frame_boundary(&mut self) {
        self.admission.active = false;
    }

    /// Admission step 3: playing and position from the Player, published. True when the
    /// playback ended by itself since the last publication.
    fn refresh_playback(&mut self) -> bool {
        let Some(p) = &self.player else { return false };
        let playing = p.is_playing();
        let ended = self.engine.transport.playing && !playing;
        if ended {
            p.set_speed(1.0);
        }
        self.engine.transport.playing = playing;
        self.engine.transport.position = p.position();
        ended
    }

    /// A record start that failed at the end of its count-in: nothing is recording, so the take
    /// and the recorder arm are released, and the reason is said.
    pub(crate) fn collect_start_failure(&mut self) {
        if let Some(failure) = self.player.as_ref().and_then(Player::take_start_failure)
            && self.recording_active()
        {
            self.finish_recording();
            self.status = super::start_failure_text(failure);
        }
    }

    /// Apply the queued transport requests in order, each seeing the effects of those before it.
    pub(crate) fn apply_queued_requests(&mut self) {
        let mut reqs: std::collections::VecDeque<TransportRequest> = std::mem::take(&mut self.engine.transport_requests).into();
        while let Some(r) = reqs.pop_front() {
            match r {
                TransportRequest::ResetSession => {
                    self.midi_transport.retained = 0;
                    self.midi_transport.take_locate = None;
                    self.midi_transport.deferred.clear();
                    self.restore_pending = true;
                    self.admission.reset_preparation_pending = self.player.is_some();
                    if let Some(p) = &self.player {
                        let tracked = self.player_requests.stop.is_some();
                        self.player_requests.meta.stop_required(lifecycle::StopReason::Reset, tracked);
                        // Normal speed is stored before Stop is sent, as `stop_play` does.
                        match self.player_requests.result(&mut self.status, super::submit::stop(p)) {
                            Some(sequence) => {
                                self.player_requests.stop = Some(sequence);
                                self.admission.reset_preparation_pending = false;
                                self.admission.note_submitted();
                            }
                            // The session stays replaced; the command answers the refusal.
                            None => self.admission.note_refused(&self.status),
                        }
                        match self.player_requests.result(&mut self.status, super::submit::record_off(p)) {
                            Some(sequence) => {
                                self.player_requests.recording = Some(sequence);
                                self.player_requests.meta.record_off = Some(sequence);
                                self.admission.note_submitted();
                            }
                            None => self.admission.note_refused(&self.status),
                        }
                    }
                    self.sim = None;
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
                    // The Player's last snapshot is keyed by the old document's track ids, which
                    // the new document reuses: fed on, it lit an idle strip's clip latch (#326).
                    self.meter_snapshot = transit_playback::MeterSnapshot::default();
                    // The cursor is per-session view state.
                    self.ui.cursor = 0;
                    self.ui.cursor_track = None;
                    self.ui.focus_track = None;
                    self.mixer.gesture = None;
                    self.auto.gesture = None;
                    self.auto.selection.clear();
                    self.engine.transport.position = self.cursor();
                    prime_disk(self.engine.session(), self.engine.transport.position);
                    if self.sync_player_session()
                        && let Some(p) = &self.player
                    {
                        match self.player_requests.result(&mut self.status, super::submit::locate(p, self.engine.transport.position)) {
                            Some(sequence) => {
                                self.player_requests.locate = Some(sequence);
                                self.admission.note_submitted();
                            }
                            None => self.admission.note_refused(&self.status),
                        }
                    }
                }
                TransportRequest::Play => {
                    if self.count_in_state().is_some() {
                        // Play during a record count-in cancels it: no half-armed take.
                        self.stop_play();
                    } else if !self.is_playing() && self.player_requests.play.is_none() {
                        self.play_from_cursor();
                    }
                }
                TransportRequest::PlayExact(at) => {
                    self.midi_transport.retained = at;
                    self.start_play(at, None, self.wanted_loop());
                }
                TransportRequest::Stop => {
                    // Stop during a count-in only cancels it; the cursor stays where it was.
                    let was_stopped = !self.is_playing()
                        && !self.engine.transport.recording
                        && self.count_in_state().is_none()
                        && self.player_requests.play.is_none()
                        && self.sim_count_in.is_none();
                    self.stop_play();
                    if was_stopped {
                        // First Stop keeps the play-start cursor and finishes the take. A second
                        // Stop locates through the engine, without adding an undo step. Handle
                        // that locate before any later queued Play/Record request.
                        let _ = self.run("transport.rtz", json!({}));
                        for request in std::mem::take(&mut self.engine.transport_requests).into_iter().rev() {
                            reqs.push_front(request);
                        }
                    }
                }
                TransportRequest::Pause => self.stop_play(),
                TransportRequest::TogglePlay => {
                    if self.is_playing() || self.player_requests.play.is_some() || self.count_in_state().is_some() {
                        self.stop_play();
                    } else {
                        self.play_from_cursor();
                    }
                }
                TransportRequest::Record => {
                    if self.recording_active() {
                        self.stop_play();
                    } else {
                        self.start_recording();
                    }
                }
                TransportRequest::Locate(at) => {
                    if self.apply_locate(at, false) {
                        // The rest of the command waits for the resumed pass.
                        self.admission.deferred |= !reqs.is_empty();
                        self.midi_transport.deferred.extend(reqs);
                        break;
                    }
                }
                TransportRequest::PlaySelection => {
                    if self.count_in_state().is_some() {
                        // Like Play: a count-in is cancelled, never turned into an unarmed play.
                        self.stop_play();
                    } else {
                        let (from, end, looped) = self.selection_start();
                        self.start_play(from, end, looped);
                    }
                }
                TransportRequest::HalfSpeed => {
                    if self.count_in_state().is_some() {
                        self.stop_play();
                    } else if self.recording_active() {
                        // Recording runs at normal speed only (#522): the speed stays as it is.
                        self.status = super::recording::HALF_SPEED_WHILE_RECORDING.into();
                        self.admission.note_refused(super::recording::HALF_SPEED_WHILE_RECORDING);
                    } else {
                        if let Some(p) = &self.player {
                            p.set_speed(0.5);
                        }
                        self.play_from_cursor();
                    }
                }
                TransportRequest::Scrub(at) => self.engine.transport.position = at,
                TransportRequest::AllNotesOff => {
                    self.live_clear();
                    if let Some(p) = &self.player {
                        if let Some(sequence) = self.player_requests.result(&mut self.status, super::submit::release(p)) {
                            self.player_requests.release = Some(sequence);
                            self.status = "All MIDI notes off pending".into();
                            self.admission.note_submitted();
                        } else {
                            self.admission.note_refused(&self.status);
                        }
                    } else {
                        self.status = "All MIDI notes off".into();
                        self.admission.note_submitted();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "admission_tests.rs"]
mod admission_tests;
