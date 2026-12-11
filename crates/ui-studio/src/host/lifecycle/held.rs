//! Held and deferred work, bounded (ADR 0062 section 4, U-3): Park holds at most one start, and a
//! newer start replaces it; Resume defers at most [`DEFERRED_LIMIT`] commands in order, and one
//! more is refused. Each entry is stamped with the reset generation current when it was held or
//! deferred, so work of an older generation is dropped rather than released (section 7, step 4).
//! A Stop, Reset, fault or the old Player's retirement empties both.
//!
//! Plain data, generic over the host's command type.

use super::types::{DEFERRED_LIMIT, Held};

/// Park's one held start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HeldStart {
    held: Option<Held>,
}

impl HeldStart {
    /// Hold `start`, replacing any held one (the replaced caller was already answered).
    pub fn hold(&mut self, start: Held) {
        self.held = Some(start);
    }

    /// Drop the held start.
    pub fn drop_held(&mut self) {
        self.held = None;
    }

    /// Take the held start for admission at Park completion, if it belongs to `generation`; one of
    /// an older reset generation is dropped and `None` returned.
    pub fn take_current(&mut self, generation: u64) -> Option<Held> {
        self.held.take().filter(|h| h.generation == generation)
    }

    pub fn get(&self) -> Option<Held> {
        self.held
    }
}

/// The 33rd deferred command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeferredFull;

/// Resume's and RecordEnding's deferred commands, in order, each with its reset generation and
/// whether it is a Record (ADR 0069 section 9.5: a second Record cancels a deferred one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deferred<C> {
    commands: Vec<(C, u64, bool)>,
}

impl<C> Default for Deferred<C> {
    fn default() -> Self {
        Self { commands: Vec::new() }
    }
}

impl<C> Deferred<C> {
    /// Defer `command`: the one checked insertion (section 4: "Every command insertion, including
    /// the remainder of a drain after a take-locate ..., uses the same checked 32-entry
    /// insertion"). A refused command comes back with the refusal, for its reply.
    pub fn defer(&mut self, command: C, generation: u64) -> Result<(), (DeferredFull, C)> {
        self.insert(command, generation, false)
    }

    /// Defer the Record `command` through the same checked insertion, marked as a Record.
    pub fn defer_record(&mut self, command: C, generation: u64) -> Result<(), (DeferredFull, C)> {
        self.insert(command, generation, true)
    }

    fn insert(&mut self, command: C, generation: u64, record: bool) -> Result<(), (DeferredFull, C)> {
        if self.commands.len() >= DEFERRED_LIMIT {
            return Err((DeferredFull, command));
        }
        self.commands.push((command, generation, record));
        Ok(())
    }

    /// A Record is deferred.
    pub fn has_record(&self) -> bool {
        self.commands.iter().any(|(_, _, record)| *record)
    }

    /// Remove the deferred Record (the first, should there be more), keeping the others in order.
    pub fn cancel_record(&mut self) {
        if let Some(i) = self.commands.iter().position(|(_, _, record)| *record) {
            self.commands.remove(i);
        }
    }

    /// Defer every command of `rest` in order through [`Deferred::defer`]; the first refused and
    /// every one after it are returned, in order, for their replies.
    pub fn defer_all(&mut self, rest: impl IntoIterator<Item = C>, generation: u64) -> Vec<C> {
        let mut refused = Vec::new();
        for command in rest {
            if !refused.is_empty() {
                refused.push(command);
            } else if let Err((DeferredFull, command)) = self.defer(command, generation) {
                refused.push(command);
            }
        }
        refused
    }

    /// Discard every deferred command.
    pub fn discard(&mut self) {
        self.commands.clear();
    }

    /// Release the deferred commands of `generation`, in order; older ones are dropped.
    pub fn release(&mut self, generation: u64) -> Vec<C> {
        std::mem::take(&mut self.commands).into_iter().filter(|(_, g, _)| *g == generation).map(|(c, _, _)| c).collect()
    }

    pub fn len(&self) -> usize {
        self.commands.len()
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// The deferred commands, in order.
    pub fn commands(&self) -> impl Iterator<Item = &C> {
        self.commands.iter().map(|(c, _, _)| c)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use crate::host::lifecycle::StartCommand;

    #[test]
    fn a_newer_start_replaces_the_held_one_and_an_older_generation_is_dropped() {
        let mut h = HeldStart::default();
        h.hold(Held { start: StartCommand::Play, generation: 1 });
        h.hold(Held { start: StartCommand::Record, generation: 1 });
        assert_eq!(h.get(), Some(Held { start: StartCommand::Record, generation: 1 }));
        assert_eq!(h.take_current(1), Some(Held { start: StartCommand::Record, generation: 1 }));
        assert_eq!(h.get(), None);
        h.hold(Held { start: StartCommand::Play, generation: 1 });
        assert_eq!(h.take_current(2), None, "held work of an older reset generation is dropped");
        assert_eq!(h.get(), None);
    }

    #[test]
    fn the_thirty_third_deferred_command_is_refused() {
        let mut d = Deferred::default();
        for i in 0..DEFERRED_LIMIT {
            d.defer(i, 0).unwrap();
        }
        assert_eq!(d.defer(99, 0), Err((DeferredFull, 99)));
        assert_eq!(d.len(), DEFERRED_LIMIT);
        assert_eq!(d.release(0), (0..DEFERRED_LIMIT).collect::<Vec<_>>());
        assert!(d.is_empty());
    }

    #[test]
    fn a_drain_remainder_uses_the_same_bound() {
        let mut d = Deferred::default();
        for i in 0..30 {
            d.defer(i, 0).unwrap();
        }
        assert_eq!(d.defer_all([30, 31, 32, 33], 0), vec![32, 33]);
        assert_eq!(d.len(), DEFERRED_LIMIT);
    }

    #[test]
    fn a_cancelled_record_leaves_the_other_deferred_commands_in_order() {
        let mut d = Deferred::default();
        d.defer("play", 0).unwrap();
        assert!(!d.has_record());
        d.defer_record("record", 0).unwrap();
        d.defer("locate", 0).unwrap();
        assert!(d.has_record());
        d.cancel_record();
        assert!(!d.has_record());
        assert_eq!(d.release(0), vec!["play", "locate"]);
    }

    #[test]
    fn release_drops_commands_of_an_older_generation_and_discard_empties() {
        let mut d = Deferred::default();
        d.defer("old", 1).unwrap();
        d.defer("new", 2).unwrap();
        assert_eq!(d.release(2), vec!["new"]);
        d.defer("x", 2).unwrap();
        d.discard();
        assert!(d.is_empty());
    }
}
