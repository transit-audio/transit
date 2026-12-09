//! Tempo is fixed while a take is engaged or a real-time render runs (ADR 0066 rule 1.10,
//! installment T1). The pass clock, the MIDI journal, the lap cuts and recovery place a take by a
//! linear sample clock from its latch, and a real-time render fails when the position jumps, so a
//! document change that changes the tempo map is refused while the host's capabilities say a
//! record operation is engaged (count-in and a pending Record included) or a real-time render
//! runs.
//!
//! The guard compares maps, not commands: [`Engine::execute`] checks the document after the
//! command ran and rolls the whole change back (the map, the retimed clips, loop and selections,
//! with no undo step and no journal entry), so a typed tempo, a wheel or drag step, a tempo
//! operation, an import or paste that brings a map and a control-protocol command are all
//! covered. Undo and redo check the document they would bring back before they touch the history.
//! Replacing the session (new, open, close, revert: the saved snapshot is replaced with the
//! document) is not a tempo edit. Only the tempo events count: a meter change leaves the
//! sample-to-tick mapping alone (ADR 0066 section 3) and is not refused.

use crate::{Engine, EngineError};
use transit_model::Session;
use transit_time::TempoMap;

/// What a refused tempo change says while a take is engaged (ADR 0066 rule 1.10).
pub const TEMPO_LOCKED_RECORDING: &str = "Tempo can't change while recording. Stop recording first.";
/// What a refused tempo change says while a real-time render runs (ADR 0066 rule 1.10).
pub const TEMPO_LOCKED_RENDERING: &str = "Tempo can't change while a render is running.";

/// Why the tempo map is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TempoLock {
    /// A record operation is engaged: Record pending, the count-in, waiting for clock, recording,
    /// or a take-safe locate's stop before it resumes recording.
    Recording,
    /// A real-time render runs.
    Rendering,
}

impl TempoLock {
    /// The status text of the refusal.
    pub fn text(self) -> &'static str {
        match self {
            TempoLock::Recording => TEMPO_LOCKED_RECORDING,
            TempoLock::Rendering => TEMPO_LOCKED_RENDERING,
        }
    }
}

impl Engine {
    /// What holds the tempo map now, read from the capabilities the host published.
    pub fn tempo_lock(&self) -> Option<TempoLock> {
        let c = self.capabilities();
        if c.record_engaged {
            Some(TempoLock::Recording)
        } else if c.rendering {
            Some(TempoLock::Rendering)
        } else {
            None
        }
    }

    /// The refusal for a change of the document from `from` to `to`, if it changes the tempo map
    /// while the map is held.
    pub(crate) fn tempo_change_refused(&self, from: &Session, to: &Session) -> Option<EngineError> {
        self.tempo_map_refused(&from.tempo, &to.tempo)
    }

    /// The refusal for a tempo command that has just changed the document's map from `old`,
    /// checked before it retimes anything: while the map is held the lock decides first, so a step
    /// that would also squeeze a clip or loop away says the lock's text (once per gesture), not
    /// the squeeze. The check after the command stays for everything else.
    pub(crate) fn tempo_command_refused(&self, old: &TempoMap) -> Option<EngineError> {
        self.tempo_map_refused(old, &self.doc.tempo)
    }

    fn tempo_map_refused(&self, from: &TempoMap, to: &TempoMap) -> Option<EngineError> {
        let lock = self.tempo_lock()?;
        (from.tempos() != to.tempos()).then_some(EngineError::TempoLocked { lock, again: false })
    }

    /// The refusal of the next Undo (`redo` false) or Redo, if the document it would bring back
    /// has another tempo map while the map is held. Checked before the history is touched.
    pub(crate) fn history_tempo_refused(&self, redo: bool) -> Option<EngineError> {
        let target = if redo { self.redo_doc() } else { self.undo_doc() }?;
        self.tempo_change_refused(&self.doc, target)
    }

    /// A merged gesture's refusal is said once: every later refused step of the gesture `key`
    /// comes back marked `again`, so a wheel scroll or a drag says it once, not once per step.
    pub(crate) fn tempo_refusal_once(&mut self, err: EngineError, key: &str) -> EngineError {
        match err {
            EngineError::TempoLocked { lock, .. } => {
                let again = self.tempo_refused.as_deref() == Some(key);
                if !again {
                    self.tempo_refused = Some(key.to_string());
                }
                EngineError::TempoLocked { lock, again }
            }
            other => other,
        }
    }
}

#[cfg(test)]
#[path = "tempo_lock_tests.rs"]
mod tempo_lock_tests;
