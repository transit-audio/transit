//! The live input beside the Player's output: what of it is heard.
//!
//! Every input reaches the plan through this Player ([`Player::set_input`]), and is judged first:
//! the System Audio pair by the endpoints ([`Player::judge_system_audio`]), and the input itself
//! where it may carry the computer's own playback ([`crate::input_source`]). Each judgment is a new
//! connection of the input, so what the user turned on for the open input ends with it.
use super::*;

impl Player {
    /// Judge `input` beside this Player's output, before anything can read it here.
    pub(super) fn judge_input(&self, input: &record::InputRing) {
        input.connect_input(self.output_endpoint.as_ref());
        self.judge_system_audio(input);
    }

    /// End what the user turned on for the input feeding the plan (a session is loaded).
    pub(super) fn end_input_choice(&self) {
        if let Ok(ring) = self.plan_ring.try_borrow()
            && let Some(ring) = ring.as_ref()
        {
            ring.connect_input(self.output_endpoint.as_ref());
        }
    }
}
