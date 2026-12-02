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
#[cfg(test)]
mod delivery_tests;
#[cfg(test)]
mod error_status_tests;
pub mod lifecycle;
pub mod player_port;
mod plugin_state;
pub(crate) mod reconnect;
mod recording;
pub(crate) mod state_guard;
mod step;
#[cfg(test)]
mod step_tests;
mod submit;
#[cfg(test)]
pub(crate) mod testing;
mod timed_read;
mod transport;

use crate::{MeterDisplay, StudioApp};
use serde_json::json;
use transit_engine::TransportRequest;
use transit_model::TrackId;
use transit_playback::record::Trouble;
use transit_playback::reopen::ReopenCause;
use transit_playback::{CountIn, OutputTrouble, Player};
use transit_time::{Range, Samples};

/// What [`StudioApp::shut_down`] achieved (issue #104).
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
        if self.finalizing() {
            self.finish_recording();
        }
        if let Some(p) = &self.player {
            if self.player_requests.result(&mut self.status, p.close_input(&mut self.recorder)).is_none() {
                self.admission.note_refused(&self.status);
            }
        } else {
            self.recorder = None;
        }
    }

    /// The quit order (E5, issue #104): close the session's autosave (unsaved changes stay in it
    /// unless the user chose Quit), finish any take and hand the input back to the player, release
    /// the player and its plug-in instances, shut plug-in hosting down, then end the native ASIO
    /// host thread (its driver released on that thread). Used by the quit, a
    /// lost graphics device and a panic on the UI thread, under a watchdog
    /// ([`transit_engine::emergency`]).
    pub fn shut_down(&mut self) -> ShutDown {
        let autosaved = self.close_autosave();
        let _ = self.admit(admission::Cause::Shutdown);
        let clean = transit_engine::shutdown_plugin_hosts();
        // With the streams closed, the native ASIO host releases its driver on its own thread
        // before the process ends (#363); a no-op when it never started. Last: a driver call it is
        // blocked in can hold it for up to ten seconds.
        transit_playback::devices::release_native_drivers();
        ShutDown { clean, autosaved }
    }

    /// The step's receipts (H1): drain them, then run what they released with playing and
    /// position read from the Player at that moment, as before.
    pub(crate) fn poll_player(&mut self) {
        let released = self.drain_receipts();
        if let Some(p) = &self.player {
            let (playing, position) = (p.is_playing(), p.position());
            if released.stopped && !playing {
                self.engine.transport.position = position;
            }
            self.run_released(released, playing);
        }
    }

    /// Classify the Player's notices (until a poll returns fewer than its buffer holds), then its
    /// acknowledgment frontiers: each receipt retires its request and today's text rules apply;
    /// what they release is returned, not run (ADR 0062 section 7, step 2).
    pub(crate) fn drain_receipts(&mut self) -> Released {
        // What is drained carries the runtime of the Player it came from (ADR 0062 section 4).
        let runtime = self.admission.player_runtime;
        let Some(p) = &self.player else { return Released { runtime, ..Released::default() } };
        let mut collect = false;
        loop {
            let polled = p.poll_notices(&mut self.player_requests.notices);
            let count = self.player_requests.result(&mut self.status, polled).unwrap_or(0);
            for index in 0..count.min(self.player_requests.notices.len()) {
                if let Some(notice) = self.player_requests.notices.get_mut(index).and_then(Option::take) {
                    collect |= self.player_requests.notice(notice, &mut self.status, &mut self.engine.transport.recording);
                }
            }
            if count < self.player_requests.notices.len() {
                break;
            }
        }
        let stopped = self
            .player_requests
            .result(&mut self.status, p.recovery_progress())
            .is_some_and(|frontiers| self.player_requests.recovery(frontiers, &mut self.status));
        Released { stopped, collect, runtime }
    }

    /// Run what the receipts released, with `playing` observed after them and the position
    /// already published: a completed Stop parks the transport, a refused start's take is
    /// collected, and the latched start moves the planned take.
    pub(crate) fn run_released(&mut self, released: Released, playing: bool) {
        // Checked again at delivery: what a retired Player's drain released acts on nothing.
        let current = released.runtime == self.admission.player_runtime;
        let Released { stopped, collect, .. } = released;
        let (stopped, collect) = (stopped && current, collect && current);
        if stopped && !playing {
            self.complete_stop();
        }
        if collect && self.finalizing() {
            self.finish_recording();
        }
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

/// What a drain of the Player's receipts released, run after the refresh (ADR 0062 section 7).
#[derive(Clone, Copy, Default)]
pub(crate) struct Released {
    /// The tracked Stop retired.
    stopped: bool,
    /// A refused start needs its armed take collected.
    collect: bool,
    /// The runtime of the Player it was drained from (`Admission::player_runtime`).
    runtime: u64,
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

/// The status line naming the plugin in `slot` that the engine took out of the signal path.
pub(crate) fn failed_plugin_status(s: &transit_model::Session, track: TrackId, slot: usize) -> Option<String> {
    let t = s.track(track)?;
    let ins = if slot == transit_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() }?;
    Some(format!("{} on {} put out invalid audio, so it is bypassed until playback stops or starts again.", ins.plugin, t.name))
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

/// Admission is separate from callback application. Storage is reused every frame,
/// including idle frames, so terminal results always return admission credits.
/// Said once at Stop when the audio take started without a validated device clock.
const APPROXIMATE_TAKE: &str = "Recorded with approximate alignment: the audio device clock did not validate";

/// A finished pass's MIDI journal, kept until the autosaver has the clips.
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
    /// It landed: hand over one that no longer carries the recording.
    Release,
    /// That one is handed over; once it lands the journal goes.
    Cleared(transit_engine::autosave::Ticket),
}

pub(crate) struct PlayerRequests {
    notices: [Option<transit_playback::PlayerNotice>; 64],
    pub(crate) play: Option<transit_playback::action_lane::Sequence>,
    pub(crate) locate: Option<transit_playback::action_lane::Sequence>,
    stop: Option<transit_playback::action_lane::Sequence>,
    release: Option<transit_playback::action_lane::Sequence>,
    pub(crate) recording: Option<transit_playback::action_lane::Sequence>,
    error: Option<String>,
    /// What the transport phase is derived from besides the sequences (ADR 0062 slice S1).
    pub(crate) meta: lifecycle::RequestMeta,
}

impl Default for PlayerRequests {
    fn default() -> Self {
        Self {
            notices: [None; 64],
            play: None,
            locate: None,
            stop: None,
            release: None,
            recording: None,
            error: None,
            meta: lifecycle::RequestMeta::default(),
        }
    }
}

impl PlayerRequests {
    pub(crate) fn reset(&mut self) {
        let (error, mut meta) = (self.error.take(), std::mem::take(&mut self.meta));
        // Sequences restart for each Player: what is keyed by an old Player's sequence must not
        // match a new request. The stop reason and the pass (read only while its planned take
        // lives) are not keyed that way.
        meta.play_start = None;
        meta.record_off = None;
        *self = Self { error, meta, ..Self::default() };
    }

    pub(crate) fn pending(&self) -> bool {
        self.play.is_some() || self.locate.is_some() || self.stop.is_some() || self.release.is_some() || self.recording.is_some()
    }

    pub(crate) fn fail(&mut self, status: &mut String, message: String) {
        log::warn!("{message}");
        let error = self.error.get_or_insert_with(String::new);
        if !error.is_empty() {
            error.push_str("; ");
        }
        error.push_str(&message);
        status.clone_from(error);
    }

    pub(crate) fn result<T>(&mut self, status: &mut String, result: Result<T, transit_playback::PlayerError>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                if error == transit_playback::PlayerError::Faulted {
                    self.reset();
                }
                self.fail(status, error.to_string());
                None
            }
        }
    }

    /// Returns true when a refused start requires collecting an armed take. Today's text and
    /// flag rules over [`PlayerRequests::classify`].
    pub(crate) fn notice(&mut self, notice: transit_playback::PlayerNotice, status: &mut String, recording: &mut bool) -> bool {
        use transit_playback::{PlayerCommand, action_lane::Outcome};
        match self.classify(notice) {
            lifecycle::Classified::Session(rejected) => {
                if let Some(text) = rejected {
                    self.fail(status, text);
                }
            }
            lifecycle::Classified::Action { receipt: r, applied, play, record } => {
                if play && applied && status == "Play pending" {
                    *status = "Playing".into();
                }
                if record && applied {
                    match r.payload {
                        PlayerCommand::Recording(on) => *recording = on,
                        PlayerCommand::Record { .. } => {
                            *recording = true;
                            if status == "Record pending" {
                                *status = "Recording".into();
                            }
                        }
                        _ => {}
                    }
                }
                if !applied && !matches!(r.outcome, Outcome::Stopped | Outcome::NotesReleased) {
                    log::warn!("Audio action {} refused: {:?} ({:?})", r.sequence.get(), r.outcome, r.handler_result);
                    self.fail(status, refusal_text(r.outcome, r.handler_result));
                }
                return (play || record) && !applied && self.stop.is_none();
            }
        }
        false
    }

    /// Today's text rules over [`PlayerRequests::frontiers`]; true when the tracked Stop retired.
    pub(crate) fn recovery(
        &mut self,
        frontiers: (transit_playback::action_lane::Sequence, transit_playback::action_lane::Sequence),
        status: &mut String,
    ) -> bool {
        let reached = self.frontiers(frontiers);
        if reached.stop && status == "Stop pending" {
            *status = "Stopped".into();
        }
        if reached.release {
            *status = "All MIDI notes off".into();
        }
        reached.stop
    }

    pub(crate) fn show_error(&mut self, status: &mut String) {
        if let Some(error) = self.error.take() {
            *status = error;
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
