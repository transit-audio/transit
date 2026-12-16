//! The followed source's messages (ADR 0043 section 2, as amended 2026-12-05 and 2026-12-06;
//! amendment 2026-12-07 (2), installment 1f): while a port is followed (route `follow`), its Start,
//! Continue, Stop and Song Position go exactly once through ingress validation
//! ([`SelectedSource::check`]) and the selected-source matrix in the host's admission
//! ([`crate::host::Cause::Source`]), never through the button path and never queued behind a
//! pending Stop; its MMC and learned buttons stay local controls on the button path. While the
//! effective source's port is not followed (`pending`: the configuration in force does not yet
//! follow it) its messages are discarded on both paths (route `blocked`).
//!
//! Also here: the release of a Park-held source start (its generations, opening and cutoff checked
//! again, its target resolved only then) and the intention-based duplicate filtering of a Song
//! Position or a button Locate that replaces `midi_locate_pending` (record section 2,
//! "pending-locate equivalence"; 2026-12-06 installment 1b ruling 8).

use super::*;
use crate::host::lifecycle::{
    Col, Decoded, SelectedSource, SourceAction, SourceEvent, SourceMessage, SourceStart, StartKind, StartTargets, TransportPhase,
    spp_suppression_eligible,
};
use transit_playback::ButtonEvent;
use transit_time::Samples;

/// What dispatch does with one offered message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Path {
    /// The followed source's Start, Continue, Stop or Song Position: admission.
    Source(SourceMessage),
    /// Discarded: the effective source's port while it is not followed (`blocked`), a malformed
    /// transport message of the followed source, or one ingress validation refused.
    Discard,
    /// The button path (other ports, and the followed source's MMC and learned buttons).
    Buttons,
}

impl StudioApp {
    /// Which path `event` takes. `followed`: [`StudioApp::followed_source`], read once for the batch.
    pub(crate) fn source_path(&self, event: &ButtonEvent, followed: Option<&(SelectedSource, String)>) -> Path {
        let Some(current) = &self.midi_sync.follow.current else { return Path::Buttons };
        // The port, not its name: inputs may share a name (two ports of one device, or a missing
        // source of another backend and a current input), so the opening the message arrived on
        // is resolved to its port first. An opening the Player no longer has (closed or lost: its
        // offers are refused there anyway) fails closed when its name is the source's.
        match self.player.as_ref().and_then(|p| p.midi_input_port(event.generation)) {
            Some(key)
                if current.port.same_port(&SyncPort {
                    backend: key.backend.as_str().into(),
                    name: key.name.clone(),
                    ordinal: key.ordinal,
                    id: key.id.clone(),
                }) => {}
            Some(_) => return Path::Buttons,
            None if current.port.name == event.device => return Path::Discard,
            None => return Path::Buttons,
        }
        let decoded = crate::host::lifecycle::decode(event.raw.message());
        let Some((selected, _)) = followed else {
            // The effective source's port, not followed yet: blocked on both paths.
            return Path::Discard;
        };
        match decoded {
            Decoded::Message(message) => {
                let source = SourceEvent {
                    source_generation: selected.source_generation,
                    port_generation: event.generation,
                    seq: event.raw.seq,
                    arrival_ns: event.raw.host_arrival_ns,
                    message,
                };
                if SelectedSource::check(Some(selected), &source).is_ok() { Path::Source(message) } else { Path::Discard }
            }
            Decoded::Malformed => Path::Discard,
            // MMC, learned notes and controllers: local controls, unless the port is not followed.
            Decoded::Other if SelectedSource::check(Some(selected), &probe(selected, event)).is_ok() => Path::Buttons,
            Decoded::Other => Path::Discard,
        }
    }

    /// Admit the followed source's `message` (one source-aware lifecycle event). Returns the status
    /// line's action label when the admission submitted or held something.
    pub(crate) fn admit_source_message(&mut self, event: &ButtonEvent, message: SourceMessage, generation: u64) -> Option<&'static str> {
        let action = match message {
            SourceMessage::Start | SourceMessage::Continue => SourceAction::Start(SourceStart {
                kind: if message == SourceMessage::Start { StartKind::Start } else { StartKind::Continue },
                source_generation: generation,
                port_generation: event.generation,
                seq: event.raw.seq,
            }),
            SourceMessage::Stop => SourceAction::Stop,
            // Duplicate filtering runs inside the admission, after the drain and the refresh
            // (`Cause::Source` in `crate::host::admission`): never against a stale intention or
            // position (record section 2: the matrix first, then duplicate filtering).
            SourceMessage::SongPosition(p) => {
                let session = self.engine.session();
                SourceAction::Locate(session.tempo.tick_to_samples(p.ticks(), session.sample_rate))
            }
        };
        // A followed Stop applies its ingress cancellation cutoff before receipt delivery (record
        // section 2, amended 2026-12-05; 2026-12-06 ruling 4, in every phase): every other
        // input's offers so far, and on the source's own opening what it offered before this
        // Stop, are refused from now on, including those still in ingress.
        if message == SourceMessage::Stop
            && let Some(player) = &self.player
        {
            player.cancel_midi_buttons_at_source_stop(event.generation, event.raw.seq);
        }
        // Clock follow (rig builds only; the constant is false in every other build): under
        // Transport and Clock the audio callback starts and stops from the received unit itself.
        // The host path admits none of the source's transport instructions, so one transport has
        // one authority: a host Stop delivered a UI frame (or many) late can never stop a later
        // followed start (rig run 3, 2026-12-16).
        if transit_model::midi_sync::CLOCK_FOLLOW_AVAILABLE
            && self.ui.midi_sync.effective_source().is_some_and(|i| i.mode == transit_model::midi_sync::SyncMode::TransportAndClock)
        {
            return None;
        }
        self.midi_transport.dispatching = true;
        let result = self.admit(crate::host::Cause::Source(action));
        self.midi_transport.dispatching = false;
        let label = match message {
            SourceMessage::Start => "Play",
            SourceMessage::Continue => "Continue",
            SourceMessage::Stop => "Stop",
            SourceMessage::SongPosition(_) => "Locate",
        };
        matches!(result, Ok(crate::host::lifecycle::Disposition::Submitted | crate::host::lifecycle::Disposition::Held)).then_some(label)
    }

    /// A Park-held source start released at Park's completion (record section 2): its source
    /// generation, port opening, offered sequence and feedback eligibility checked again, then its
    /// target resolved now (Start: the effective cycle's start at or after bar 1, else bar 1;
    /// Continue: the retained position floored at the session start). `None`: it is stale and
    /// dropped.
    pub(crate) fn held_source_target(&self, start: SourceStart) -> Option<Samples> {
        let (selected, _) = self.followed_source()?;
        let message = if start.kind == StartKind::Start { SourceMessage::Start } else { SourceMessage::Continue };
        let event = SourceEvent {
            source_generation: start.source_generation,
            port_generation: start.port_generation,
            seq: start.seq,
            arrival_ns: 0,
            message,
        };
        SelectedSource::check(Some(&selected), &event).ok()?;
        let targets = StartTargets { effective_cycle: self.wanted_loop(), session_start: self.engine.session().start(), retained: self.retained() };
        Some(targets.target(start.kind))
    }

    /// A Song Position (or a button Locate) to `at` is a duplicate to suppress (record section 2,
    /// pending-locate equivalence; 2026-12-06 ruling 8). Read only inside an admission after its
    /// drain and refresh, so an intention whose receipt was waiting is retired and the position is
    /// fresh. Only in a column where suppression is
    /// eligible (never Reset or Rendering, never while the count is uncertain), never while a held
    /// start can still move the transport, and then either the effective latest position intention
    /// (the pending operation admitted last) leaves the transport at exactly `at` and no pending
    /// start can move it elsewhere first, or, with no pending position operation, a certain phase
    /// (Stopped: the retained position; Playing or Recording: the current position) is at `at`.
    /// Never against a remembered last value: SPP p, playback advancing, SPP p locates again.
    pub(crate) fn locate_duplicate(&self, at: Samples) -> bool {
        let phase = self.transport_phase();
        // Slice 1 has no clock count: nothing is uncertain yet (slice 3 adds count uncertainty).
        if !spp_suppression_eligible(Col::of(&phase), false) || self.lifecycle.held.get().is_some() {
            return false;
        }
        match self.lifecycle.requests.effective_position_intention() {
            Some(intention) => intention.intends(at) && phase != TransportPhase::StartPending,
            None => match phase {
                TransportPhase::Stopped => self.retained() == at,
                TransportPhase::Playing | TransportPhase::Recording { .. } => self.engine.transport.position == at,
                _ => false,
            },
        }
    }
}

/// A non-transport message of the followed port, checked like one: its opening, the switch,
/// feedback eligibility and the cutoff (the message kind does not matter to the check).
fn probe(selected: &SelectedSource, event: &ButtonEvent) -> SourceEvent {
    SourceEvent {
        source_generation: selected.source_generation,
        port_generation: event.generation,
        seq: event.raw.seq,
        arrival_ns: event.raw.host_arrival_ns,
        message: SourceMessage::Stop,
    }
}
