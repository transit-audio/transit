//! What the musician asks for while the audio output is dead (#846): what needs the audio side is refused
//! with the device's name and the remedy.

use super::*;

impl StudioApp {
    /// Says which device is dead and what to do, when the audio output is.
    pub(crate) fn say_dead_output(&mut self) {
        if let Some(line) = &self.player_requests.dead_output {
            self.status.set(line);
        }
    }

    /// The text of a command's refusal by the faulted runtime: the dead device's, once it is known.
    pub(super) fn fault_refusal(&self) -> String {
        self.player_requests.dead_output.clone().unwrap_or_else(|| transit_playback::PlayerError::Faulted.to_string())
    }

    /// The plug-ins' states for a command that renders or copies them ([`Self::capture_plugin_states`]).
    /// Refused where the command is, on the status line: a dead output with its name and the remedy.
    pub(crate) fn capture_for_command(&mut self) -> Result<(), String> {
        let Err(error) = self.capture_plugin_states() else { return Ok(()) };
        let why = self.player_requests.dead_output.clone().unwrap_or(error);
        self.status.set(&why);
        Err(why)
    }
}
