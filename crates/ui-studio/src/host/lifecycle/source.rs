//! ADR 0043 slice 1 groundwork: the typed ingress of the selected sync source's transport
//! messages, up to but not including lifecycle admission (ADR 0043 sections 1, 2 and 6).
//!
//! Pure data and pure functions. Nothing in the app calls them yet: the MIDI transport buttons
//! still decode every message through `midi_transport::decode` and dispatch it as a local control.
//! Slice 1's activation routes the selected source's Start, Continue, Stop and Song Position
//! Pointer through [`decode`], [`SelectedSource::check`] and the selected-source matrix
//! (slice 1 groundwork as well) instead, exactly once and never also through the button path.
//!
//! What is here:
//! - [`decode`]: a complete transport envelope's bytes to a [`SourceMessage`]. The input parser
//!   (`transit_midi_io`) already strips real-time bytes out of a Song Position Pointer and never
//!   publishes an incomplete one (it counts it as malformed); [`decode`] still refuses every
//!   envelope that is not exactly one of the four messages, so a malformed one is ignored here too.
//! - [`SourceEvent`]: a decoded message with the identities ingress validation checks. The source
//!   generation, the port opening and its offered sequence are kept apart from the session reset
//!   generation, the Player's runtime and action identities, the applied transport epoch and the
//!   output sync generation (record section 1: none substitutes for another).
//! - [`IngressCutoff`]: ADR 0062 section 14's `IngressCutoff { generation, offered_sequence }`.
//! - [`SelectedSource::check`]: the validation of record section 6 ("validate source/port
//!   generation, feedback eligibility and cutoff before lifecycle admission"), also run again
//!   before a held start is released (record section 2).
//! - [`followed_start_target`] and [`continue_target`]: the start positions of record section 2,
//!   resolved at admission (and, for a Park-held start, only when Park completes).

use transit_time::{Range, Samples};

/// A Song Position Pointer address: absolute sixteenths from bar 1, `0..=16383`. It never
/// acquires a session-start offset (record section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SongPosition(u16);

impl SongPosition {
    /// The largest representable address, `127 + 128 * 127`.
    pub const MAX: u16 = 16_383;

    /// The address `sixteenths`, or `None` past [`Self::MAX`].
    pub fn new(sixteenths: u16) -> Option<Self> {
        (sixteenths <= Self::MAX).then_some(Self(sixteenths))
    }

    /// The address of the two data bytes of `F2 low high`: `low + 128 * high`; `None` unless both
    /// are seven-bit data bytes.
    pub fn from_data(low: u8, high: u8) -> Option<Self> {
        (low < 0x80 && high < 0x80).then(|| Self(u16::from(low) + 128 * u16::from(high)))
    }

    /// The address in sixteenths.
    pub fn sixteenths(self) -> u16 {
        self.0
    }

    /// The address in model ticks (960 per quarter note): `240 * p` (record section 2).
    pub fn ticks(self) -> i64 {
        240 * i64::from(self.0)
    }
}

/// A transport message from the selected sync source (record section 2's table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceMessage {
    /// FA.
    Start,
    /// FB.
    Continue,
    /// FC.
    Stop,
    /// F2 low high.
    SongPosition(SongPosition),
}

/// What a complete transport envelope is to the selected-source path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decoded {
    /// One of the four selected-source messages.
    Message(SourceMessage),
    /// A transport status byte (FA, FB, FC or F2) whose message is not exactly complete:
    /// counted and ignored (record section 2).
    Malformed,
    /// Anything else (MMC, a learned note or controller, Clock): not a selected-source message.
    /// Such messages keep the button path; Clock has its own lane (record section 6).
    Other,
}

/// Decode the complete wire bytes of one transport envelope (`TransportEnvelope::message`).
pub fn decode(bytes: &[u8]) -> Decoded {
    match bytes {
        [0xfa] => Decoded::Message(SourceMessage::Start),
        [0xfb] => Decoded::Message(SourceMessage::Continue),
        [0xfc] => Decoded::Message(SourceMessage::Stop),
        [0xf2, low, high] => SongPosition::from_data(*low, *high).map_or(Decoded::Malformed, |p| Decoded::Message(SourceMessage::SongPosition(p))),
        [0xf2 | 0xfa..=0xfc, ..] => Decoded::Malformed,
        _ => Decoded::Other,
    }
}

/// A decoded selected-source message with the identities ingress validation checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceEvent {
    /// The source selection the message was received under; a source change starts a new one.
    pub source_generation: u64,
    /// The port opening the message arrived on (`ButtonEvent::generation`); reopening a port
    /// starts a new opening with its own sequence domain.
    pub port_generation: u64,
    /// The offered sequence within that opening (`TransportEnvelope::seq`).
    pub seq: u64,
    /// The arrival stamp from the shared MIDI host origin (`TransportEnvelope::host_arrival_ns`).
    pub arrival_ns: u64,
    pub message: SourceMessage,
}

/// The ingress cutoff (ADR 0062 section 14): every offer of the port opening `generation` with a
/// sequence before `offered_sequence` is cancelled. `offered_sequence` is the opening's exclusive
/// cutoff (`transit_midi_io::InputBoundary::cutoff`, a `SeqCutoff`); `u64::MAX` covers every offer
/// of that opening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IngressCutoff {
    pub generation: u64,
    pub offered_sequence: u64,
}

impl IngressCutoff {
    /// The offer `seq` of the opening `port_generation` is cancelled by this cutoff. Another
    /// opening's offers are not compared: a sequence means nothing outside its own opening.
    pub fn cancels(&self, port_generation: u64, seq: u64) -> bool {
        port_generation == self.generation && seq < self.offered_sequence
    }
}

/// The selected sync source as ingress validation sees it, supplied by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectedSource {
    /// The current source selection.
    pub source_generation: u64,
    /// The selected port's current opening.
    pub port_generation: u64,
    /// The latest cutoff captured for that opening, if any.
    pub cutoff: Option<IngressCutoff>,
    /// The port's Transport buttons switch: off ignores its transport messages in either path
    /// (record section 2).
    pub transport_buttons: bool,
    /// The caller's feedback guard suppresses this input (record section 5).
    pub feedback_suspended: bool,
}

/// Why ingress validation refused a selected-source message before admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ineligible {
    /// No source is selected.
    NoSource,
    /// Received under an older (or another) source selection.
    StaleSource,
    /// Received on another opening than the selected port's current one.
    OtherOpening,
    /// The port's Transport buttons switch is off.
    ButtonsOff,
    /// The feedback guard suppresses the port.
    FeedbackSuspended,
    /// Cancelled by the ingress cutoff.
    Cancelled,
}

impl SelectedSource {
    /// Validate `event` against the current selection: source generation, port opening, the
    /// buttons switch, feedback eligibility and the cutoff, in that order (the first that fails is
    /// reported). Run before lifecycle admission and again before a held start is released.
    pub fn check(selected: Option<&Self>, event: &SourceEvent) -> Result<(), Ineligible> {
        let Some(s) = selected else { return Err(Ineligible::NoSource) };
        if event.source_generation != s.source_generation {
            return Err(Ineligible::StaleSource);
        }
        if event.port_generation != s.port_generation {
            return Err(Ineligible::OtherOpening);
        }
        if !s.transport_buttons {
            return Err(Ineligible::ButtonsOff);
        }
        if s.feedback_suspended {
            return Err(Ineligible::FeedbackSuspended);
        }
        if s.cutoff.is_some_and(|c| c.cancels(event.port_generation, event.seq)) {
            return Err(Ineligible::Cancelled);
        }
        Ok(())
    }
}

/// A followed Start's target (record section 2, decided by delegation): the effective cycle's
/// start when that start is at or after bar 1 (sample zero), otherwise bar 1; bar 1 without an
/// effective cycle. `effective_cycle` is `wanted_loop()`: the cycle with its start floored at the
/// current `Session::start()`, or `None` when Cycle is off or the range is empty. The cycle itself
/// is retained unchanged, never trimmed to bar 1.
pub fn followed_start_target(effective_cycle: Option<Range>) -> Samples {
    effective_cycle.map_or(0, |cycle| cycle.start.max(0))
}

/// A followed Continue's target (record section 2): the retained position resolved at admission,
/// floored at the current `Session::start()`. It may be before bar 1.
pub fn continue_target(retained: Samples, session_start: Samples) -> Samples {
    retained.max(session_start)
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod source_tests;
