//! Which attack a release belongs to when the master stops and starts under a recording (#940). A note
//! played while the master stands still is not recorded, but its release may come after the restart, and
//! must not end a new note on the same key. MIDI does not say which attack a release belongs to, so where
//! two attacks from different stretches are open on one key, neither the release nor a note played there
//! meanwhile can be placed: the note is reported instead.
//!
//! The table has one entry for every input, channel and key there can be, allocated on Main: whatever
//! arrives, it neither grows nor forgets. A note message costs one entry. It is told of every note
//! message, captured or not; nothing in transit tells it yet, since what it answers has no place in a
//! captured event before a pass is kept over its master's restart.
#![cfg_attr(not(test), expect(dead_code, reason = "used by tests only until a pass is kept over its master's restart"))]

use super::sources::PORTS;

const CHANNELS: usize = 16;
const KEYS: usize = 128;

/// One key of one channel of one input.
///
/// Bits 0 to 6: the attacks open. Bit 7: ambiguous. Bit 8: overflowed. Bits 9 to 31: the stretch the
/// first open attack came in. The number comes round after 8,388,608 starts and stops; an attack would have
/// to stay open through all of them to be taken for one of the present stretch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Key(u32);
const _: () = assert!(std::mem::size_of::<Key>() == 4);

const OPEN: u32 = 0x7f;
const AMBIGUOUS: u32 = 1 << 7;
const OVERFLOWED: u32 = 1 << 8;
const STRETCH: u32 = 9;
const STRETCHES: u32 = 1 << (32 - STRETCH);

impl Key {
    fn open(self) -> u32 {
        self.0 & OPEN
    }

    /// Its attacks cannot be told apart. Until none is open; an overflowed key for good, since its count of
    /// open attacks is too low and would reach none too early.
    fn ambiguous(self) -> bool {
        self.0 & (AMBIGUOUS | OVERFLOWED) != 0
    }

    fn of(self, stretch: u32) -> bool {
        self.0 >> STRETCH == stretch
    }
}

/// What to do with a note-on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Attack {
    /// An ordinary note.
    Note,
    /// Its release cannot be told from another's: not placed, and reported.
    Unplaced,
}

/// What a note-off does to the notes recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Release {
    /// It ends a note of the present stretch.
    Ends,
    /// It belongs to a note that was not recorded, that ended with its part, or that cannot be known.
    Nothing,
}

/// The table. A *stretch* is what lies between two boundaries: a part of the pass, or a pause.
pub(super) struct Pairing {
    keys: Box<[Key]>,
    /// The channels with a key that is not at rest, a bit each: what [`Pairing::clear`] has to clear.
    used: [u16; PORTS],
    stretch: u32,
    /// The present stretch is a part of a pass.
    in_part: bool,
}

impl Pairing {
    /// On Main: 512 KiB.
    pub(super) fn new() -> Self {
        Self { keys: vec![Key::default(); PORTS * CHANNELS * KEYS].into_boxed_slice(), used: [0; PORTS], stretch: 0, in_part: false }
    }

    fn key(&mut self, input: u16, channel: u8, key: u8) -> Option<&mut Key> {
        let (input, channel, key) = (usize::from(input), usize::from(channel), usize::from(key));
        if input >= PORTS || channel >= CHANNELS || key >= KEYS {
            return None;
        }
        self.keys.get_mut((input * CHANNELS + channel) * KEYS + key)
    }

    /// A part began (`in_part`), or ended.
    pub(super) fn boundary(&mut self, in_part: bool) {
        self.stretch = (self.stretch + 1) % STRETCHES;
        self.in_part = in_part;
    }

    /// A note-on. An input, channel or key there is not is never placed.
    pub(super) fn attack(&mut self, input: u16, channel: u8, key: u8) -> Attack {
        let (stretch, in_part) = (self.stretch, self.in_part);
        let Some(entry) = self.key(input, channel, key) else { return Attack::Unplaced };
        let open = entry.open();
        if open == 0 && !entry.ambiguous() {
            entry.0 = 1 | stretch << STRETCH;
        } else {
            if !in_part || !entry.of(stretch) {
                entry.0 |= AMBIGUOUS;
            }
            if open == OPEN {
                entry.0 |= OVERFLOWED;
            } else {
                entry.0 += 1;
            }
        }
        let attack = if entry.ambiguous() { Attack::Unplaced } else { Attack::Note };
        if let Some(used) = self.used.get_mut(usize::from(input)) {
            *used |= 1 << channel;
        }
        attack
    }

    /// A note-off.
    pub(super) fn release(&mut self, input: u16, channel: u8, key: u8) -> Release {
        let stretch = self.stretch;
        let Some(entry) = self.key(input, channel, key) else { return Release::Nothing };
        if entry.open() == 0 {
            return Release::Nothing;
        }
        let release = if !entry.ambiguous() && entry.of(stretch) { Release::Ends } else { Release::Nothing };
        entry.0 -= 1;
        if entry.open() == 0 && entry.0 & OVERFLOWED == 0 {
            *entry = Key::default();
        }
        release
    }

    /// A note played before the present part began was taken into it: it arrived with the master's start.
    /// If it is the only one open on its key, its release is this part's. Unplaced: its release cannot be told from
    /// another's.
    pub(super) fn taken_into_part(&mut self, input: u16, channel: u8, key: u8) -> Attack {
        let stretch = self.stretch;
        let Some(entry) = self.key(input, channel, key) else { return Attack::Note };
        if entry.ambiguous() {
            return Attack::Unplaced;
        }
        if entry.open() == 1 {
            entry.0 = 1 | stretch << STRETCH;
        }
        Attack::Note
    }

    /// All Notes Off on a channel: nothing is open there. 128 entries.
    pub(super) fn clear_channel(&mut self, input: u16, channel: u8) {
        let (port, bit) = (usize::from(input), usize::from(channel));
        if port >= PORTS || bit >= CHANNELS {
            return;
        }
        if let Some(keys) = self.keys.get_mut((port * CHANNELS + bit) * KEYS..(port * CHANNELS + bit + 1) * KEYS) {
            keys.fill(Key::default());
        }
        if let Some(used) = self.used.get_mut(port) {
            *used &= !(1 << bit);
        }
    }

    /// The input closed. Its used channels, 128 entries each.
    pub(super) fn clear_input(&mut self, input: u16) {
        let used = self.used.get(usize::from(input)).copied().unwrap_or(0);
        for channel in 0..CHANNELS as u8 {
            if used >> channel & 1 == 1 {
                self.clear_channel(input, channel);
            }
        }
    }

    /// Panic: every channel used since it was last cleared, so the whole table at worst.
    pub(super) fn clear(&mut self) {
        for input in 0..PORTS as u16 {
            self.clear_input(input);
        }
    }
}

#[cfg(test)]
#[path = "pass_pairing_tests.rs"]
mod tests;
