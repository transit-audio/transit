//! The live controller snapshot (ADR 0069 section 4.3, S1).
//!
//! For each track that live MIDI input reaches, the audio thread keeps the last value the live
//! input sent for every controller kind on every channel: each controller number except the
//! parameter-number controllers (CC 6, 38, 96 to 101) and the channel mode messages (CC 120 to
//! 127), pitch bend, channel pressure and program: 115 kinds on 16 channels, 1,840 entries. For a
//! pedal that is the live input's own value, not the mix's combined maximum over holders. Two
//! live inputs on one track share the table, as one live holder.
//!
//! Every admitted live event updates it, whether or not a pass records. When a recording pass's
//! capture starts (its latch, or its count-in's start), the audio thread copies the written entries
//! into the capture as one snapshot ([`crate::midi_capture`]), a record of its own and never a
//! timed event, so no rate conversion can fold it into the take.
//!
//! The table is allocated once, before the audio thread owns it; updating it and reading it out
//! are bounded and allocation free. It follows [`TRACKS`] tracks at once: a further track takes
//! the slot of the track whose input sent least recently.

use transit_mix::Message;
use transit_model::TrackId;

/// Controller kinds per channel: 112 controller numbers, pitch bend, channel pressure, program.
pub const KINDS: usize = 115;
/// MIDI channels.
pub const CHANNELS: usize = 16;
/// Entries per track.
pub const ENTRIES: usize = KINDS * CHANNELS;
/// Tracks followed at once.
pub const TRACKS: usize = 8;

const BEND: usize = 112;
const PRESSURE: usize = 113;
const PROGRAM: usize = 114;

/// The kind slot of controller `cc`, `None` for one the snapshot leaves out: CC 6, 38 and 96 to
/// 101 (a data-entry value without its parameter selected first) and 120 to 127 (commands).
#[must_use]
pub const fn cc_slot(cc: u8) -> Option<usize> {
    let n = cc as usize;
    match cc {
        6 | 38 | 96..=101 | 120..=u8::MAX => None,
        0..=5 => Some(n),
        7..=37 => Some(n - 1),
        39..=95 => Some(n - 2),
        102..=119 => Some(n - 8),
    }
}

/// The message a kind slot holds `value` for.
fn message(slot: usize, value: u16) -> Option<Message> {
    let byte = u8::try_from(value.min(127)).unwrap_or(127);
    Some(match slot {
        BEND => Message::PitchBend { value: value.min(16_383) },
        PRESSURE => Message::ChannelPressure { value: byte },
        PROGRAM => Message::Program { program: byte },
        s => Message::Control { cc: slot_cc(s)?, value: byte },
    })
}

/// The controller number of kind slot `slot` (the inverse of [`cc_slot`]).
fn slot_cc(slot: usize) -> Option<u8> {
    let cc = match slot {
        0..=5 => slot,
        6..=36 => slot + 1,
        37..=93 => slot + 2,
        94..=111 => slot + 8,
        _ => return None,
    };
    u8::try_from(cc).ok()
}

/// The kind slot and value of a live message the snapshot keeps, `None` for any other.
fn slot_of(message: &Message) -> Option<(usize, u16)> {
    match *message {
        Message::Control { cc, value } => cc_slot(cc).map(|s| (s, u16::from(value))),
        Message::PitchBend { value } => Some((BEND, value)),
        Message::ChannelPressure { value } => Some((PRESSURE, u16::from(value))),
        Message::Program { program } => Some((PROGRAM, u16::from(program))),
        Message::NoteOn { .. } | Message::NoteOff { .. } | Message::PolyPressure { .. } | Message::Control14 { .. } => None,
    }
}

/// One written entry of the snapshot: the last value `track`'s live input sent on `channel` for
/// one kind, and the order it was sent in among all the table's writes (larger is later).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotEntry {
    pub track: TrackId,
    pub channel: u8,
    pub message: Message,
    pub order: u64,
}

/// One entry: the value and the order it was written in (0: never written).
#[derive(Debug, Clone, Copy, Default)]
struct Entry {
    value: u16,
    order: u64,
}

/// The table of [`TRACKS`] tracks.
pub struct LiveControllers {
    tracks: [Option<TrackId>; TRACKS],
    /// The order of each track's last write (the least recent is replaced first).
    last: [u64; TRACKS],
    entries: Box<[[Entry; ENTRIES]]>,
    next: u64,
}

impl Default for LiveControllers {
    fn default() -> Self {
        LiveControllers { tracks: [None; TRACKS], last: [0; TRACKS], entries: vec![[Entry::default(); ENTRIES]; TRACKS].into_boxed_slice(), next: 0 }
    }
}

impl LiveControllers {
    /// A live `message` on `channel` reached `track`: remember it if it is a kind the snapshot
    /// keeps. Bounded and allocation free.
    pub fn observe(&mut self, track: TrackId, channel: u8, message: &Message) {
        let Some((slot, value)) = slot_of(message) else { return };
        let i = match self.tracks.iter().position(|t| *t == Some(track)) {
            Some(i) => i,
            None => {
                // An empty slot, else the track whose input sent least recently.
                let i = self
                    .tracks
                    .iter()
                    .position(Option::is_none)
                    .unwrap_or_else(|| self.last.iter().enumerate().min_by_key(|(_, order)| **order).map_or(0, |(i, _)| i));
                self.tracks[i] = Some(track);
                self.entries[i].fill(Entry::default());
                i
            }
        };
        self.next = self.next.saturating_add(1);
        self.last[i] = self.next;
        if let Some(e) = self.entries[i].get_mut(usize::from(channel & 15) * KINDS + slot) {
            *e = Entry { value, order: self.next };
        }
    }

    /// Every written entry, track by track in table order (the reader sorts by `order`). Bounded
    /// and allocation free.
    pub fn snapshot(&self, mut out: impl FnMut(SnapshotEntry)) {
        for (i, track) in self.tracks.iter().enumerate() {
            let Some(track) = *track else { continue };
            for (k, e) in self.entries[i].iter().enumerate().filter(|(_, e)| e.order > 0) {
                let channel = u8::try_from(k / KINDS).unwrap_or(0);
                if let Some(message) = message(k % KINDS, e.value) {
                    out(SnapshotEntry { track, channel, message, order: e.order });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use transit_rt::testing::measure;

    fn cc(cc: u8, value: u8) -> Message {
        Message::Control { cc, value }
    }

    fn entries(t: &LiveControllers) -> Vec<SnapshotEntry> {
        let mut v = Vec::new();
        t.snapshot(|e| v.push(e));
        v
    }

    #[test]
    fn the_kinds_are_115_a_channel_and_leave_out_parameter_numbers_and_channel_mode() {
        let kept: Vec<u8> = (0..=127).filter(|&c| cc_slot(c).is_some()).collect();
        assert_eq!(kept.len(), 112);
        let slots: Vec<usize> = kept.iter().map(|&c| cc_slot(c).unwrap()).collect();
        assert_eq!(slots, (0..112).collect::<Vec<_>>(), "dense and in controller order");
        assert!(kept.iter().all(|&c| slot_cc(cc_slot(c).unwrap()) == Some(c)), "slot_cc inverts cc_slot");
        for c in [6, 38, 96, 101, 120, 127] {
            assert_eq!(cc_slot(c), None, "CC {c}");
        }
        assert_eq!(ENTRIES, 1_840);
    }

    #[test]
    fn the_last_value_per_kind_and_channel_with_its_order_and_no_allocation() {
        let mut t = LiveControllers::default();
        let track = TrackId(3);
        let ((), heap) = measure(|| {
            t.observe(track, 0, &cc(64, 127));
            t.observe(track, 0, &cc(1, 20));
            t.observe(track, 1, &cc(64, 100));
            t.observe(track, 0, &cc(64, 90));
            t.observe(track, 0, &Message::PitchBend { value: 9_000 });
            t.observe(track, 0, &cc(6, 5));
            t.observe(track, 0, &cc(123, 0));
        });
        assert!(heap.is_zero(), "{heap:?}");
        let mut got = entries(&t);
        got.sort_by_key(|e| e.order);
        let got: Vec<(u8, Message, u64)> = got.iter().map(|e| (e.channel, e.message, e.order)).collect();
        assert_eq!(
            got,
            vec![(0, cc(1, 20), 2), (1, cc(64, 100), 3), (0, cc(64, 90), 4), (0, Message::PitchBend { value: 9_000 }, 5)],
            "the half pedal as sent; CC 6 and 123 are not kept"
        );
    }

    #[test]
    fn a_ninth_track_takes_the_slot_of_the_least_recent_one() {
        let mut t = LiveControllers::default();
        for k in 0..9u64 {
            t.observe(TrackId(k), 0, &cc(1, 10));
        }
        let tracks: Vec<u64> = entries(&t).iter().map(|e| e.track.0).collect();
        assert!(!tracks.contains(&0) && tracks.contains(&8) && tracks.len() == TRACKS, "{tracks:?}");
    }
}
