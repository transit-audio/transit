//! Applying the queued transport requests in order (ADR 0062 section 7, step 5), and the reset
//! generation that the readers which looked for a queued `ResetSession` read instead.

use super::transport::prime_disk;
use super::*;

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
}

impl StudioApp {
    /// Apply the queued transport requests in order, each seeing the effects of those before it.
    pub(crate) fn apply_queued_requests(&mut self) {
        let mut reqs: std::collections::VecDeque<TransportRequest> = std::mem::take(&mut self.engine.transport_requests).into();
        while let Some(r) = reqs.pop_front() {
            match r {
                TransportRequest::ResetSession => {
                    self.admission.reset_generation += 1;
                    self.midi_transport.retained = 0;
                    self.midi_transport.take_locate = None;
                    self.midi_transport.deferred.clear();
                    self.restore_pending = true;
                    self.admission.reset_preparation_pending = self.player.is_some();
                    if let Some(p) = &self.player {
                        let tracked = self.player_requests.stop.is_some();
                        self.player_requests.meta.stop_required(lifecycle::StopReason::Reset, tracked);
                        // Normal speed is stored before Stop is sent, as `stop_play` does.
                        p.set_speed(1.0);
                        if let Some(sequence) = self.player_requests.result(&mut self.status, p.stop()) {
                            self.player_requests.stop = Some(sequence);
                            self.admission.reset_preparation_pending = false;
                        }
                        if let Some(sequence) = self.player_requests.result(&mut self.status, p.set_recording(false)) {
                            self.player_requests.recording = Some(sequence);
                            self.player_requests.meta.record_off = Some(sequence);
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
                        && let Some(sequence) = self.player_requests.result(&mut self.status, p.locate(self.engine.transport.position))
                    {
                        self.player_requests.locate = Some(sequence);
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
                    self.midi_transport.retained = at;
                    if self.recording_active() {
                        self.midi_transport.take_locate = Some(at);
                        self.stop_play_for(lifecycle::StopReason::Locate);
                        self.midi_transport.deferred.extend(reqs);
                        break;
                    }
                    // Adapted: a locate command (Return to Zero, `transport.locate`) also moves the cursor.
                    self.set_cursor(at, None);
                    self.locate_playing(at);
                    self.engine.transport.position = at;
                }
                TransportRequest::PlaySelection => {
                    if self.count_in_state().is_some() {
                        // Like Play: a count-in is cancelled, never turned into an unarmed play.
                        self.stop_play();
                    } else {
                        // The stored selection read from the session start (ADR 0052 decision 7).
                        let sel = transit_engine::zone_read::selection(self.engine.session());
                        self.start_play(sel.start, Some(sel.end.max(sel.start + 1)), None);
                    }
                }
                TransportRequest::HalfSpeed => {
                    if self.count_in_state().is_some() {
                        self.stop_play();
                    } else if self.recording_active() {
                        // Recording runs at normal speed only (#522): the speed stays as it is.
                        self.status = super::recording::HALF_SPEED_WHILE_RECORDING.into();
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
                        if let Some(sequence) = self.player_requests.result(&mut self.status, p.all_notes_off()) {
                            self.player_requests.release = Some(sequence);
                            self.status = "All MIDI notes off pending".into();
                        }
                    } else {
                        self.status = "All MIDI notes off".into();
                    }
                }
            }
        }
    }
}
