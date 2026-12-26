//! The chase of a silenced track that becomes heard while playing (ADR 0071 C2, #888): the same
//! chase as a jump's, on the port the track plays to, made smaller so the tracks beside it are left
//! alone. Nothing jumped, so:
//!
//! * only the destination channels the track wrote before the position are restored
//!   ([`PortChase::chased`]), quietly: the output skips what the port was last sent;
//! * only that track's notes wait for them ([`ExternalChase::waits`]), from the reading to the last
//!   message; another track's go out at their time, on the state the channel has then.
//!
//! A chase still pending on the port is taken over from the new position with what it had left, so
//! there is never more than one chase a port, however often a track is silenced and opened.

use super::*;

/// Tracks that can be waiting on a chase of this kind at once.
pub const CHASE_TRACKS: usize = 256;

/// Why a note was not sent to a MIDI output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WithheldWhy {
    /// Its channel's state would have reached the synth too long after it.
    Restoring,
    /// The state was still being read from the session.
    Reading,
    /// Its port waits for room among the [`CHASE_PORTS`] restored at once.
    NoRoom,
    /// The Mute lanes of all tracks together change at more places in one block than it is cut at, and
    /// its track opened or closed past the last cut (that track may have changed once).
    Toggled,
    /// The queue to the output was full.
    Busy,
    /// The output had no room for the bank select or program its channel needs: nothing that depends on it
    /// is sent there until the channel's patch is selected again, playback jumps or it stops.
    PatchRefused,
}

impl PortChase {
    /// The destination channels this chase restores.
    pub(super) fn chased(&self) -> u16 {
        self.scope | self.wrote
    }

    /// Whether the reading needs `t`'s clips: the track can write a channel this chase may restore.
    pub(super) fn reads(&self, t: &Track) -> bool {
        self.scope == u16::MAX || channels_of(t) & self.history != 0
    }

    /// The destination channels whose bank and program group may still go.
    pub(super) fn banks_owed(&self) -> u16 {
        let to_go = (0..16).zip(&self.cursor).filter(|(_, k)| usize::from(**k) <= GROUP);
        self.left & to_go.fold(0, |channels, (c, _)| channels | 1 << c)
    }

    /// Of those, the ones the output keeps other tracks' bank selects and programs back for.
    pub(super) fn read_for(&self) -> u16 {
        self.queued & self.banks_owed()
    }

    /// The channels whose group playback canceled: it sent a bank select or program of its own there since
    /// the jump ([`ExternalChase::played`]), and no program is held to go with the bank.
    fn banks_cancelled(&self) -> u16 {
        let cancelled = |(sent, held): (&Sent, &u8)| *held == NO_PROGRAM && [0, 32, PROGRAM].iter().any(|&id| has(sent, id));
        (0..16).zip(self.sent.iter().zip(&self.held)).filter(|(_, c)| cancelled(*c)).fold(0, |channels, (c, _)| channels | 1 << c)
    }

    /// Once the values are read: the channels not chased have nothing to go.
    pub(super) fn pass_unchased(&mut self) {
        let chased = self.chased();
        for (c, cursor) in self.cursor.iter_mut().enumerate() {
            if chased & (1 << c) == 0 {
                *cursor = KINDS as u8;
            }
        }
    }
}

impl ExternalChase {
    /// A block begins: its allowance of messages and of reading, for every [`Self::part`] of it.
    pub fn next_block(&mut self) {
        self.left = (CHASE_PER_BLOCK, CHASE_SCAN_PER_BLOCK);
    }

    /// The output serves the first `served` tracks of the session; one past them reaches no port, so
    /// nothing it wrote is in force anywhere.
    pub fn serve(&mut self, served: usize) {
        self.served = served;
    }

    /// The port `key` found no room among the [`CHASE_PORTS`] chased at once: counted, and kept until
    /// a track of it is opened when there is room.
    pub(super) fn refuse(&mut self, key: u64) {
        if !self.refused.contains(&key) {
            self.not_chased = self.not_chased.saturating_add(1);
            if self.refused.len() < self.refused.capacity() {
                self.refused.push(key);
            }
        }
    }

    /// Whether the port `key` still waits for room to be chased: no note may go there. Its tracks are
    /// opened again ([`Self::start_heard`]) until one finds room.
    #[must_use]
    pub fn refused(&self, key: u64) -> bool {
        self.refused.contains(&key)
    }

    /// The silenced track `t` (at `index` in the session) is heard from `at` on, with no jump: the
    /// channels it wrote before `at` are restored on its port. Several tracks opened at one position
    /// share their port's chase. A track with no controller history has nothing to restore,
    /// unless its port waited for room ([`Self::refused`]).
    pub fn start_heard(&mut self, index: u32, t: &Track, at: Samples) {
        let Some(key) = reaches(t) else { return };
        let spent = if self.spent.0 == at { self.spent.1 } else { 0 };
        let room = self.looks(at).min(self.left.1.saturating_sub(spent));
        let mut looks = room;
        let history = history(t, &mut looks);
        self.spent = (at, spent + (room - looks));
        // A port that waited for room is owed what its jump would have sent, whichever of its tracks
        // asks: also one with nothing of its own to restore, on every channel it plays.
        let history = if self.refused.contains(&key) { channels_of(t) } else { history };
        if history == 0 {
            return;
        }
        let place = self.ports.iter().position(|p| p.key == key);
        if place.is_none() && self.ports.len() >= CHASE_PORTS {
            self.refuse(key);
            return;
        }
        // Every track of a port that waited for room waits for its state.
        let waited = self.refused.iter().position(|&r| r == key).map(|i| self.refused.swap_remove(i)).is_some();
        let scope = if waited { history } else { 0 };
        let new = PortChase { reference: index, scope, queued: history & !scope, ..PortChase::new(key, Jump::Heard, at, history) };
        let mut new = match place.and_then(|i| self.ports.get(i)) {
            None => new,
            // What the pending chase still owes goes from the new position with it, as its own jump
            // would send it. A start's goes at this instant now: the port is already playing.
            Some(old) => PortChase {
                jump: if old.jump == Jump::Start { Jump::Locate } else { old.jump },
                scope: old.scope & old.left,
                left: history | old.left,
                history: history | old.left,
                // What the output keeps already stays there; what only a jump is owed never was.
                queued: old.left & (old.queued | !old.scope) | (new.queued & !(old.scope & old.left)),
                ..new
            },
        };
        if !self.heard.contains(&(key, t.id.0)) {
            if self.heard.len() < self.heard.capacity() {
                self.heard.push((key, t.id.0));
            } else {
                // No room to tell the track apart: its channels are chased as at a jump.
                new.scope |= history;
            }
        }
        // The reading of what this opening writes at its own instant takes the place of any under way.
        self.set_aside();
        if self.fill.is_some_and(|f| f.key == key) {
            self.fill = None;
        }
        match place.and_then(|i| self.ports.get_mut(i)) {
            Some(p) => *p = new,
            None => self.ports.push(new),
        }
    }

    /// `track`, opened by [`Self::start_heard`], is silent again. A reading it waited on starts over
    /// without it, or ends when it was the only reason for it, so nothing of a silent track goes.
    /// Once some of the state went, the rest of what was read follows.
    pub fn stop_heard(&mut self, track: u64) {
        while let Some(i) = self.heard.iter().position(|h| h.1 == track) {
            let (key, _) = self.heard.swap_remove(i);
            let others = self.heard.iter().any(|h| h.0 == key);
            let Some(p) = self.ports.iter().position(|p| p.key == key && !p.turned) else { continue };
            if self.fill.is_some_and(|f| f.key == key) {
                self.fill = None;
            }
            if !others && self.ports.get(p).is_some_and(|p| p.scope == 0) {
                self.ports.remove(p);
            } else if let Some(p) = self.ports.get_mut(p) {
                p.wrote = 0;
            }
        }
    }

    /// Of the port `key`, the destination channels whose bank and program group is still to come for
    /// tracks that became heard: a bank select or program there, a neighbor's clip's or live, would
    /// select from a bank that is not in force. The caller has the output keep them behind the group
    /// (ADR 0071 C2: a program never lands on another bank). And every channel whose group is still to
    /// come, a jump's too: there clips need no such care, since this chase keeps their programs
    /// ([`Self::hold_program`]) and drops the group where a clip selects a bank itself, but it does not
    /// see live input.
    #[must_use]
    pub fn banks_to_come(&self, key: u64) -> (u16, u16) {
        let of = |p: &PortChase| (p.read_for(), p.banks_owed() & (p.read_for() | !p.banks_cancelled()));
        self.ports.iter().find(|p| p.key == key).map_or((0, 0), of)
    }

    /// The ports being chased.
    pub fn ports_chased(&self) -> impl Iterator<Item = u64> + '_ {
        self.ports.iter().map(|p| p.key)
    }

    /// The tracks that became heard whose port had its turn in the last [`Self::part`], as an opening's
    /// ([`Jump::Heard`]): what was pushed there so far is what their notes wait for.
    #[must_use]
    pub fn opened(&self) -> &[u64] {
        &self.opened
    }

    /// The ports of whose state the output refused something in the last [`Self::part`] (its queue was
    /// full): no note that depends on it may go before the port is chased again. `true`: every track of
    /// the port is owed a jump's state; else those [`Self::opened`] there.
    #[must_use]
    pub fn refusals(&self) -> &[(u64, bool)] {
        &self.refusals
    }

    /// Whether a note of `track` on the port `key` and zero-based `channel` has to wait: the channel
    /// is [`Self::continuing`], and it is owed a jump's state there or the track became heard.
    #[must_use]
    pub fn waits(&self, key: u64, channel: u8, track: u64) -> bool {
        let bit = 1 << (channel & 15);
        self.ports.iter().any(|p| p.key == key && p.left & bit != 0 && (p.scope & bit != 0 || self.heard.contains(&(key, track))))
    }
}

/// Whether `t` plays its own clips to the port `key` on any of `channels`.
#[must_use]
pub fn plays_on(t: &Track, key: u64, channels: u16) -> bool {
    reaches(t) == Some(key) && channels_of(t) & channels != 0
}

#[cfg(test)]
#[path = "chase_heard_tests.rs"]
mod tests;
