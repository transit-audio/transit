use super::*;

/// A start refused by its preconditions: the text the legacy command result keeps, and the Player
/// error a session publication refused with (its fault classification).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreconditionRefusal {
    pub(crate) text: String,
    pub(crate) error: Option<transit_playback::PlayerError>,
}

impl StudioApp {
    pub(crate) fn midi_stop_pending(&self) -> bool {
        self.player_requests.stop.is_some()
    }
    pub(crate) fn midi_locate_pending(&self, at: Samples) -> bool {
        self.midi_transport.take_locate == Some(at) || (self.player_requests.locate.is_some() && self.midi_transport.retained == at)
    }
    pub(crate) fn start_play(&mut self, from: Samples, end: Option<Samples>, looped: Option<Range>) {
        if !self.start_preconditions() {
            return;
        }
        if let Some(p) = &self.player {
            // Disk-backed clips under the playhead are read before the transport moves (ADR 0035).
            let Some(sequence) = self.player_requests.result(&mut self.status, super::submit::play(p, self.engine.session(), from, end, looped))
            else {
                self.admission.note_refused(&self.status);
                return;
            };
            self.player_requests.play = Some(sequence);
            self.player_requests.meta.play_start = Some((sequence, from));
            self.status = "Play pending".into();
        } else {
            self.sim = Some((from, end, looped));
            self.engine.transport.playing = true;
            self.engine.transport.position = from;
        }
        self.admission.note_submitted();
    }

    /// What every start needs before it is submitted (moved unchanged from `start_play`): the clip
    /// latches cleared, then refused during a device reopen, or while the audio side has not taken
    /// the current session; each refusal with today's text and the command's refusal note. True
    /// when the start may be submitted. Callers: `start_play`.
    pub(crate) fn start_preconditions(&mut self) -> bool {
        self.clear_clip_latches();
        if self.refuse_for_reopen() {
            self.admission.note_refused(&self.status);
            return false;
        }
        if !self.sync_player_session() {
            self.refuse_while_updating();
            return false;
        }
        true
    }

    /// [`StudioApp::start_preconditions`] with the refusal typed: its text is the first refusal the
    /// preconditions noted for the command, exactly what the legacy command result keeps (for
    /// example "Low Latency: ...", a publication's error, a failed reopen's text), not whatever the
    /// status line shows last (the still-updating sentence can overwrite it there); `error` is the
    /// Player error a session publication refused with, its fault classification kept. Callers: the
    /// lifecycle's Player port.
    pub(crate) fn start_preconditions_typed(&mut self) -> Result<(), PreconditionRefusal> {
        self.admission.publication_error = None;
        self.admission.noted_during = Some(None);
        let ok = self.start_preconditions();
        let noted = self.admission.noted_during.take().flatten();
        let error = self.admission.publication_error.take();
        if ok { Ok(()) } else { Err(PreconditionRefusal { text: noted.unwrap_or_else(|| self.status.clone()), error }) }
    }

    /// A start refused because the audio side has not taken the current session yet (a reset
    /// still preparing, a reopen pending): said, and the command's refusal.
    pub(crate) fn refuse_while_updating(&mut self) {
        self.status = super::plugin_state::STILL_UPDATING.into();
        self.admission.note_refused(super::plugin_state::STILL_UPDATING);
    }

    pub(crate) fn stop_play(&mut self) {
        self.stop_play_for(lifecycle::StopReason::User);
    }

    /// [`StudioApp::stop_play`], keeping why the Stop was required for the transport phase.
    pub(super) fn stop_play_for(&mut self, reason: lifecycle::StopReason) {
        self.live_clear();
        if let Some(p) = &self.player {
            let tracked = self.player_requests.stop.is_some();
            self.player_requests.meta.stop_required(reason, tracked);
            // Half-speed is a separate command. Stop must not leave that rate for the next Play.
            let stopped = self.player_requests.result(&mut self.status, super::submit::stop(p));
            if let Some(sequence) = stopped {
                // A Stop is submitted: a reset waiting for one may publish its session.
                self.admission.reset_preparation_pending = false;
                self.admission.note_submitted();
                self.player_requests.stop = Some(sequence);
                self.player_requests.play = None;
                self.player_requests.recording = None;
                self.status = "Stop pending".into();
            } else {
                self.admission.note_refused(&self.status);
            }
            // Test only: what runs between the Stop's submission and the pass's finalization.
            #[cfg(test)]
            if let Some(hook) = self.test_before_finish.take() {
                hook(self);
            }
            if self.finalizing() {
                self.finish_recording();
            }
            return;
        }
        self.admission.note_submitted();
        self.complete_stop();
    }

    pub(super) fn complete_stop(&mut self) {
        self.midi_transport.retained = self.engine.transport.position;
        if self.finalizing() {
            self.finish_recording();
        }
        self.sim = None;
        self.sim_count_in = None;
        self.count_in_plan = None;
        if self.status == "Count-in" || self.status == "Record pending" {
            self.status.clear();
        }
        self.engine.transport.playing = false;
        self.engine.transport.recording = false;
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

    /// Move a running playhead (a click on the ruler or the timeline while playing).
    pub(crate) fn locate_playing(&mut self, at: Samples) {
        if !self.is_playing() {
            return;
        }
        prime_disk(self.engine.session(), at);
        if let Some(p) = &self.player {
            match self.player_requests.result(&mut self.status, super::submit::locate(p, at)) {
                Some(sequence) => {
                    self.player_requests.locate = Some(sequence);
                    self.admission.note_submitted();
                }
                None => self.admission.note_refused(&self.status),
            }
        }
        if let Some(sim) = &mut self.sim {
            sim.0 = at;
            self.admission.note_submitted();
        }
        if self.player.is_none() {
            self.engine.transport.position = at;
        }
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
    /// player at once, like Ableton: the playhead is not moved. Inside the new range it wraps at
    /// the range end; before it, it plays on and wraps on reaching the end; off, it plays through.
    /// The same range Play loops (`play_from_cursor`), so Stop and Play changes nothing.
    ///
    /// Not while a take records: its laps are cut by the loop it started with (`take_cycle`), so
    /// the player keeps that loop until Stop, and a change made meanwhile lands when the take ends
    /// if the transport is still running.
    fn retarget_loop(&mut self) {
        let want = self.wanted_loop();
        if want == self.loop_seen || self.record_engaged() {
            return;
        }
        self.loop_seen = want;
        if !self.is_playing() && self.player_requests.play.is_none() {
            return;
        }
        if let Some(p) = &self.player {
            let _ = self.player_requests.result(&mut self.status, super::submit::set_loop(p, want));
        } else if let Some(sim) = &mut self.sim {
            sim.2 = want;
        }
    }

    pub(crate) fn handle_transport(&mut self, dt: f32) {
        if let Some(at) = self.midi_transport.take_locate {
            if self.player_requests.stop.is_some() || self.player_requests.recording.is_some() || self.recording_active() {
                return;
            }
            self.midi_transport.take_locate = None;
            self.midi_transport.retained = at;
            self.set_cursor(at, None);
            self.engine.transport.position = at;
            self.midi_transport.resume_record_at = Some(at);
            self.start_recording();
            self.midi_transport.resume_record_at = None;
            let mut later = std::mem::take(&mut self.midi_transport.deferred);
            later.append(&mut self.engine.transport_requests);
            self.engine.transport_requests = later;
        }
        self.push_metronome_level();
        self.push_monitor();
        // The count-in is over (or was cancelled): the status line says what happens next.
        self.collect_start_failure();
        if self.status == "Count-in" && self.count_in_state().is_none() && self.sim_count_in.is_none() {
            self.status = if self.recording_active() { "Recording".into() } else { String::new() };
        }
        // Requests queued outside an entry (a resumed pass releases the ones it deferred) are
        // admitted here.
        let _ = self.admit(super::Cause::Commands);
        self.retarget_loop();
        // Read back the position.
        if let Some(p) = &self.player {
            let playing = p.is_playing();
            let ended = self.engine.transport.playing && !playing;
            if ended {
                p.set_speed(1.0);
            }
            self.engine.transport.playing = playing;
            self.engine.transport.position = p.position();
            crate::debug_log::track_run_counts(&mut self.run_counts, p, playing);
            crate::debug_log::track_midi_outputs(&mut self.midi_out_connected, p);
            let now = self.last_frame.unwrap_or_default();
            // While a stop is pending (a new document's first step) the Player may still run the
            // old plan, whose meters are keyed by the old document's track ids.
            if now - self.last_meter_poll >= 1.0 / 20.0 && self.player_requests.stop.is_none() {
                self.player_requests.result(&mut self.status, p.copy_meters(&mut self.meter_snapshot));
                self.last_meter_poll = now;
            }
            let snap = &self.meter_snapshot;
            for (id, m) in &snap.tracks {
                let d = self.meters.entry(*id).or_default();
                feed_meter(d, m.peak, m.gain_reduction_db, dt);
                d.rms = m.rms;
                if m.plugin_failures.count != d.plugin_failures {
                    d.plugin_failures = m.plugin_failures.count;
                    if let Some(msg) = failed_plugin_status(self.engine.session(), *id, m.plugin_failures.last) {
                        self.status = msg;
                    }
                }
                if m.plugin_failures.errors != d.plugin_errors {
                    d.plugin_errors = m.plugin_failures.errors;
                    if let Some(msg) = plugin_error_status(self.engine.session(), *id, m.plugin_failures.error_slot) {
                        self.status = msg;
                    }
                }
            }
            let main = snap.main.peak;
            feed_meter(&mut self.main_meter, main, 0.0, dt);
            self.main_meter.rms = snap.main.rms;
            if ended && self.player_requests.stop.is_none() {
                self.complete_stop();
            }
        } else if let Some((left, play)) = &mut self.sim_count_in {
            *left -= (f64::from(dt) * self.engine.session().sample_rate.as_f64()) as i64;
            if *left <= 0 {
                let (from, end, looped) = *play;
                self.sim_count_in = None;
                self.start_play(from, end, looped);
            }
        } else if let Some((pos, end, looped)) = &mut self.sim {
            let sr = self.engine.session().sample_rate.as_f64();
            *pos += (f64::from(dt) * sr) as i64;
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
        if !self.meters_live() {
            for d in self.meters.values_mut() {
                feed_meter(d, [0.0, 0.0], 0.0, dt);
            }
            feed_meter(&mut self.main_meter, [0.0, 0.0], 0.0, dt);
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
