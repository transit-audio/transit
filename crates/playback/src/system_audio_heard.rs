//! Whether System Audio is heard: a loopback capture of the output the session plays to returns
//! everything the session plays, so monitoring it would play the output back into itself, at the
//! gain of whatever it is routed through. Such a capture is recorded and metered, never played.
//!
//! **The rule** ([`monitoring`]). System Audio is heard only when both endpoints are known and
//! they differ: the render endpoint the session's output stream opened and the render endpoint the
//! loopback stream records, each as its own open resolved it, in the same audio system (endpoint
//! identifiers of two systems cannot be compared). In every other case it is not heard: the same
//! endpoint, an endpoint either open did not name, or a session on a system whose devices cannot be
//! matched to a loopback endpoint (an ASIO driver does not say which endpoint it plays through).
//! An output opened through a backend that names devices by display name, not by the system's
//! own endpoint identifier, is an endpoint that open did not name.
//!
//! **One endpoint per session.** A session opens one output device: Main, every extra hardware
//! output, hardware send and hardware insert send are channels of that one endpoint. So the answer
//! is one fact of the open devices, not a property of a route, and it is applied where the live
//! input enters the mix: the pair's samples do not reach the mix's input at all, whatever is
//! routed from it.
//!
//! **A changing default.** Neither stream follows the system's default output while it runs: each
//! resolved "the default" to one endpoint when it opened, and the two opens are at different
//! times. The identifiers compared are those resolved endpoints, never the configured names, so
//! "default" on both sides is the same endpoint only when both opens found the same default. The
//! answer is made again whenever a live input is handed to an output.
//!
//! Control-thread code.

/// A render endpoint as an open resolved it: the audio system and the endpoint's identifier in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderEndpoint {
    /// The audio system's name ("WASAPI", "ASIO", ...).
    pub system: String,
    /// The endpoint's stable identifier within that system.
    pub id: String,
}

impl RenderEndpoint {
    pub fn new(system: &str, id: &str) -> Self {
        Self { system: system.to_owned(), id: id.to_owned() }
    }
}

/// Whether the System Audio pair of a live input is heard, and why not when it is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub enum Monitoring {
    /// It cannot be told whether the capture records the output the session plays to: recorded and
    /// metered, not heard. The state of every input until an output has judged it.
    #[default]
    Unknown,
    /// The capture records the output the session plays to: recorded and metered, not heard.
    OwnOutput,
    /// The capture records another output than the session plays to: heard as any input.
    Heard,
}

impl Monitoring {
    pub fn heard(self) -> bool {
        self == Monitoring::Heard
    }
}

/// The rule (see the module): what becomes of a loopback capture of `captured` in a session that
/// plays to `output`. `None` is an endpoint its open did not name.
pub fn monitoring(output: Option<&RenderEndpoint>, captured: Option<&RenderEndpoint>) -> Monitoring {
    let (Some(output), Some(captured)) = (output, captured) else { return Monitoring::Unknown };
    if output.id.is_empty() || captured.id.is_empty() || !output.system.eq_ignore_ascii_case(&captured.system) {
        return Monitoring::Unknown;
    }
    // Identifiers that differ only in letter case are taken as one endpoint.
    if output.id.eq_ignore_ascii_case(&captured.id) { Monitoring::OwnOutput } else { Monitoring::Heard }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wasapi(id: &str) -> RenderEndpoint {
        RenderEndpoint::new("WASAPI", id)
    }

    #[test]
    fn a_capture_of_the_sessions_own_output_is_never_heard() {
        let speakers = wasapi("{0.0.0.00000000}.{speakers}");
        assert_eq!(monitoring(Some(&speakers), Some(&speakers)), Monitoring::OwnOutput);
        assert_eq!(
            monitoring(Some(&speakers), Some(&wasapi("{0.0.0.00000000}.{SPEAKERS}"))),
            Monitoring::OwnOutput,
            "letter case is not a difference"
        );
        assert!(!Monitoring::OwnOutput.heard());
    }

    #[test]
    fn a_capture_of_another_output_of_the_same_system_is_heard() {
        let (speakers, interface) = (wasapi("{0.0.0.00000000}.{speakers}"), wasapi("{0.0.0.00000000}.{interface}"));
        assert_eq!(monitoring(Some(&interface), Some(&speakers)), Monitoring::Heard);
        assert!(Monitoring::Heard.heard());
    }

    #[test]
    fn an_endpoint_that_cannot_be_identified_is_taken_as_the_same_one() {
        let speakers = wasapi("{0.0.0.00000000}.{speakers}");
        for (output, captured, why) in [
            (None, Some(&speakers), "no output endpoint (the silent device, or an open that named none)"),
            (Some(&speakers), None, "the loopback stream did not say what it records"),
            (None, None, "neither side is known"),
        ] {
            assert_eq!(monitoring(output, captured), Monitoring::Unknown, "{why}");
        }
        assert_eq!(monitoring(Some(&wasapi("")), Some(&speakers)), Monitoring::Unknown, "an empty output identifier");
        assert_eq!(monitoring(Some(&speakers), Some(&wasapi(""))), Monitoring::Unknown, "an empty capture identifier");
        assert_eq!(monitoring(Some(&wasapi("")), Some(&wasapi(""))), Monitoring::Unknown, "two empty identifiers are not a known endpoint");
        assert!(!Monitoring::Unknown.heard() && !Monitoring::default().heard(), "the state before any answer is not heard");
    }

    #[test]
    fn a_session_on_another_audio_system_cannot_be_matched_to_the_captured_endpoint() {
        // An ASIO driver's name is no render endpoint identifier, and some drivers play through the
        // system mixer of an endpoint: the two cannot be told apart, so the capture is not heard.
        let driver = RenderEndpoint::new("ASIO", "Interface ASIO");
        assert_eq!(monitoring(Some(&driver), Some(&wasapi("{0.0.0.00000000}.{speakers}"))), Monitoring::Unknown);
        assert_eq!(monitoring(Some(&RenderEndpoint::new("ASIO", "same")), Some(&wasapi("same"))), Monitoring::Unknown, "equal text in two systems");
        assert_eq!(monitoring(Some(&RenderEndpoint::new("wasapi", "a")), Some(&wasapi("b"))), Monitoring::Heard, "the system's name in another case");
    }
}
