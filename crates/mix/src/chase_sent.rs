//! What an external MIDI port was last successfully sent (ADR 0071 C2, quiet loop wraps): per
//! channel and controller id, the value of the last message the output API accepted, in the order
//! the MIDI output thread transmitted them. Only that thread writes it, after a successful send;
//! playback, the chase, live echo and the thread's own releases all count, since a device holds one
//! value per controller whatever sent it. A failed send never establishes state, and the owner
//! clears the table when the device's state becomes unknown (the port lost or opened again, Stop).
//!
//! What it records beyond the message itself, as rules a receiver follows:
//! * a program change makes every absolute value of its channel unknown (a device commonly loads
//!   the patch's own values for what its controllers drive), so a wrap after a patch change sends
//!   the channel's controllers again; bank and program stay as sent;
//! * a 14-bit controller's MSB (CC 1 to 31) makes its LSB (CC 33 to 63) unknown, since MIDI 1.0
//!   has a receiver reset its LSB when the MSB arrives: a changed MSB is followed by its LSB again;
//! * Reset All Controllers (CC 121) makes every value of its channel unknown but the bank latch,
//!   the program and the bank it went out with.
//!
//! This is what transit submitted, not what the instrument applied: a device changed by hand or
//! reset on its own is not seen (a Play or a locate sends the whole required state again).

use super::*;

/// The submitted state of one port: 16 channels of every controller id (4,256 bytes), allocated
/// by [`SentState::new`] (never on an audio thread).
pub struct SentState {
    values: Box<[i16]>,
}

impl Default for SentState {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for SentState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SentState").finish_non_exhaustive()
    }
}

/// The ids Reset All Controllers leaves as they are: the bank latch, the program and the bank it
/// went out with (MIDI 1.0 RP-015 resets controllers, bend and pressure, never bank or program).
const fn survives_reset(id: usize) -> bool {
    matches!(id, 0 | 32 | PROGRAM | BANK0_AT_PROGRAM | BANK32_AT_PROGRAM)
}

/// What a controller id is, for restoring a destination's state: only an absolute stateful value
/// may be compared with what was sent and sent again; everything else is an action or part of an
/// operation, and replaying it as a remembered value would do something unrelated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControllerKind {
    /// The value is the state (modulation, volume, the pedals, bend, channel pressure, ...): sending
    /// the value in force restores it, and sending it again changes nothing.
    Absolute,
    /// Data increment and decrement (CC 96, 97): each message moves the selected parameter by a step.
    Relative,
    /// Channel mode messages (CC 120 to 127): commands, never state.
    ChannelMode,
    /// Registered and non-registered parameter numbers: CC 98 to 101 select a parameter, CC 6 and
    /// 38 set the selected one. An ordered operation, never sent again as isolated values.
    ParameterNumber,
    /// A prefix for the next note (CC 84 Portamento Control, CC 88 High Resolution Velocity Prefix):
    /// it acts on the note that follows, so its last value is not state to restore.
    NotePrefix,
    /// Bank select (CC 0, CC 32) and program, with the bank a program went out with: the patch, one
    /// operation compared as a group ([`BankProgram::sends`]), never value by value.
    Patch,
}

impl ControllerKind {
    /// The kind of controller id `id` (0 to 127 a controller number, then bend, channel pressure,
    /// program and the bank at the program).
    #[must_use]
    pub const fn of(id: usize) -> Self {
        match id {
            0 | 32 | PROGRAM | BANK0_AT_PROGRAM | BANK32_AT_PROGRAM => Self::Patch,
            96 | 97 => Self::Relative,
            120..=127 => Self::ChannelMode,
            6 | 38 | 98..=101 => Self::ParameterNumber,
            84 | 88 => Self::NotePrefix,
            _ => Self::Absolute,
        }
    }
}

impl SentState {
    /// Nothing known on any channel.
    #[must_use]
    pub fn new() -> Self {
        Self { values: vec![UNSENT; 16 * IDS].into_boxed_slice() }
    }

    /// The port's state is unknown again (opened again, lost, Stop).
    pub fn clear(&mut self) {
        self.values.fill(UNSENT);
    }

    /// The output API accepted `message` (a raw MIDI 1.0 message; anything but a controller, bend,
    /// channel pressure or program changes nothing), with the receiver rules of the module doc.
    pub fn record(&mut self, message: &[u8]) {
        let Some((id, channel)) = id_of_message(message) else { return };
        let Some(values) = self.values.get_mut(channel * IDS..(channel + 1) * IDS) else { return };
        if id == 121 {
            for (i, v) in values.iter_mut().enumerate() {
                if !survives_reset(i) {
                    *v = UNSENT;
                }
            }
            return;
        }
        if let Some(v) = values.get_mut(id) {
            *v = encoded(id, message);
        }
        if (1..32).contains(&id)
            && let Some(lsb) = values.get_mut(id + 32)
        {
            *lsb = UNSENT;
        }
        if id == PROGRAM {
            for (bank, at) in [(0, BANK0_AT_PROGRAM), (32, BANK32_AT_PROGRAM)] {
                let latched = values.get(bank).copied().unwrap_or(UNSENT);
                if let Some(v) = values.get_mut(at) {
                    *v = latched;
                }
            }
            for (i, v) in values.iter_mut().enumerate() {
                if ControllerKind::of(i) == ControllerKind::Absolute {
                    *v = UNSENT;
                }
            }
        }
    }

    /// Whether the port was last sent exactly what `message` sets on its channel, so sending it
    /// again would change nothing transit submitted. Only an absolute stateful kind is ever held
    /// ([`ControllerKind::Absolute`]): every other kind answers `false`, and a lone bank select or
    /// program is never compared by number (the patch goes through [`Self::patch`]).
    #[must_use]
    pub fn holds(&self, message: &[u8]) -> bool {
        let Some((id, channel)) = id_of_message(message) else { return false };
        if ControllerKind::of(id) != ControllerKind::Absolute {
            return false;
        }
        let length = if matches!(id, PROGRAM | PRESSURE) { 2 } else { 3 };
        message.len() >= length && self.values.get(channel * IDS + id).is_some_and(|&v| v != UNSENT && v == encoded(id, message))
    }

    /// The bank and program state of zero-based `channel`, for [`BankProgram::sends`].
    #[must_use]
    pub fn patch(&self, channel: u8) -> BankProgramSent {
        let base = usize::from(channel & 0x0F) * IDS;
        BankProgramSent::of_ids(self.values.get(base..base + IDS).unwrap_or(&[]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(s: &mut SentState, m: &[u8]) {
        s.record(&m[..if matches!(m[0] & 0xF0, 0xC0 | 0xD0) { 2 } else { 3 }]);
    }

    #[test]
    fn a_program_keeps_the_bank_latched_when_it_went_out_in_send_order() {
        // Sent bank 1, program 5, then bank 3 alone: the patch sounding is 1/5, the latch is 3.
        let mut s = SentState::new();
        for m in [[0xB2, 0, 1], [0xC2, 5, 0], [0xB2, 0, 3]] {
            record(&mut s, &m);
        }
        let p = s.patch(2);
        assert_eq!((p.bank(0), p.program(), p.bank_at_program(0), p.bank_at_program(1)), (Some(3), Some(5), Some(1), None));
        assert_eq!(s.patch(0), BankProgramSent::default(), "another channel knows nothing");
        // What a wrap's group needs on that channel: 1/5 matches, only the latch 4 goes.
        let g = BankProgram { selecting: [Some(1), None], program: Some(5), latch: [Some(4), None] };
        assert_eq!(g.messages(2, Some(&s.patch(2))), [None, None, None, Some(([0xB2, 0, 4], 3)), None]);
        assert_eq!(g.messages(2, None)[..3], [Some(([0xB2, 0, 1], 3)), None, Some(([0xC2, 5, 0], 2))]);
    }

    #[test]
    fn holds_compares_the_value_last_sent_on_that_channel() {
        let mut s = SentState::new();
        assert!(!s.holds(&[0xB0, 1, 20]), "nothing sent");
        s.record(&[0xB0, 1, 20]);
        s.record(&[0xE0, 0, 64]);
        s.record(&[0xD0, 50]);
        s.record(&[0x90, 60, 100]);
        assert!(s.holds(&[0xB0, 1, 20]));
        assert!(!s.holds(&[0xB0, 1, 90]), "another value");
        assert!(!s.holds(&[0xB1, 1, 20]), "another channel");
        assert!(s.holds(&[0xE0, 0, 64]) && s.holds(&[0xD0, 50]));
        assert!(!s.holds(&[0xE0, 1, 64]), "bend compares all 14 bits");
        assert!(!s.holds(&[0x90, 60, 100]), "a note is not state");
        assert!(!s.holds(&[0xB0, 1]), "a truncated message holds nothing");
        s.clear();
        assert!(!s.holds(&[0xB0, 1, 20]), "cleared");
    }

    #[test]
    fn reset_all_controllers_makes_controllers_unknown_but_keeps_bank_and_program() {
        let mut s = SentState::new();
        record(&mut s, &[0xB0, 0, 2]);
        record(&mut s, &[0xB0, 32, 1]);
        record(&mut s, &[0xC0, 9, 0]);
        for m in [[0xB0, 1, 90], [0xB0, 64, 127], [0xB0, 7, 100], [0xE0, 0, 70]] {
            s.record(&m);
        }
        s.record(&[0xB1, 1, 90]);
        s.record(&[0xB0, 121, 0]);
        for m in [[0xB0, 1, 90], [0xB0, 64, 127], [0xB0, 7, 100], [0xE0, 0, 70]] {
            assert!(!s.holds(&m), "{m:?} is unknown after the reset");
        }
        let patch = s.patch(0);
        assert_eq!((patch.bank(0), patch.bank(1), patch.program()), (Some(2), Some(1), Some(9)), "bank and program survive");
        assert_eq!((patch.bank_at_program(0), patch.bank_at_program(1)), (Some(2), Some(1)));
        assert!(s.holds(&[0xB1, 1, 90]), "only the reset's channel");
    }

    /// The kinds as the record names them, written out apart from [`ControllerKind::of`].
    fn kind_by_hand(id: usize) -> ControllerKind {
        let relative = [96, 97];
        let mode = 120..=127;
        let parameter = [6, 38, 98, 99, 100, 101];
        let prefix = [84, 88];
        let patch = [0, 32, PROGRAM, BANK0_AT_PROGRAM, BANK32_AT_PROGRAM];
        if relative.contains(&id) {
            ControllerKind::Relative
        } else if mode.contains(&id) {
            ControllerKind::ChannelMode
        } else if parameter.contains(&id) {
            ControllerKind::ParameterNumber
        } else if prefix.contains(&id) {
            ControllerKind::NotePrefix
        } else if patch.contains(&id) {
            ControllerKind::Patch
        } else {
            ControllerKind::Absolute
        }
    }

    #[test]
    fn every_controller_id_has_its_kind_and_the_chase_sends_exactly_the_absolute_and_patch_ones() {
        for id in 0..IDS {
            assert_eq!(ControllerKind::of(id), kind_by_hand(id), "id {id}");
        }
        assert_eq!(ControllerKind::of(64), ControllerKind::Absolute, "a pedal is a value");
        // The chase's order is every absolute kind and the patch's CC 0, CC 32 and program, once.
        let mut chased: Vec<usize> = ORDER.iter().map(|&id| usize::from(id)).collect();
        chased.sort_unstable();
        let want: Vec<usize> = (0..=PROGRAM).filter(|&id| matches!(kind_by_hand(id), ControllerKind::Absolute | ControllerKind::Patch)).collect();
        assert_eq!(chased, want);
    }

    #[test]
    fn holds_answers_only_for_absolute_stateful_controllers() {
        // Every controller number recorded at 5 (not CC 121, which would reset the channel): only the
        // absolute ones are held.
        let mut s = SentState::new();
        for cc in (0..128u8).filter(|&cc| cc != 121) {
            s.record(&[0xB0, cc, 5]);
        }
        // Each MSB made its LSB unknown; record the LSBs again after them.
        for cc in 33..64u8 {
            s.record(&[0xB0, cc, 5]);
        }
        for cc in 0..128u8 {
            let want = kind_by_hand(usize::from(cc)) == ControllerKind::Absolute;
            assert_eq!(s.holds(&[0xB0, cc, 5]), want, "CC {cc}");
        }
        s.record(&[0xC0, 5]);
        assert!(!s.holds(&[0xC0, 5]), "a lone program is never compared by its number");
    }

    #[test]
    fn a_program_change_makes_the_absolute_controllers_of_its_channel_unknown_and_keeps_the_patch() {
        let mut s = SentState::new();
        for channel in [2u8, 3] {
            for m in [[0xB0 | channel, 0, 1], [0xB0 | channel, 32, 4]] {
                s.record(&m);
            }
            s.record(&[0xC0 | channel, 9]);
            for m in [[0xB0 | channel, 1, 90], [0xB0 | channel, 64, 127], [0xB0 | channel, 74, 60], [0xE0 | channel, 0, 70]] {
                s.record(&m);
            }
            s.record(&[0xD0 | channel, 40]);
        }
        s.record(&[0xC2, 9]);
        for m in [[0xB2, 1, 90], [0xB2, 64, 127], [0xB2, 74, 60], [0xE2, 0, 70]] {
            assert!(!s.holds(&m), "{m:?} is unknown after the program change");
        }
        assert!(!s.holds(&[0xD2, 40]), "channel pressure is unknown after the program change");
        let patch = s.patch(2);
        assert_eq!((patch.bank(0), patch.bank(1), patch.program(), patch.bank_at_program(0)), (Some(1), Some(4), Some(9), Some(1)));
        for m in [[0xB3, 1, 90], [0xB3, 64, 127], [0xB3, 74, 60], [0xE3, 0, 70]] {
            assert!(s.holds(&m), "{m:?}: only the program change's channel");
        }
    }

    #[test]
    fn an_msb_makes_its_lsb_unknown_and_an_lsb_leaves_its_msb() {
        let mut s = SentState::new();
        for m in [[0xB0, 1, 10], [0xB0, 33, 20], [0xB0, 7, 100], [0xB0, 39, 5]] {
            s.record(&m);
        }
        assert!(s.holds(&[0xB0, 33, 20]) && s.holds(&[0xB0, 39, 5]));
        s.record(&[0xB0, 1, 11]);
        assert!(!s.holds(&[0xB0, 33, 20]), "a receiver resets the LSB when its MSB arrives");
        assert!(s.holds(&[0xB0, 39, 5]), "another pair's LSB stays");
        s.record(&[0xB0, 33, 21]);
        assert!(s.holds(&[0xB0, 1, 11]) && s.holds(&[0xB0, 33, 21]), "an LSB alone leaves its MSB");
        s.record(&[0xB0, 64, 127]);
        assert!(s.holds(&[0xB0, 33, 21]), "CC 64 is no MSB: CC 96 is not touched either");
    }

    #[test]
    fn clear_forgets_every_channel_and_the_patch() {
        let mut s = SentState::new();
        for channel in 0..16u8 {
            s.record(&[0xB0 | channel, 0, 1]);
            s.record(&[0xC0 | channel, 5]);
            s.record(&[0xB0 | channel, 7, 100]);
        }
        s.clear();
        for channel in 0..16u8 {
            assert!(!s.holds(&[0xB0 | channel, 7, 100]), "channel {channel}");
            assert_eq!(s.patch(channel), BankProgramSent::default(), "channel {channel}");
        }
    }
}
