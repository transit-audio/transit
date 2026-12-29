//! The host loop: transport requests, recording, plug-in editor edits and state capture,
//! autosave, device trouble. None of it is UI, but the engine leaves it to the front end
//! (plan 06, section 3, "the host problem").
//!
//! **Copied** from `crates/ui-egui/src/lib.rs` (`SoundApp`) at `transit` 2af868e (file last changed
//! 04e1fe8). Every engine fix SoundCraft makes there must be ported here until the loop moves into
//! an egui-free host crate. Carried fixes, by escape number: E3 (instruments sound while stopped:
//! the player is never stopped for that), E5 (quit order: `close_input` before the player is
//! dropped, see `apps/transit` `on_exit`), E7 (`Player::idle` every frame and a 30 Hz repaint while
//! an editor is open, see `StudioApp::logic`), E9/E10 (the input is taken from the player with
//! `Player::open_input`, which opens it inside `with_output_paused` on ASIO, and given back with
//! `Player::close_input`).
//!
//! Adapted, and marked where: play and record start at the cursor, not at the edit selection
//! (plan 06, L6); the stop-time insertion and scroll edits that read `transit-ui-egui`'s view
//! state are left out. The automation write pass is in [`crate::automation::write_pass`] (slice 7).

mod admission;
pub(crate) use admission::{Admission, Cause, reply};
mod autosave;
pub(crate) use autosave::AutosaveClose;
#[cfg(test)]
mod behavior_tests;
#[cfg(test)]
mod command_accounting_tests;
#[cfg(test)]
mod compat_play_tests;
#[cfg(test)]
mod continue_park_tests;
mod dead_output;
pub(crate) use dead_output::{SAVED_WITH_STORED_STATES, saved_with_stored_states};
#[cfg(test)]
mod delivery_tests;
#[cfg(test)]
mod display_tests;
mod drive;
pub(crate) mod external_return;
#[cfg(test)]
mod fault_status_tests;
pub(crate) use drive::HostLifecycle;
#[cfg(test)]
pub(crate) use drive::submissions;
#[cfg(test)]
mod error_status_tests;
#[cfg(test)]
mod gates_tests;
pub(crate) mod heard;
#[cfg(test)]
mod heard_tests;
pub mod lifecycle;
#[cfg(test)]
mod low_latency_routes_tests;
#[cfg(test)]
mod low_latency_wait_tests;
#[cfg(test)]
mod midi_capture_order_tests;
#[cfg(test)]
mod natural_end_retained_tests;
pub(crate) mod output_notice;
#[cfg(test)]
mod pause_tests;
/// Each take's placement reference and shift (ADR 0073 step S2).
pub(crate) mod placement;
#[cfg(test)]
mod play_exact_retained_tests;
pub mod player_port;
mod plugin_state;
mod positions;
/// A punch's press (ADR 0073 rule 3.13).
pub(crate) mod press;
#[cfg(test)]
mod reopen_controller_state_tests;
pub(crate) mod silenced;
#[cfg(test)]
mod silenced_tests;
pub use positions::StoppedPosition;
pub(crate) use positions::{Positions, kept_on_its_beat};
#[cfg(test)]
mod evidence_drain_tests;
#[cfg(test)]
mod position_tests;
#[cfg(test)]
mod pre_pass_play_tests;
#[cfg(test)]
mod readout_consumer_tests;
#[cfg(test)]
mod readout_tests;
pub(crate) mod reconnect;
mod recording;
#[cfg(test)]
pub(crate) use recording::{PLACEMENT_PENDING, PLACEMENT_PENDING_AFTER, refused_start_note, still_recording_note};
#[cfg(test)]
mod render_phase_tests;
#[cfg(test)]
mod render_settle_tests;
#[cfg(test)]
mod speed_tests;
pub(crate) mod state_guard;
#[cfg(test)]
mod status_order_tests;
mod step;
#[cfg(test)]
mod step_tests;
#[cfg(test)]
mod stop_ingress_tests;
#[cfg(test)]
mod stopped_position_tests;
#[cfg(test)]
mod stopped_tempo_tests;
mod submit;
#[cfg(test)]
mod sync_off_tests;
#[cfg(test)]
mod tempo_automation_tests;
#[cfg(test)]
mod tempo_fence_tests;
#[cfg(test)]
pub(crate) mod testing;
mod timed_read;
mod transport;

use crate::{MeterDisplay, StudioApp};
use lifecycle::StatusLine;
use serde_json::json;
use transit_engine::TransportRequest;
use transit_model::TrackId;
use transit_playback::record::Trouble;
use transit_playback::reopen::ReopenCause;
use transit_playback::{CountIn, OutputTrouble, Player};
use transit_time::{Range, Samples};

/// What [`StudioApp::shut_down`] (the quit order, `crate::closing`) achieved (issue #104).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShutDown {
    /// Plug-in hosting shut down cleanly ([`transit_engine::shutdown_plugin_hosts`]).
    pub clean: bool,
    /// An autosave of unsaved changes was written; otherwise the last save (or an earlier
    /// autosave) stands.
    pub autosaved: bool,
}

impl StudioApp {
    fn meters_live(&self) -> bool {
        self.engine.transport.playing || (self.recorder.is_some() && self.engine.session().needs_live_input())
    }

    /// Done with the input, if open: it goes back to the player (`Player::close_input`), which
    /// keeps an input it opened with the output (ASIO) and closes any other. Must run before the
    /// player is dropped (E5).
    pub fn close_input(&mut self) {
        if self.player.is_none() {
            if self.finalizing() {
                self.finish_recording();
            }
        } else if self.take_resources() {
            // The pass's record-off belongs to the lifecycle (a Stop out of the pass finalized
            // it); what is left here is its prepared resources, finalized without submitting
            // another record-off (section 8: finalizing cleanup is idempotent).
            self.end_pass_capture();
            self.place_pass(None);
        }
        if let Some(p) = &self.player {
            if self.player_requests.result(&mut self.status, p.close_input(&mut self.recorder)).is_none() {
                self.admission.note_refused(&self.status.last_text());
            }
        } else {
            self.recorder = None;
        }
    }

    /// The step's receipts (H1): admission steps 2 to 4 (drain, refresh, the queued deliveries)
    /// and the owed-Stop retry, inside the step's own admission frame (a nested request a
    /// transition makes is applied inside it, without draining again).
    pub(crate) fn poll_player(&mut self) {
        if self.player.is_none() {
            return;
        }
        let outer = std::mem::replace(&mut self.admission.active, true);
        self.drain_refresh_deliver();
        self.retry_owed_stop();
        self.lifecycle_fault_boundary();
        self.publish_transport();
        self.admission.active = outer;
    }

    /// The latched start moves the planned take (and its autosave plan) to where it latched; a
    /// pass the recorder keeps not placed marks the plan so (#846).
    pub(crate) fn follow_latch(&mut self) {
        if let Some(point) = self.recorder.as_ref().and_then(transit_playback::record::Recorder::applied_start)
            && self.take_plan.as_ref().is_some_and(|plan| !plan.takes.is_empty() && plan.start != point.position.sample)
        {
            self.record_start = point.position.sample;
            if let Some(plan) = &mut self.take_plan {
                plan.start = self.record_start;
            }
            if let Some(root) = self.autosave_dir.clone() {
                self.queue_autosave(root);
            }
        }
        // The recorder keeps this pass's audio not placed (#846): the mark reaches the autosaved
        // plan at once, so a crash recovery never places the take at the start it refused.
        let unplaced = self.recorder.as_ref().filter(|r| r.has_pending_take()).and_then(transit_playback::record::Recorder::unplaced);
        #[cfg(test)]
        let unplaced = unplaced.or_else(|| self.finished_test_unplaced.clone());
        if let Some(why) = unplaced
            && let Some(plan) = self.take_plan.as_mut().filter(|plan| !plan.takes.is_empty() && plan.unplaced.is_none())
        {
            plan.unplaced = Some(why);
            if let Some(root) = self.autosave_dir.clone() {
                self.queue_autosave(root);
            }
        }
    }

    /// Take the input once (for recording and input monitoring) from the player and feed the
    /// player: on ASIO the one it opened with the output, elsewhere a newly opened device.
    pub(crate) fn ensure_input(&mut self) {
        use crate::audio_connection::Connection;
        if let Some(f) = &mut self.audio_devices.fake {
            if f.input.is_none()
                && let Some(p) = &f.connection
            {
                f.input = p.monitored_input(&self.ui.audio).ok();
            }
            return;
        }
        if self.recorder.is_some() || self.input_failure.is_some() {
            return;
        }
        if self.player.is_none() {
            return;
        }
        // The input's saved table is composed before capture is attached (#431).
        match self.open_input_composed() {
            Ok(r) => {
                self.recorder = Some(r);
            }
            Err(e) => {
                self.player_requests.fail(&mut self.status, format!("No audio input: {e}"));
                self.input_failure = Some(e);
            }
        }
    }
}

/// Instant attack, ~26 dB/s release for `level`. The hold line rises instantly, stays
/// `PEAK_HOLD_MS` per channel, then falls `PEAK_HOLD_FALL_DB_PER_S` until the level meets it.
pub fn feed_meter(d: &mut MeterDisplay, peak: [f32; 2], gr: f32, dt: f32) {
    let fall = 10f32.powf(-26.0 * dt / 20.0);
    for c in 0..2 {
        let v = peak.get(c).copied().unwrap_or(0.0);
        let lvl = d.level.get(c).copied().unwrap_or(0.0);
        let nv = if v >= lvl { v } else { (lvl * fall).max(v) };
        if let Some(x) = d.level.get_mut(c) {
            *x = if nv < 1e-5 { 0.0 } else { nv };
        }
        if v >= d.hold.get(c).copied().unwrap_or(0.0) {
            if let Some(h) = d.hold.get_mut(c) {
                *h = v;
            }
            d.hold_age[c] = 0.0;
        }
        if v >= 1.0 {
            d.clip = true;
            if let Some(c) = d.clip_ch.get_mut(c) {
                *c = true;
            }
        }
        d.peak = d.peak.max(v);
        d.hold_age[c] += dt;
        if d.hold_age[c] > crate::widgets::level_meter::PEAK_HOLD_MS / 1000.0 {
            let (h, l) = (d.hold[c], d.level[c]);
            let db = |lin: f32| if lin > 0.0 { 20.0 * lin.log10() } else { f32::NEG_INFINITY };
            let fallen = db(h) - crate::widgets::level_meter::PEAK_HOLD_FALL_DB_PER_S * dt;
            d.hold[c] = if fallen <= db(l).max(crate::widgets::fader::FLOOR_DB) { l } else { 10f32.powf(fallen / 20.0) };
        }
        // The channel meter's reading: the kit's peak fall-off, a one-pole step in dB.
        if let Some(x) = d.falloff.get_mut(c) {
            let db = |lin: f32| if lin > 0.0 { 20.0 * lin.log10() } else { f32::NEG_INFINITY };
            let stepped = crate::widgets::level_meter::meter_step(db(*x), db(v), dt, crate::widgets::level_meter::Ballistics::PEAK_FALLOFF);
            *x = if stepped <= crate::widgets::fader::FLOOR_DB { 0.0 } else { 10f32.powf(stepped / 20.0) };
        }
    }
    d.gr = if gr > d.gr { gr } else { d.gr * fall };
}

/// The status line naming the plugin in `slot` that the engine took out of the signal path, and
/// the track it silenced: nothing passes a failed plug-in until playback is stopped. `input`: the
/// plug-in was handed audio that was already invalid or far out of range
/// (`transit_mix::PluginFailures::last_input`), so the line does not name it as the cause.
pub(crate) fn failed_plugin_status(s: &transit_model::Session, track: TrackId, slot: usize, input: bool) -> Option<String> {
    let t = s.track(track)?;
    let ins = if slot == transit_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() }?;
    let (plugin, name) = (&ins.plugin, &t.name);
    Some(if input {
        format!("{plugin} on {name} was fed invalid or far too loud audio, so {name} is silenced until playback is stopped.")
    } else {
        format!("{plugin} on {name} put out invalid audio, so {name} is silenced until playback is stopped.")
    })
}

/// The status line naming the plug-in in `slot` that reported a processing error (#284). An
/// instrument stays out until Stop (ADR 0059, Decision 2); an effect insert's output returns when
/// the error ends.
pub(crate) fn plugin_error_status(s: &transit_model::Session, track: TrackId, slot: usize) -> Option<String> {
    let t = s.track(track)?;
    if slot == transit_mix::INSTRUMENT_SLOT {
        let ins = t.instrument.as_ref()?;
        return Some(format!("{} on {} reported a processing error. It stays silent until you press Stop.", ins.plugin, t.name));
    }
    let ins = t.mixer.inserts.get(slot)?.as_ref()?;
    Some(format!("{} on {} reported a processing error, so its output is silent while the error lasts.", ins.plugin, t.name))
}

/// The status line when a held recording start fails: one sentence per reason, whether the
/// player reports it at the end of a count-in or as a refused action.
pub(crate) fn start_failure_text(failure: transit_playback::StartFailure) -> String {
    format!("Recording could not start: {}.", failure.reason())
}

/// A refused audio action as a sentence for the status line; the raw variants go to the log only.
pub(crate) fn refusal_text(outcome: transit_playback::action_lane::Outcome, result: Option<transit_playback::ActionResult>) -> String {
    use transit_playback::{ActionResult, action_lane::Outcome, device_clock::Unavailable};
    match result {
        Some(ActionResult::RecordingClock(why)) => {
            let reason = match why {
                Unavailable::WarmingUp => "the audio clock is still warming up; try again in a moment",
                Unavailable::Stale | Unavailable::OutsideWindow => "the audio clock lost track of the device; try again in a moment",
                Unavailable::WrongClock => "no audio input is open on this device",
                Unavailable::Invalid | Unavailable::Reordered | Unavailable::Discontinuity | Unavailable::Arithmetic => {
                    "the audio device's clock is not usable right now"
                }
            };
            format!("Recording can't start: {reason}.")
        }
        Some(ActionResult::RecordingNotPlaying) => "Recording can't start: the transport is not playing.".into(),
        Some(ActionResult::RecordingSpeed) => start_failure_text(transit_playback::StartFailure::Speed),
        Some(ActionResult::RecordingCancelled) => "Recording was canceled before it could start.".into(),
        Some(ActionResult::InvalidPosition) => "The audio engine can't go there: the position is out of range.".into(),
        Some(ActionResult::Timeline(_) | ActionResult::MidiTimeline(_)) => {
            "The audio engine couldn't follow the timeline change; playback may need to be restarted.".into()
        }
        Some(ActionResult::MidiClock(_)) => "A MIDI note was dropped: the audio clock is not ready yet.".into(),
        Some(ActionResult::MidiFull) => "A MIDI note was dropped: the audio engine is busy.".into(),
        _ => match outcome {
            Outcome::PlanSuperseded | Outcome::PlanRejected => "The audio engine rejected that change because the session changed under it.".into(),
            Outcome::Faulted | Outcome::Shutdown => "The audio engine stopped before it could apply that.".into(),
            _ => "The audio engine couldn't apply that action.".into(),
        },
    }
}

// Admission is separate from callback application. Storage is reused every frame,
// including idle frames, so terminal results always return admission credits.

/// A finished pass's MIDI journal, kept until a durable save has the clips (see
/// [`StudioApp::hold_journal`] for the invariant).
pub(crate) struct PlacedJournal {
    journal: transit_engine::midi_journal::Writer,
    /// The recording plan the autosave carries meanwhile: the clips are already placed.
    plan: transit_engine::io::Recording,
    step: JournalStep,
}

/// Where a held journal is on its way to deletion.
#[derive(Clone, Copy)]
pub(crate) enum JournalStep {
    /// No autosave carrying the placed plan has been handed over yet.
    Queue,
    /// That autosave is handed over (landed once the autosaver says so).
    Placed(transit_engine::autosave::Ticket),
    /// It landed, or a newer pass's journal is held now: hand over one that no longer names this
    /// journal.
    Release,
    /// That one is handed over; once it lands the journal goes.
    Cleared(transit_engine::autosave::Ticket),
}

/// The Player's notice buffer and the error text accumulated for the status line. The requests
/// themselves are the lifecycle's tracked facts (ADR 0062 section 4); this keeps no request.
pub(crate) struct PlayerRequests {
    notices: [Option<transit_playback::PlayerNotice>; 64],
    error: Option<String>,
    /// The fault's diagnostic is in `error` already (said once per frame).
    fault_said: bool,
    /// The audio output is dead: which device it was, what is wrong with it and what to do. Until another
    /// Player is installed, the runtime refuses every call with a diagnostic that names neither. Where
    /// the host made the call that is only logged; where the musician asked for something this is said
    /// ([`StudioApp::say_dead_output`], #846).
    pub(crate) dead_output: Option<String>,
    /// The document that holds the plug-in states read on the dead output, and the one the audio side had,
    /// whose plug-ins those are ([`StudioApp::preserve_audio_state`]).
    pub(crate) captured: Option<(std::sync::Arc<transit_model::Session>, std::sync::Arc<transit_model::Session>)>,
    /// What the last save said when it kept plug-in states stored before: said again after the command it
    /// was made for ([`StudioApp::save_then`]).
    pub(crate) save_note: Option<String>,
    /// Whether a save would keep plug-in states stored before: the save questions say so. Found by the
    /// look for unsaved changes ([`StudioApp::unsaved_changes`]), or, where a question was asked without
    /// it, when it is shown ([`StudioApp::look_for_stored_states`]); `None` until then.
    pub(crate) saves_stored_states: Option<bool>,
    /// The line that says why a recording ended, and what became of it: what is said of the same
    /// interface next, while the line still shows it, is said after it ([`StudioApp::ended_line`]).
    ended: Option<Ended>,
    /// A recording was ended before it had begun by a command, while its output was not known to
    /// deliver: when the host finds out what is wrong with that output, it says it of the recording (#846).
    unheard: bool,
    /// The same of its input, and what was wrong with it; or that nothing was known of either device,
    /// because the application had not looked at them for a while: said once the pass has ended.
    input_failed: Option<transit_playback::record::InputFailing>,
    /// A Player call came back `Faulted`: the host feeds R13 to the lifecycle at its next
    /// boundary (the end of the admission or step block that saw it).
    pub(crate) faulted: bool,
}

/// What the line says of a recording that a device ended.
struct Ended {
    /// The whole line.
    line: String,
    /// Why it ended and what became of it, without what to do about the device.
    recording: String,
}

impl Default for PlayerRequests {
    fn default() -> Self {
        Self {
            notices: [None; 64],
            error: None,
            fault_said: false,
            dead_output: None,
            captured: None,
            save_note: None,
            saves_stored_states: None,
            ended: None,
            unheard: false,
            input_failed: None,
            faulted: false,
        }
    }
}

impl PlayerRequests {
    /// Adds `message` to the frame's error text and says it. The fault's diagnostic is added once
    /// per frame (the text is taken at the frame's end, `show_error`): a faulted runtime refuses
    /// each call made to it with the same error, as a Stop and the record-off of the pass it
    /// finalizes are in one transition (#739, slice S2f). Distinct errors are kept, in order.
    pub(crate) fn fail(&mut self, status: &mut StatusLine, message: String) {
        let fault = message == transit_playback::PlayerError::Faulted.to_string();
        if fault && self.dead_output.is_some() {
            log::debug!("{message}");
            return;
        }
        log::warn!("{message}");
        let error = self.error.get_or_insert_with(String::new);
        if !(fault && self.fault_said) {
            if !error.is_empty() {
                error.push_str("; ");
            }
            error.push_str(&message);
        }
        self.fault_said |= fault;
        status.set(error.as_str());
    }

    pub(crate) fn result<T>(&mut self, status: &mut StatusLine, result: Result<T, transit_playback::PlayerError>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                if error == transit_playback::PlayerError::Faulted {
                    self.faulted = true;
                }
                self.fail(status, error.to_string());
                None
            }
        }
    }

    /// The host found the output dead and says `line` of it, over the diagnostic a call met first this
    /// frame. A distinct error of this frame stays.
    pub(crate) fn output_died(&mut self, line: String) {
        self.dead_output = Some(line);
        self.drop_fault();
    }

    /// Drops the runtime's own diagnostic, where the device's line is said in its place.
    pub(crate) fn drop_fault(&mut self) {
        if self.error.as_deref() == Some(&*transit_playback::PlayerError::Faulted.to_string()) {
            self.clear_error();
        }
    }

    /// Another Player is installed: nothing is known to be wrong with its output.
    pub(crate) fn player_replaced(&mut self) {
        (self.faulted, self.dead_output, self.unheard) = (false, None, false);
        (self.input_failed, self.ended, self.captured) = (None, None, None);
        self.saves_stored_states = None;
    }

    /// Takes the errors met so far this frame, for a step whose own are not the musician's.
    pub(crate) fn hold_errors(&mut self) -> (Option<String>, bool) {
        (self.error.take(), std::mem::take(&mut self.fault_said))
    }

    /// Puts back what [`Self::hold_errors`] took.
    pub(crate) fn put_back(&mut self, held: (Option<String>, bool)) {
        (self.error, self.fault_said) = held;
    }

    /// Says `line`, after an error met earlier this frame that would take its place at the frame's end.
    pub(crate) fn say_beside(&mut self, status: &mut StatusLine, line: &str) {
        if let Some(error) = &mut self.error {
            *error = format!("{}. {line}", error.trim_end_matches('.'));
        }
        status.set(self.error.as_deref().unwrap_or(line));
    }

    /// The error text a replaced or reset runtime refused is not the user's: dropped.
    pub(crate) fn clear_error(&mut self) {
        self.error = None;
        self.fault_said = false;
    }

    pub(crate) fn show_error(&mut self, status: &mut StatusLine) {
        self.fault_said = false;
        if let Some(error) = self.error.take() {
            status.set(error);
        }
    }
}

#[cfg(test)]
#[path = "player_tests.rs"]
mod player_tests;

/// How far a recording pass has run, read from the transport's own clock while it plays: where
/// it latched on the timeline and how far it has got, unwrapped (laps included), so `reach` only
/// ever grows and no wrap is missed between two frames (#522).
#[derive(Debug, Clone, Copy)]
pub(crate) struct RecordClock {
    pub(crate) start: Samples,
    pub(crate) reach: Samples,
}

/// A MIDI pass under way, for drawing: the armed tracks, where it started and the playhead, and
/// the notes played so far (open notes closed at the playhead).
#[derive(Debug, Clone)]
pub(crate) struct MidiLive {
    pub tracks: Vec<TrackId>,
    pub start: Samples,
    pub end: Samples,
    pub built: Vec<transit_engine::midi_take::Built>,
}
