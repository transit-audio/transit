//! System Audio beside the Player's output: whether the pair of a live input is heard
//! ([`crate::system_audio::monitoring`]).
//!
//! The Player knows the render endpoint its output stream opened; a live input knows the render
//! endpoint its loopback capture records. The answer is made here, on the control thread, every
//! time a live input is handed to this output ([`Player::set_input`], the one way an input reaches
//! the plan) and when the Player opens or hands out an input, and it is published to the input's
//! ring for the audio thread. An input this Player never judged stays not heard.
use super::*;
use crate::system_audio::{Monitoring, monitoring};

impl Player {
    /// Decide whether `input`'s System Audio pair is heard beside this Player's output, and
    /// publish it to the ring. Returns the answer. An input without the pair is left as it is.
    pub(super) fn judge_system_audio(&self, input: &record::InputRing) -> Monitoring {
        // No stream: the session runs on the silent clock, and there is no output to compare.
        let answer = if self.stream.is_none() { Monitoring::NoOutput } else { monitoring(self.output_endpoint.as_ref(), input.system_capture()) };
        if input.system_channel().is_some() {
            if answer != input.system_monitoring() {
                match answer {
                    Monitoring::Heard => log::info!("System Audio records another output than the session plays to: monitored as any input"),
                    Monitoring::OwnOutput => log::info!("System Audio records the output the session plays to: recorded, not monitored"),
                    Monitoring::Unknown => {
                        log::info!("System Audio: it cannot be told which output it records beside this session's: recorded, not monitored")
                    }
                    Monitoring::AsioSession => log::info!(
                        "System Audio: the session plays through an ASIO driver, which does not say which output it reaches: recorded, not monitored"
                    ),
                    Monitoring::NoOutput => log::info!("System Audio: no audio output is open: recorded, not monitored"),
                    Monitoring::NotChecked => {}
                }
            }
            input.set_system_monitoring(answer);
        }
        answer
    }
}
