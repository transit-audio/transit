use super::*;
use transit_playback::record::InputFailing;

/// Why an automatic reopen did not count when the device opened but at once asked to be reopened
/// again (native JACK found the graph at another rate than the Player was built for, #760).
pub(crate) const REOPENED_AND_ASKED_AGAIN: &str = "it opened, then asked to be reopened again";

/// What to do about a device that is gone. The device lines end with one of them.
const RECONNECT: &str = "Use Audio › Reconnect Device.";
const RECONNECT_OR_RESTART: &str = "Use Audio › Reconnect Device, or restart.";
const PLUG_IN: &str = "Plug it back in, then use Audio › Reconnect Device.";
const PLUG_IN_INPUT: &str = "Reconnect it, then use Audio › Reconnect Device.";

/// The Player a device open makes: the silent device in a `--null-audio` run (`null_audio`; no
/// audio system is asked, whatever `cfg` says), else the saved choices `cfg`. The launch open and
/// every reopen go through here, so a `--null-audio` run never reaches the hardware.
pub(crate) fn open_player(
    null_audio: bool,
    session: std::sync::Arc<transit_model::Session>,
    cfg: &transit_playback::AudioConfig,
    monitor: &transit_playback::monitor_path::MonitorSettings,
) -> Player {
    if null_audio { Player::with_null_device(session, monitor) } else { Player::with_config_and_monitor(session, cfg, monitor) }
}

impl StudioApp {
    /// The stall watchdogs' time: a real instant, or the rig's stepped clock in a test that
    /// installed one.
    pub(crate) fn watch_now(&self) -> std::time::Instant {
        #[cfg(test)]
        if let Some(clock) = &self.test_watch {
            return clock.now();
        }
        std::time::Instant::now()
    }

    /// Stop the transport, keeping a take in progress, when the audio output fails.
    pub(crate) fn watch_output(&mut self) {
        let now = self.watch_now();
        // A Stop the output has not taken: one that never takes it is not left waiting for it.
        let stopping = self.lifecycle.requests.newest_stop().is_some();
        let Some(p) = &self.player else { return };
        p.await_blocks(stopping);
        let Some(trouble) = p.trouble_at(now) else {
            // It took it: nothing was wrong with it.
            self.player_requests.unheard &= stopping;
            return;
        };
        let name = p.device_name.clone();
        let (cause, then) = match trouble {
            OutputTrouble::Bug => ("the audio engine hit an internal error (see the log)".to_string(), RECONNECT_OR_RESTART),
            OutputTrouble::Gone => (format!("“{name}” was disconnected"), PLUG_IN),
            OutputTrouble::Stalled => (format!("“{name}” stopped asking for audio"), RECONNECT),
            // The driver's settings moved under the stream (a buffer size or rate changed in its
            // panel): the output is silent until the device is reopened.
            OutputTrouble::ResetRequested => (transit_playback::RESET_REQUESTED_TEXT.to_string(), RECONNECT),
        };
        // A recording a command ended while this output was silent is one it ended: what became of it
        // was said then, and is said again with the cause.
        let ended = std::mem::take(&mut self.player_requests.unheard);
        let said = self.pass_not_placed.take().filter(|_| ended);
        let beside = self.ended_line();
        let recording = (ended && beside.is_none()) || self.record_engaged();
        let playing = self.engine.transport.playing;
        // A driver that asked to be reset is reopened by the app (`step_reopen`); a take in
        // progress ends here and is kept, never spliced onto the reopened stream.
        if let Some(cause) = p.reopen_cause() {
            self.stop_for_reopen();
            self.pass_not_placed = self.pass_not_placed.take().or(said);
            let now = self.last_frame.unwrap_or_default();
            if self.reopen.trouble(cause, now) || recording || playing {
                let kept = if recording { self.ended_take() } else { String::new() };
                let (what, then) = reopen_note(&self.reopen, recording.then_some(&*kept), playing);
                self.say_trouble(beside, recording, what, &then);
            }
            return;
        }
        // Whatever the runtime refuses from here on, the device is what the line names.
        self.player_requests.output_died(format!("Audio output: {cause}. {then}"));
        if self.player.is_some() {
            // V1: the row decides what stops (a pass ends with its take kept, Stop first).
            self.device_event(lifecycle::Event::OutputTrouble);
            // The dead runtime refuses that Stop, and the fault's own row then finalizes the pass:
            // now, so that the line below says what became of the take, and nothing follows it.
            // The same for a Stop it had not taken, which it never will, and for playback, which is over.
            self.player_requests.faulted |= stopping;
            if recording || stopping || playing {
                self.lifecycle_fault_boundary();
            }
        } else if recording || playing {
            self.stop_play();
        }
        self.pass_not_placed = self.pass_not_placed.take().or(said);
        let kept = if recording { self.ended_take() } else { String::new() };
        let what = if recording {
            format!("Recording stopped: {cause}. {kept}")
        } else if playing {
            format!("Playback stopped: {cause}.")
        } else {
            format!("Audio output: {cause}.")
        };
        self.say_trouble(beside, recording, what, then);
    }

    /// The line that says why a recording ended, while it is the message and has not aged out: an
    /// interface that goes away takes its output and its input, and the second to be noticed must not
    /// take the line from what became of the recording.
    fn ended_line(&self) -> Option<String> {
        self.shown_ended().map(|ended| ended.line.clone())
    }

    fn shown_ended(&self) -> Option<&super::Ended> {
        self.player_requests.ended.as_ref().filter(|ended| self.status.message().is_some_and(|message| message.text == ended.line))
    }

    /// What became of the recording that line is about, for what is said once the device is reopened.
    pub(crate) fn ended_recording(&self) -> Option<String> {
        self.shown_ended().map(|ended| ended.recording.clone())
    }

    /// Say `what` of a device and what to do about it, `then`: of the recording it ended, or after the
    /// line of one the same interface ended (`beside`, [`Self::ended_line`] before anything was done
    /// about it).
    fn say_trouble(&mut self, beside: Option<String>, recording: bool, what: String, then: &str) {
        let before = self.player_requests.ended.take();
        let line = if then.is_empty() { what.clone() } else { format!("{what} {then}") };
        let (line, recording) = match beside.filter(|_| !recording) {
            Some(ended) => (format!("{ended} {line}"), Some(before.map_or(ended, |before| before.recording))),
            None => (line, recording.then_some(what)),
        };
        self.status.set(line.as_str());
        self.player_requests.ended = recording.map(|recording| super::Ended { line, recording });
    }

    /// Say `said` of a reopened device, after what became of the recording that its failure ended
    /// (`recording`, [`Self::ended_recording`] before the reopen).
    pub(crate) fn say_reopened(&mut self, recording: Option<String>, said: String) {
        let line = match &recording {
            Some(recording) => format!("{recording} {said}"),
            None => said,
        };
        self.status.set(line.as_str());
        self.player_requests.ended = recording.map(|recording| super::Ended { line, recording });
    }

    /// Stop recording, keeping the take, when the input device or the disk fails.
    pub(crate) fn watch_input(&mut self) {
        let (recording, now) = (self.record_engaged(), self.watch_now());
        self.watch_placement(recording, now);
        let Some(r) = &mut self.recorder else { return self.say_input_failed() };
        let Some(trouble) = r.trouble_at(now) else {
            let lost = r.lost_ms();
            if recording && lost > self.lost_shown {
                // The first loss of the take goes to the log when it happens, with where (#184).
                if self.lost_shown == 0 {
                    log::warn!("recording: input lost while recording: {}", r.loss_report().unwrap_or_else(|| format!("{lost} ms")));
                }
                self.lost_shown = lost;
                self.say_while_recording(format!("This take has lost {lost} ms of input so far; it keeps its timing with silence there."));
            }
            self.say_input_failed();
            return;
        };
        // A recording start that cannot be placed does not end the recording (#846): said at once,
        // with the tracks still recording; the audio is kept, not placed, until Stop, whose report
        // says why and where it is. Never "the take is kept up to there" and never the disk.
        if let Trouble::Clock(why) = &trouble {
            log::warn!("recording: start not placed: {why}; the capture goes on until Stop");
            if recording {
                self.say_still_recording(&format!("Recording start not placed: {why}."), false);
            }
            return;
        }
        let beside = self.ended_line();
        // As for the output: a recording a command ended after this input had failed is one it ended.
        let ended = self.player_requests.input_failed.take().is_some();
        let said = self.pass_not_placed.take().filter(|_| ended);
        let recording = (ended && beside.is_none()) || recording;
        if recording {
            // The line below says what became of the recording: the output's failure, found later, does not.
            self.player_requests.unheard = false;
        }
        if self.player.is_some() {
            // V2: a pass ends with its take kept (Stop first); otherwise the message only.
            self.device_event(lifecycle::Event::InputTrouble);
        } else if recording {
            self.stop_play();
        }
        self.pass_not_placed = self.pass_not_placed.take().or(said);
        let (what, then) = match trouble {
            Trouble::Clock(_) => return, // Said above.
            Trouble::Device(what) => {
                self.close_input();
                self.input_failure = Some(what.clone());
                // The input's half of a driver reset: the device reopens with both directions.
                if let Some(cause) = self.player.as_ref().and_then(Player::reopen_cause) {
                    let said = self.pass_not_placed.take();
                    self.stop_for_reopen();
                    self.pass_not_placed = self.pass_not_placed.take().or(said);
                    let now = self.last_frame.unwrap_or_default();
                    if self.reopen.trouble(cause, now) || recording {
                        let kept = if recording { self.ended_take() } else { String::new() };
                        let (what, then) = reopen_note(&self.reopen, recording.then_some(&*kept), false);
                        self.say_trouble(beside, recording, what, &then);
                    }
                    return;
                }
                (what, PLUG_IN_INPUT)
            }
            Trouble::Disk(what) => (what, "Check the disk, then record again."),
        };
        let kept = if recording { self.ended_take() } else { String::new() };
        let what = if recording { format!("Recording stopped: {what}. {kept}") } else { format!("Audio input: {what}.") };
        self.say_trouble(beside, recording, what, then);
    }

    /// A command ended a recording before it had begun, and its input was sending nothing by then, or
    /// the application had not looked at the devices for too long to know: said with what became of the
    /// recording, once that is known. The input itself may still come back.
    fn say_input_failed(&mut self) {
        if self.take_plan.is_some() {
            return;
        }
        let Some(why) = self.player_requests.input_failed.take() else { return };
        let beside = self.ended_line();
        let (what, then) = match (why, beside.is_some()) {
            // The line that is there names what was wrong.
            (InputFailing::Unconfirmed, true) => return,
            (InputFailing::Failed(what), true) => (format!("Audio input: {what}."), ""),
            (InputFailing::Unconfirmed, false) => {
                let why = "transit did not respond for a while and could not confirm that the audio device was running";
                // A count-in of MIDI alone has nothing to keep.
                let nothing = self.pass_not_placed.as_deref() == Some(super::recording::NOTHING_RECORDED);
                let what = if nothing { "stopped" } else { "kept" };
                (format!("Recording {what}: {why}. {}", self.ended_take()), "")
            }
            (InputFailing::Failed(what), false) => {
                (format!("Recording stopped: {what}. {}", self.ended_take()), "Check the audio input, then record again.")
            }
        };
        if beside.is_none() {
            // The output's failure, found later, adds its own line to this one.
            self.player_requests.unheard = false;
        }
        self.say_trouble(beside.clone(), beside.is_none(), what, then);
    }

    /// Say `why` (a sentence) of the start of the audio takes under way, which go on until Stop.
    /// `failed`: the transport did not start, so MIDI armed with them records nothing.
    pub(super) fn say_still_recording(&mut self, why: &str, failed: bool) {
        let s = self.engine.session_arc();
        let named = |ids: &mut dyn Iterator<Item = TrackId>| {
            let mut names: Vec<String> = Vec::new();
            for track in ids.filter_map(|id| s.track(id)) {
                if !names.contains(&track.name) {
                    names.push(track.name.clone());
                }
            }
            names
        };
        let audio = named(&mut self.take_plan.iter().flat_map(|plan| &plan.takes).map(|take| take.track));
        let midi = named(&mut self.take_plan.iter().filter(|_| failed).flat_map(|plan| &plan.midi_tracks).copied());
        let said = super::recording::still_recording_note(why, &audio, &midi);
        self.status.set(said.as_str());
        self.start_not_placed = Some(said);
    }

    /// Say `notice` of the recording under way. That its start was not placed is said once and stays
    /// true until Stop, so it goes first and the notice follows it: a notice never takes its place
    /// (#954). A later notice takes the place of an earlier one, as ever.
    pub(crate) fn say_while_recording(&mut self, notice: String) {
        self.status.set(crate::status::together(self.start_not_placed.iter().cloned().chain([notice])));
    }

    /// Reopen audio with editors closed before teardown. Never interrupt a recording.
    pub fn reconnect_audio(&mut self) {
        let (monitor, null) = (self.ui.monitor_settings(), self.null_audio);
        match self.reconnect_audio_using(true, |session, cfg| open_player(null, session, cfg, &monitor)) {
            Ok(captured) => {
                self.reopen.reconnected();
                if !captured {
                    self.status.set(STATE_FROM_DOCUMENT);
                }
                if let Some(note) = self.audio_devices.link_note.clone() {
                    self.status.set(note);
                }
            }
            Err(error) => self.player_requests.fail(&mut self.status, error),
        }
    }

    /// Refuses a transport start, saying why, while the device waits to be reopened after a driver
    /// reset or stall, or after the automatic reopen gave up (until the user reconnects): the
    /// runtime can play nothing then, and Play must not just do nothing.
    pub(crate) fn refuse_for_reopen(&mut self) -> bool {
        let text = self.reopening_text();
        if let Some(text) = &text {
            self.status.set(text);
        }
        text.is_some()
    }

    /// What [`Self::refuse_for_reopen`] says, while it refuses.
    pub(super) fn reopening_text(&self) -> Option<String> {
        let waiting = self.player.as_ref().is_some_and(|p| p.reopen_cause().is_some());
        if !waiting && !self.reopen.gave_up() {
            return None;
        }
        let what = self.reopen.cause().map_or("driver reset", ReopenCause::text);
        Some(if self.reopen.gave_up() {
            format!("The audio device did not reopen after the {what}. Use Audio › Reconnect Device.")
        } else {
            format!("The audio device is reopening after the {what}; try again in a moment.")
        })
    }

    /// Stops the transport of a Player whose driver asked to be reset, for good: a take in
    /// progress ends and is kept (`stop_play`), and since its faulted runtime acknowledges nothing
    /// the transport stops here, and the requests it refused are not shown as the user's errors.
    fn stop_for_reopen(&mut self) {
        if self.player.is_some() {
            // V3: every fact retired as a fault retires it, without setting `faulted`; a pass
            // ends with its take kept.
            self.device_event(lifecycle::Event::DriverReset);
            self.player_requests.faulted = false;
        } else if self.transport_active_for_reopen() {
            self.stop_play();
        }
        self.complete_stop();
        self.player_requests.clear_error();
    }

    /// A device event of the step (V1, V2, V3) through the lifecycle, inside the step's own
    /// admission frame.
    fn device_event(&mut self, event: lifecycle::Event) {
        self.pass_not_placed = None;
        let outer = std::mem::replace(&mut self.admission.active, true);
        self.lifecycle_admit(event, None);
        self.admission.active = outer;
    }

    /// The automatic reopen after a driver reset ([`transit_playback::reopen`]): once the
    /// attempt is due, and never while the driver's settings panel holds the driver or a take is
    /// still being finished, the device is reopened with the same choices through the one reopen
    /// path (`reconnect_audio_using`), which also takes the input again for monitoring and arming.
    pub(crate) fn step_reopen(&mut self) {
        let now = self.last_frame.unwrap_or_default();
        // The cause holds for the life of the Player: a report another check consumed first
        // still starts the reopen.
        if let Some(cause) = self.player.as_ref().and_then(Player::reopen_cause)
            && self.reopen.trouble(cause, now)
        {
            let (recording, playing, beside) = (self.record_engaged(), self.is_playing(), self.ended_line());
            self.stop_for_reopen();
            let kept = if recording { self.ended_take() } else { String::new() };
            let (what, then) = reopen_note(&self.reopen, recording.then_some(&*kept), playing);
            self.say_trouble(beside, recording, what, &then);
        }
        // The backend is asked only once an attempt is due, not every frame.
        if !self.reopen.due(now, false) {
            return;
        }
        let blocked = self.audio_devices.panel.is_some() || self.player.as_ref().is_some_and(|p| p.host_blocked(&self.ui.audio));
        if blocked {
            return;
        }
        if self.record_engaged() {
            // A take started since (on a runtime that took no work): it ends before the device goes.
            self.stop_for_reopen();
        }
        let recording = self.ended_recording();
        let result = self.reconnect_with_player(true);
        let player = self.player.as_ref();
        let opened = result.is_ok() && player.is_some_and(|p| !p.silent && p.reopen_cause().is_none());
        self.reopen.attempted(opened, now);
        let name = player.map_or_else(String::new, |p| p.device_name.clone());
        let what = self.reopen.cause().map_or("driver reset", ReopenCause::text);
        let why = match &result {
            Err(error) => error.clone(),
            Ok(_) if player.is_some_and(|p| !p.silent && p.reopen_cause().is_some()) => REOPENED_AND_ASKED_AGAIN.to_owned(),
            Ok(_) => player.and_then(Player::initial_error).unwrap_or("it did not open").to_owned(),
        };
        let mut said = if opened {
            format!("“{name}” reopened after the {what}.")
        } else if self.reopen.gave_up() {
            format!(
                "The device did not reopen after the {what} ({why}), after {} attempts. Use Audio › Reconnect Device.",
                transit_playback::reopen::REOPEN_ATTEMPTS
            )
        } else {
            format!("The device did not reopen after the {what} yet ({why}); trying again.")
        };
        if matches!(result, Ok(false)) {
            said.push(' ');
            said.push_str(STATE_FROM_DOCUMENT);
        }
        // Only a restore on a reopened device says anything here.
        if let Some(note) = &self.audio_devices.link_note {
            said.push(' ');
            said.push_str(note);
        }
        self.say_reopened(recording, said);
    }

    /// [`Self::reconnect_audio_using`] with the Player the app opens (in tests, the scripted one
    /// `reopen_with` holds, when set).
    pub(crate) fn reconnect_with_player(&mut self, preserve: bool) -> Result<bool, String> {
        #[cfg(test)]
        if let Some(open) = self.reopen_with.take() {
            let result = self.reconnect_audio_using(preserve, |session, cfg| open(session, cfg));
            self.reopen_with = Some(open);
            return result;
        }
        let (monitor, null) = (self.ui.monitor_settings(), self.null_audio);
        self.reconnect_audio_using(preserve, |session, cfg| open_player(null, session, cfg, &monitor))
    }

    pub(crate) fn reconnect_audio_using(
        &mut self,
        preserve: bool,
        open: impl FnOnce(std::sync::Arc<transit_model::Session>, &transit_playback::AudioConfig) -> Player,
    ) -> Result<bool, String> {
        self.admit(super::Cause::ReplaceRequested)?;
        if self.player.is_none() && self.audio_devices.fake.is_none() {
            return Ok(true);
        }
        let captured = !preserve || self.read_for_reopen()?;
        // The one place the Player is replaced: a measurement on the old one can never finish.
        self.cancel_measure(crate::hardware_measure::CANCELLED_REOPEN);
        self.cancel_external_measure(crate::external_measure::CANCELLED_REOPEN);
        if self.is_playing() {
            let _ = self.admit(super::Cause::Stop);
        }
        // A device reopen closes native editors deliberately; they remain wanted. Give the new
        // instances a fresh loading deadline instead of treating their missing windows as user closes.
        self.editors.clear();
        for key in self.ui.plugin_windows.clone() {
            self.want_editor(key);
        }
        self.input_failure = None;
        let before = self.reconnect_asked();
        let cfg = self.ui.audio.clone();
        // The links other programs made to the device's ports come back with the reopen (native
        // JACK); what did not is said by the caller.
        self.audio_devices.link_note = None;
        self.audio_devices.link_note = if let Some(f) = &mut self.audio_devices.fake {
            let trace = std::rc::Rc::clone(&f.trace);
            let note = crate::audio_connection::replace(&mut f.connection, &mut f.input, || {
                crate::audio_connection::FakeConnection::new(cfg.clone(), trace)
            })?;
            f.reopened.push(cfg);
            note
        } else {
            let session = self.engine.session_arc();
            let note = crate::audio_connection::replace(&mut self.player, &mut self.recorder, || open(session, &cfg))?;
            let _ = self.admit(super::Cause::OldPlayerRetired);
            note
        };
        // Audio Devices shows it on every reopen path (Apply rebuilds the notes with it again).
        if let Some(note) = &self.audio_devices.link_note {
            self.audio_devices.notes.push(note.clone());
        }
        // The new device's table is composed with its input before that input is attached.
        self.io_adopt = true;
        if self.engine.session().needs_live_input() {
            self.ensure_input();
        }
        self.audio_devices.begin_verification();
        self.say_opened(before);
        Ok(captured)
    }

    /// The line shown while it asks for the device, and what it says of a recording.
    fn reconnect_asked(&self) -> Option<(String, Option<String>)> {
        let line = self.status.message().map(|message| message.text.clone())?;
        let recording = self.ended_recording();
        let asks = [RECONNECT_OR_RESTART, PLUG_IN, PLUG_IN_INPUT, RECONNECT].iter().any(|remedy| line.contains(remedy));
        (asks || recording.is_some()).then_some((line, recording))
    }

    /// The line that asked for the device (`before`), if it is still there, names the one that opened, which
    /// need not be the same; what it says of a recording stays. A reopen the musician asked for, and the
    /// one after a driver reset, say more in its place. The silent device a failed open leaves is none.
    fn say_opened(&mut self, before: Option<(String, Option<String>)>) {
        let Some((line, recording)) = before else { return };
        let Some(name) = self.player.as_ref().filter(|p| !p.silent).map(|p| p.device_name.clone()) else { return };
        if self.status.message().is_some_and(|message| message.text == line) {
            self.say_reopened(recording, format!("Audio device open: {name}."));
        }
    }
}

/// Said when a reopen could not take the plug-ins' live state and used the document's.
const STATE_FROM_DOCUMENT: &str = "Audio recovered from the document state; live plug-in state was unavailable after the audio fault.";

/// The status line when a driver reset (or a driver that stopped calling back) stops the device
/// and the app reopens it: what happened, and what is done about it.
fn reopen_note(reopen: &transit_playback::reopen::Reopener, recording: Option<&str>, playing: bool) -> (String, String) {
    let what = reopen.cause().map_or("driver reset", ReopenCause::text);
    let next = if reopen.gave_up() {
        format!("The device did not reopen after {} attempts; use Audio › Reconnect Device.", transit_playback::reopen::REOPEN_ATTEMPTS)
    } else {
        "Reopening the device.".to_owned()
    };
    let what = if let Some(kept) = recording {
        format!("Recording ended: {what}. {kept}")
    } else if playing {
        format!("Playback stopped: {what}.")
    } else {
        let mut what = what.to_owned();
        if let Some(first) = what.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        format!("{what}.")
    };
    (what, next)
}
