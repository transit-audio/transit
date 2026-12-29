use super::*;
use lifecycle::{AfterStop, Event, TransportPhase};

/// A start refused by its preconditions: the text the command's result answers, and the Player
/// error a session publication refused with (its fault classification).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreconditionRefusal {
    pub(crate) text: String,
    pub(crate) error: Option<transit_playback::PlayerError>,
}

impl StudioApp {
    /// A Stop is pending (MIDI buttons received meanwhile wait in their queue, as before).
    pub(crate) fn midi_stop_pending(&self) -> bool {
        matches!(self.lifecycle.phase, TransportPhase::StopPending { .. })
    }

    /// A start from `from`: with a Player, the lifecycle's PlayExact (tracked from submission;
    /// only an open-ended start is one); the simulated transport's (no Player; tables B) here.
    pub(crate) fn start_play(&mut self, from: Samples, end: Option<Samples>, looped: Option<Range>) {
        if self.player.is_some() {
            if end.is_none() {
                let applied = self.lifecycle_admit(Event::PlayExact(from), Some(TransportRequest::PlayExact(from)));
                self.account(&applied, None);
            } else {
                log::warn!("transport: a bounded start outside a command was ignored");
            }
            return;
        }
        let _ = self.start_sim(from, end, looped);
    }

    /// The simulated transport's start (no Player; tables B): true when it started, false when a
    /// start precondition refused it.
    pub(super) fn start_sim(&mut self, from: Samples, end: Option<Samples>, looped: Option<Range>) -> bool {
        if !self.start_preconditions() {
            return false;
        }
        self.sim = Some((from, end, looped));
        self.engine.transport.playing = true;
        self.engine.transport.position = from;
        self.admission.note_submitted();
        true
    }

    /// What every start needs before it is submitted: the clip latches cleared, then refused
    /// during a device reopen, or while the audio side has not taken the current session; each
    /// refusal with today's text. True when the start may be submitted. Callers: the simulated
    /// start and the Player port (through [`StudioApp::start_preconditions_typed`]).
    pub(crate) fn start_preconditions(&mut self) -> bool {
        self.clear_clip_latches();
        if self.refuse_for_reopen() {
            self.admission.note_publication_refused(&self.status.last_text());
            return false;
        }
        if !self.sync_player_session() {
            self.refuse_while_updating();
            return false;
        }
        true
    }

    /// [`StudioApp::start_preconditions`] with the refusal typed, the Player port's: its text is
    /// the first refusal the preconditions noted (for example "Low Latency: ...", a publication's
    /// error, a failed reopen's text), which the status line now shows too (the still-updating
    /// sentence no longer overwrites a cause noted first); `error` is the Player error a session publication refused
    /// with, its fault classification kept. The port owns these refusals: they are not also
    /// counted for the command here (the lifecycle answers them).
    pub(crate) fn start_preconditions_typed(&mut self) -> Result<(), PreconditionRefusal> {
        self.admission.publication_error = None;
        self.admission.noted_during = Some(None);
        let owned = std::mem::replace(&mut self.admission.port_owned, true);
        let ok = self.start_preconditions();
        self.admission.port_owned = owned;
        let noted = self.admission.noted_during.take().flatten();
        let error = self.admission.publication_error.take();
        if ok { Ok(()) } else { Err(PreconditionRefusal { text: noted.unwrap_or_else(|| self.status.last_text()), error }) }
    }

    /// The record start's preconditions, typed as the start's: refused during a device reopen, or
    /// while the audio side has not taken the current session (the clip latches are not a Record's).
    pub(crate) fn record_preconditions_typed(&mut self) -> Result<(), PreconditionRefusal> {
        self.admission.publication_error = None;
        self.admission.noted_during = Some(None);
        let owned = std::mem::replace(&mut self.admission.port_owned, true);
        let ok = if self.refuse_for_reopen() {
            self.admission.note_publication_refused(&self.status.last_text());
            false
        } else if !self.sync_player_session() {
            self.refuse_while_updating();
            false
        } else {
            true
        };
        self.admission.port_owned = owned;
        let noted = self.admission.noted_during.take().flatten();
        let error = self.admission.publication_error.take();
        if ok { Ok(()) } else { Err(PreconditionRefusal { text: noted.unwrap_or_else(|| self.status.last_text()), error }) }
    }

    /// A start refused because the audio side has not taken the current session yet (a reset
    /// still preparing, a reopen pending): said, and the command's refusal. When the cause was a
    /// publication the Player refused in this attempt (its Low Latency or Monitor Armed Tracks
    /// setting, the session itself), the status line keeps saying that cause: the user pressed
    /// Play and it did not start, and is told why (ADR 0066 section 5 as amended, D8).
    pub(crate) fn refuse_while_updating(&mut self) {
        if self.admission.noted_cause().is_none() {
            self.status.set(super::plugin_state::STILL_UPDATING);
        }
        self.admission.note_publication_refused(super::plugin_state::STILL_UPDATING);
    }

    /// Stop: with a Player, the host-required Stop through the lifecycle (the Pause row: the
    /// cursor stays); without one, the simulated transport stops at once.
    pub(crate) fn stop_play(&mut self) {
        self.live_clear();
        if self.player.is_some() {
            let applied = self.lifecycle_admit(Event::Pause, None);
            self.account(&applied, None);
            return;
        }
        self.admission.note_submitted();
        self.complete_stop();
    }

    /// The simulated transport stopped: the take finished, the cursor kept (Ableton).
    pub(super) fn complete_stop(&mut self) {
        self.retain(self.engine.transport.position);
        if self.finalizing() {
            self.finish_recording();
        }
        self.sim = None;
        self.sim_speed = lifecycle::Speed::Normal;
        self.sim_count_in = None;
        self.sim_count_in_plan = None;
        // The fixture count-in's state text goes with it.
        self.show_state();
        self.engine.transport.playing = false;
        self.engine.transport.recording = false;
        self.auto.playback_stopped();
        // Adapted: the cursor stays where it was (Ableton), so Stop then Play starts the same
        // place again; the stopped position is the cursor.
        self.engine.transport.position = self.cursor();
    }

    /// Adapted from `SoundApp::play_from_selection`: play from the cursor; with Cycle on and a
    /// selection, loop the selection (the engine's loop range is the selection, plan 06 L6).
    pub fn play_from_cursor(&mut self) {
        let (from, end, looped) = self.cursor_start();
        self.start_play(from, end, looped);
    }

    /// Move the simulated transport's running playhead.
    pub(crate) fn locate_playing(&mut self, at: Samples) {
        if self.player.is_some() || !self.is_playing() {
            return;
        }
        prime_disk(self.engine.session(), at);
        if let Some(sim) = &mut self.sim {
            sim.0 = at;
            self.admission.note_submitted();
        }
        self.engine.transport.position = at;
    }

    /// The range Cycle loops, as Play starts it: the cycle range while Cycle is on. A stored range
    /// that starts before the session start (a pre-count zone that has since gone) starts at the
    /// session start, and one that ends at or before it loops nothing (ADR 0052 decision 7); the
    /// stored range itself is never rewritten.
    pub(crate) fn wanted_loop(&self) -> Option<Range> {
        let s = self.engine.session();
        let edit = &s.edit;
        let cycle = edit.cycle_range();
        let cycle = Range { start: crate::at_or_after_start(s, cycle.start), end: cycle.end };
        (edit.loop_playback && !cycle.is_empty()).then_some(cycle)
    }

    /// #81: Cycle going on or off, or the cycle range changing, reaches a running (or starting)
    /// player at once, like Ableton: the playhead is not moved (L1). Not while a take records (its
    /// laps are cut by the loop it started with) or a Stop is pending: the wanted loop is kept and
    /// lands later (D5).
    fn retarget_loop(&mut self) {
        let want = self.wanted_loop();
        if want == self.loop_seen {
            return;
        }
        // ADR 0066 section 4: a tempo edit's retime moved the cycle while playing. The plan that
        // brings the new tempo map carries the loop (with a new loop revision) and the callback
        // takes it at that plan's re-anchor, in the same map as the playhead; no SetLoop is sent,
        // which would reach the callback before or after the plan, in the wrong map until then.
        if let Some(p) = &self.player
            && self.lifecycle.phase == TransportPhase::Playing
            && !p.requested_tempo_is(&self.engine.session().tempo)
            && p.plan_loop(want).is_ok()
        {
            self.loop_seen = want;
            return;
        }
        if self.player.is_some() {
            let applied = self.lifecycle_admit(Event::LoopChanged, None);
            if let Some(text) = applied.first_refusal {
                // The loop's refusal is said, as before; it answers no command.
                self.player_requests.fail(&mut self.status, text);
            }
            return;
        }
        if self.record_engaged() {
            return;
        }
        self.loop_seen = want;
        if let Some(sim) = &mut self.sim {
            sim.2 = want;
        }
    }

    /// H4 and H5 of the step: the Resume check, the click and monitor pushes, the requests
    /// released meanwhile, the loop retarget, then the readback, the natural end and adoption.
    pub(crate) fn handle_transport(&mut self, dt: f32) {
        let outer = std::mem::replace(&mut self.admission.active, self.player.is_some());
        if self.player.is_some() {
            self.resume_check();
        }
        self.push_metronome_level();
        self.push_monitor();
        self.admission.active = outer;
        // Requests queued outside an entry (a resumed pass releases the ones it deferred) are
        // admitted here.
        let _ = self.admit(super::Cause::Commands);
        let outer = std::mem::replace(&mut self.admission.active, self.player.is_some());
        self.retarget_loop();
        self.readback(dt);
        self.lifecycle_fault_boundary();
        self.publish_transport();
        self.admission.active = outer;
        if !self.meters_live() {
            for d in self.meters.values_mut() {
                feed_meter(d, [0.0, 0.0], 0.0, dt);
            }
            feed_meter(&mut self.main_meter, [0.0, 0.0], 0.0, dt);
        }
    }

    /// H4's Resume check (H2): when the Stops the take-safe locate required have retired, none is
    /// owed, its record-off retired, playback has ended and nothing superseded it, the full
    /// Record start at the target.
    fn resume_check(&mut self) {
        let TransportPhase::StopPending { then: AfterStop::Resume(at) } = self.lifecycle.phase else {
            self.admission.resume_check = false;
            return;
        };
        if !std::mem::take(&mut self.admission.resume_check) {
            return;
        }
        let t = self.lifecycle.requests.tracked();
        let fresh = self.observed();
        if !lifecycle::resume_ready(&t, self.lifecycle.requests.owed_since().is_some(), fresh.playing) {
            return;
        }
        // Playback stopped, though the lifecycle goes on to the new pass without being Stopped.
        self.auto.playback_stopped();
        self.retain(at);
        self.set_cursor(at, None);
        self.engine.transport.position = at;
        let (prep, text) = self.prepare_record(Some(at), false);
        self.admission.resume_refusal = text.clone();
        let applied = self.lifecycle_admit(Event::ResumeCheck(prep), None);
        if let Some(text) = text.filter(|_| applied.step.phase == TransportPhase::Stopped) {
            self.status.set(text);
        }
    }

    /// H5: the readback, the natural end (O6), adoption (O7), the meters; the simulated
    /// transport's timers.
    fn readback(&mut self, dt: f32) {
        if self.player.is_some() {
            let ended = self.refresh_playback();
            let playing = self.engine.transport.playing;
            let Some(p) = &self.player else { return };
            crate::debug_log::track_run_counts(&mut self.run_counts, p, playing);
            crate::debug_log::track_midi_outputs(&mut self.midi_out_connected, p);
            let now = self.last_frame.unwrap_or_default();
            // While a Stop is tracked (a new document's first step) the Player may still run the
            // old plan, whose meters are keyed by the old document's track ids.
            if now - self.last_meter_poll >= 1.0 / 20.0 && self.lifecycle.requests.tracked().stops == 0 {
                self.player_requests.result(&mut self.status, p.copy_meters(&mut self.meter_snapshot));
                self.last_meter_poll = now;
            }
            let snap = &self.meter_snapshot;
            let mut taken_out = None;
            for (id, m) in &snap.tracks {
                let d = self.meters.entry(*id).or_default();
                feed_meter(d, m.peak, m.gain_reduction_db, dt);
                d.rms = m.rms;
                d.contained = m.contained;
                if m.plugin_failures.count != d.plugin_failures {
                    d.plugin_failures = m.plugin_failures.count;
                    // The plug-in that silenced the track: the first failed one of its chain when
                    // several failed, else the one the count names.
                    let last = if m.plugin_failures.last_input { transit_mix::ContainedCause::Input } else { transit_mix::ContainedCause::Invalid };
                    taken_out = Some((*id, m.contained.map_or((m.plugin_failures.last, last), |c| (c.slot, c.cause))));
                }
                if m.plugin_failures.errors != d.plugin_errors {
                    d.plugin_errors = m.plugin_failures.errors;
                    if let Some(msg) = plugin_error_status(self.engine.session(), *id, m.plugin_failures.error_slot) {
                        self.status.set(msg);
                    }
                }
            }
            let main = snap.main.peak;
            feed_meter(&mut self.main_meter, main, 0.0, dt);
            self.main_meter.rms = snap.main.rms;
            if let Some((id, (slot, cause))) = taken_out
                && let Some(msg) = self.silenced_status(id, slot, cause)
            {
                self.status.set(msg);
            }
            if ended {
                self.lifecycle_admit(Event::StoppedByItself, None);
            }
            if playing && self.lifecycle.phase == TransportPhase::Stopped {
                self.lifecycle_admit(Event::PlaybackObserved, None);
            }
        } else if let Some(at) = self.midi_transport.sim_resume.take() {
            // The simulated take-safe locate resumes its pass at the target.
            self.retain(at);
            self.set_cursor(at, None);
            self.engine.transport.position = at;
            match self.prepare_pass(true) {
                Ok(takes) => {
                    let (pass, play, count_in) = self.pass_plan(Some(at), false);
                    self.plan_take(takes, pass, play, count_in);
                    self.plan_recording(play, count_in);
                }
                Err((_, text)) => self.status.set(text),
            }
        } else if let Some((left, play)) = &mut self.sim_count_in {
            *left -= (f64::from(dt) * self.engine.session().sample_rate.as_f64()) as i64;
            if *left <= 0 {
                let (from, end, looped) = *play;
                self.sim_count_in = None;
                self.start_play(from, end, looped);
                // The count-in's end: its state text goes, "Recording" as the outcome when the
                // pass records (record section 12).
                let outcome = self.record_engaged().then_some(lifecycle::Outcome::Recording);
                self.status.transition(self.state_text_now(), outcome);
            }
        } else if let Some((pos, end, looped)) = &mut self.sim {
            let sr = self.engine.session().sample_rate.as_f64();
            *pos += (f64::from(dt) * sr * self.sim_speed.rate()) as i64;
            let mut wrapped = 0;
            if let Some(l) = looped
                && *pos >= l.end
            {
                // The simulated transport's own wraps, every one and with its overshoot carried
                // into the loop as the player does: its clock counts them, so a recording's laps
                // never depend on a frame seeing the position go back (#522).
                let len = l.len().max(1);
                wrapped = ((*pos - l.end) / len + 1) * len;
                *pos -= wrapped;
            }
            let stop = end.is_some_and(|e| *pos >= e);
            self.engine.transport.position = *pos;
            self.sim_laps += wrapped;
            if stop {
                self.stop_play();
            }
        }
    }
}

#[cfg(test)]
#[path = "live_cycle_tests.rs"]
mod live_cycle_tests;

/// Prime the disk-backed clips the playhead reaches from `at` (ADR 0035): the transport waits for
/// their rings as it waits for a plan. A clip still late plays silence, counted as a disk underrun.
pub(super) fn prime_disk(s: &transit_model::Session, at: Samples) {
    let late = transit_model::disk::prime_session(s, at);
    if late > 0 {
        log::info!("{late} disk-backed clips were not ready to play from {at}");
    }
}
