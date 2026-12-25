//! What the musician asks for while the audio output is dead (#846): the session is saved, and what needs
//! the audio side is refused with the device's name and the remedy.

use super::*;

/// Said of a save that could not read the hosted plug-ins, or the frozen audio of a device, after
/// "Session saved." and what else the save says.
pub(crate) const SAVED_WITH_STORED_STATES: &str = "The audio device has stopped. Recent changes to plug-in settings may not have been saved.";

/// The same in the save question, before the save.
pub(crate) const SAVES_STORED_STATES: &str = "The audio device has stopped. Recent changes to plug-in settings may not be saved.";

/// The line of a save that kept the plug-in states stored last; `notes`: what else the save says.
pub(crate) fn saved_with_stored_states(notes: Option<&str>) -> String {
    let notes = notes.map_or_else(String::new, |notes| format!("{}. ", notes.trim_end_matches('.')));
    format!("Session saved. {notes}{SAVED_WITH_STORED_STATES}")
}

impl StudioApp {
    /// The plug-ins' states for a save, an autosave at the close or the save question
    /// ([`Self::capture_states_checked`]). A dead output refuses none of them: the document is all here.
    /// The plug-ins still are too, and are read while the audio side had exactly this document; after an
    /// edit since, which of them belongs to which slot is not known, and the states stored last stand.
    /// True: they do, and the session has some ([`SAVED_WITH_STORED_STATES`]).
    ///
    /// What the reads were refused with does not stay for the end of the frame: a save that took the
    /// document as it is was not refused, and one that was says so itself. An earlier error does.
    pub(crate) fn capture_for_save(&mut self, recheck: bool) -> Result<bool, String> {
        let earlier = self.player_requests.hold_errors();
        let read = self.read_for_save(recheck);
        self.player_requests.put_back(earlier);
        read
    }

    fn read_for_save(&mut self, recheck: bool) -> Result<bool, String> {
        let line = self.status.clone();
        if !self.player.as_ref().is_some_and(Player::faulted) {
            let Err(error) = self.capture_states_checked(recheck) else { return Ok(false) };
            if !self.output_stopped() {
                return Err(error);
            }
            self.status = line.clone();
        }
        if self.preserve_audio_state().unwrap_or(false) {
            return Ok(false);
        }
        self.status = line;
        // A session opened on the dead output never had a plug-in running that could have changed.
        if self.restore_pending {
            return Ok(false);
        }
        let device = |i: &transit_model::Insert| {
            transit_mix::is_third_party(&i.plugin)
                || matches!(i.plugin.as_str(), "texture" | "texture_synth") && i.params.get("freeze").is_some_and(|v| *v >= 0.5)
        };
        Ok(self.engine.session().tracks.iter().any(|t| {
            t.instrument.as_ref().is_some_and(device)
                || t.mixer.inserts.iter().flatten().any(device)
                || t.midi_effects.iter().any(transit_model::MidiEffectSlot::is_hosted)
        }))
    }

    /// A question that offers to save is about to show, and what it says of the plug-in states is not
    /// known yet: the session had an automation pass to finish, which edits it, or a render that plays
    /// it runs. Such a render started from exactly the document the plug-ins belong to, and nothing
    /// edits it until it ends: the save after it is cancelled reads them, and nothing is read into the
    /// session under it.
    pub(crate) fn look_for_stored_states(&mut self) {
        if self.player_requests.saves_stored_states.is_some() {
            return;
        }
        if self.output_stopped() && !self.renders_the_document() {
            let _ = self.unsaved_changes();
        } else {
            self.player_requests.saves_stored_states = Some(false);
        }
    }

    /// The sentence a question that offers to save ends with, where a save would keep stored states.
    pub(crate) fn stored_states_sentence(&self) -> Option<&'static str> {
        (self.player_requests.saves_stored_states == Some(true)).then_some(SAVES_STORED_STATES)
    }

    /// The output is dead, or has sent no block for too long: at rest nothing calls that dead, and no edit
    /// reaches it.
    pub(crate) fn output_stopped(&self) -> bool {
        let now = self.watch_now();
        self.player.as_ref().is_some_and(|p| p.faulted() || !(p.delivers_at(now) || p.unconfirmed_at(now)))
    }

    /// The live plug-in states for a reopen of the device ([`Self::preserve_audio_state`]). An output that
    /// has stopped will not take the edits it still owes: the document's states stand (false), and the
    /// reopen goes on.
    pub(super) fn read_for_reopen(&mut self) -> Result<bool, String> {
        let (line, earlier) = (self.status.clone(), self.player_requests.hold_errors());
        let read = self.preserve_audio_state();
        self.player_requests.put_back(earlier);
        if read.is_err() && self.output_stopped() {
            self.status = line;
            return Ok(false);
        }
        read
    }

    /// Says which device is dead and what to do, when the audio side is lost and the host knows why, in
    /// place of the diagnostic the runtime refused the call with.
    pub(crate) fn say_dead_output(&mut self) {
        if self.dead_refusal().is_some()
            && let Some(line) = self.dead_line()
        {
            self.player_requests.drop_fault();
            self.status.set(line);
        }
    }

    /// Why nothing that needs the audio side can run, while it is lost.
    pub(crate) fn dead_refusal(&self) -> Option<String> {
        let lost = self.player.as_ref().is_some_and(|p| self.lifecycle.faulted || p.faulted());
        lost.then(|| self.fault_refusal())
    }

    /// The text of a command's refusal by the faulted runtime: the dead device's, once it is known.
    pub(crate) fn fault_refusal(&self) -> String {
        self.dead_line().unwrap_or_else(|| transit_playback::PlayerError::Faulted.to_string())
    }

    /// The dead output's line, or that the device is being reopened.
    fn dead_line(&self) -> Option<String> {
        self.player_requests.dead_output.clone().or_else(|| self.reopening_text())
    }

    /// The plug-ins' states for a command that renders or copies them ([`Self::capture_plugin_states`]).
    /// Refused where the command is, on the status line: a dead output with its name and the remedy.
    pub(crate) fn capture_for_command(&mut self) -> Result<(), String> {
        let Err(error) = self.capture_plugin_states() else { return Ok(()) };
        let why = self.dead_refusal().unwrap_or(error);
        self.player_requests.drop_fault();
        self.status.set(&why);
        Err(why)
    }
}
