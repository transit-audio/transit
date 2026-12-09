//! The Player's transport commands: play, loop, locate, record on and off, stop, notes off and auditioned notes.
use super::*;

impl Player {
    pub fn play(&self, from: Samples, end: Option<Samples>, looped: Option<Range>) -> Result<action_lane::Sequence, PlayerError> {
        self.owner()?.send_action(Command::Play { from, end, looped }, true)
    }

    /// A local start (the transport's own Play, not one following a MIDI device or a command): while
    /// a MIDI output sends idle clock on a grid in this runtime's device frames, the start is prepared
    /// on that grid (ADR 0043 section 5, installment 2b): the callback presents `from` so that its
    /// first clock crossing falls on a grid crossing a preparation lead ahead, at most that lead plus
    /// one clock period later than it would otherwise start. Otherwise as [`Self::play`].
    pub fn play_local(&self, from: Samples, end: Option<Samples>, looped: Option<Range>) -> Result<action_lane::Sequence, PlayerError> {
        let command = match self.grid_start(from) {
            Some(align) => Command::PlayAligned { from, end, looped, align },
            None => Command::Play { from, end, looped },
        };
        self.owner()?.send_action(command, true)
    }

    /// Where a start from `from` is prepared on the MIDI idle clock's grid, if a MIDI output sends
    /// idle clock on this runtime's device frames.
    fn grid_start(&self, from: Samples) -> Option<crate::player::midi_out::sync::StartAlign> {
        let hint = self.midi.try_borrow().ok()?.as_ref()?.sync_grid_hint()?;
        let runtime = self.applied.try_borrow().ok()?.as_ref()?.runtime();
        if hint.runtime != runtime {
            return None;
        }
        let map = self.owner.try_borrow().ok()?.as_ref()?.newest_map()?;
        crate::player::midi_out::sync::start_alignment(&hint, &map, from)
    }
    /// Retarget (or clear) the loop of a running transport without moving the playhead (#81). The
    /// callback adopts it at its next block boundary: a playhead before the new end wraps there,
    /// one past it plays on, and `None` plays through. It is transport state, not tied to a
    /// document: Cycle and region edits are document edits, so the snapshot that was latest when
    /// this was sent is routinely superseded by the edit's own, which must not cancel it. It still
    /// lands after any Play or Locate sent before it.
    pub fn set_loop(&self, looped: Option<Range>) -> Result<action_lane::Sequence, PlayerError> {
        #[cfg(feature = "test-hooks")]
        self.test_refusal(drain::TestRefusal::SetLoop)?;
        self.owner()?.send_action(Command::SetLoop(looped), false)
    }
    pub fn locate(&self, at: Samples) -> Result<action_lane::Sequence, PlayerError> {
        self.cancel_record_start()?;
        self.owner()?.send_action(Command::Locate(at), true)
    }

    pub fn set_recording(&self, on: bool) -> Result<action_lane::Sequence, PlayerError> {
        if !on {
            self.cancel_record_start()?;
            #[cfg(feature = "test-hooks")]
            self.test_refusal(drain::TestRefusal::RecordOff)?;
        }
        self.owner()?.send_action(Command::Recording(on), false)
    }
    pub fn stop(&self) -> Result<action_lane::Sequence, PlayerError> {
        self.cancel_record_start()?;
        #[cfg(feature = "test-hooks")]
        self.test_refusal(drain::TestRefusal::Stop)?;
        let mut owner = self.owner()?;
        if let Some(midi) = &*self.midi.try_borrow().map_err(|_| PlayerError::Busy)? {
            midi.cutoff(&mut owner)?;
            midi.panic_outputs();
        }
        owner.stop()
    }
    pub fn all_notes_off(&self) -> Result<action_lane::Sequence, PlayerError> {
        #[cfg(feature = "test-hooks")]
        self.test_refusal(drain::TestRefusal::Release)?;
        let mut owner = self.owner()?;
        if let Some(midi) = &*self.midi.try_borrow().map_err(|_| PlayerError::Busy)? {
            midi.cutoff(&mut owner)?;
            midi.panic_outputs();
        }
        owner.all_notes_off()
    }
    pub fn note(&self, track: TrackId, pitch: u8, velocity: u8) -> Result<action_lane::Sequence, PlayerError> {
        if pitch > 127 || velocity > 127 {
            return Err(PlayerError::InvalidNote);
        }
        let mut owner = self.owner()?;
        let token = self.audition.ok_or(PlayerError::Faulted)?;
        if !owner.source_admitted(token) {
            return Err(PlayerError::Faulted);
        }
        let target = owner.binding(track, transit_mix::INSTRUMENT_SLOT).ok_or(PlayerError::NoInstrument)?;
        let sequence = self.arrival.get().checked_add(1).ok_or(PlayerError::SequenceExhausted)?;
        self.arrival.set(sequence);
        let message = if velocity == 0 {
            Message::NoteOff { key: pitch, velocity: 0, id: NoteId::NONE }
        } else {
            Message::NoteOn { key: pitch, velocity, id: NoteId::NONE }
        };
        owner.send_note(
            Command::Note(InstrumentEvent {
                engine: self.epoch,
                target,
                due: Due::Next,
                transport: None,
                source: Source { port: token.port(), channel: 0, generation: token.generation() },
                message,
                arrival: Arrival { host_ns: self.origin.now_ns().unwrap_or(0), sequence },
            }),
            if velocity == 0 { action_lane::NoteKind::Off } else { action_lane::NoteKind::On },
        )
    }
}
