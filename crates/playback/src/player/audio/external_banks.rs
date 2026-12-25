//! The interval before an opening's bank and program group reaches the output (ADR 0071 C2, #888): a
//! track became heard, and its state is still being read from the session, or the ring refused the
//! group. A bank select or program on such a channel, a neighbor's or live, would go out on a bank that
//! is not in force. The output is told the channels ([`Kind::Banks`]) and keeps those messages, and what
//! comes behind them there, until the group has gone or none is to come: late, never on another bank.
//! Nothing else waits: not a note ahead of them, nor another channel or port.

use super::*;

/// Fixed state, allocated up front: at most one entry a port chased.
pub(super) struct Banks {
    /// The ports and channels the output was told, as it knows them.
    told: Vec<(u64, u16)>,
    /// Those whose group the ring refused in this part: chased again in the next one.
    refused: Vec<(u64, u16)>,
}

impl Banks {
    pub(super) fn new() -> Self {
        Self { told: Vec::with_capacity(transit_mix::CHASE_PORTS), refused: Vec::with_capacity(transit_mix::CHASE_PORTS) }
    }

    /// The output took a Stop: nothing waits there.
    pub(super) fn stop(&mut self, taken: bool) {
        if taken {
            self.told.clear();
        }
    }

    /// The ring refused the group of `channel` on the port of `track`.
    pub(super) fn refuse(&mut self, track: &Track, channel: u8) {
        let Some(key) = transit_mix::port_key(&track.midi_output) else { return };
        let bit = 1 << (channel & 15);
        if let Some(r) = self.refused.iter_mut().find(|r| r.0 == key) {
            r.1 |= bit;
        } else if self.refused.len() < self.refused.capacity() {
            self.refused.push((key, bit));
        }
    }

    /// Tells the output what changed since the last part. Where it could not be told of a channel, the
    /// tracks playing there are held back and opened again with the next part, as those of a plan it was
    /// not told of.
    pub(super) fn tell(&mut self, session: &Session, chase: &transit_mix::ExternalChase, out: &mut Producer, hearing: &mut Hearing) {
        let refused = |key: u64| self.refused.iter().find(|r| r.0 == key).map_or(0, |r| r.1);
        let mut push = |key: u64, channels: u16, new: u16| {
            let on = |t: &Track| transit_mix::port_key(&t.midi_output) == Some(key);
            // Any track the output serves names the port; a port known there needs none.
            let track = hardware(session).take(MAX_DESTINATIONS).find(|(_, t)| on(t)).map_or(0, |(_, t)| t.id.0);
            let taken = out.push(OutEvent { kind: Kind::Banks { port: key, channels }, track, ..OutEvent::default() });
            if !taken && new != 0 {
                for (_, t) in hardware(session).filter(|(_, t)| transit_mix::plays_on(t, key, new)) {
                    hearing.hold_track(t.id.0);
                }
            }
            taken
        };
        self.told.retain_mut(|(key, channels)| {
            let (read, owed) = chase.banks_to_come(*key);
            // What it was told stays while a jump that took the chase over still owes the group.
            let now = read | (*channels & owed) | refused(*key);
            if now != *channels && push(*key, now, now & !*channels) {
                *channels = now;
            }
            *channels != 0
        });
        for key in chase.ports_with_banks_to_come().chain(self.refused.iter().map(|r| r.0)) {
            if self.told.iter().any(|t| t.0 == key) {
                continue;
            }
            let channels = chase.banks_to_come(key).0 | refused(key);
            if push(key, channels, channels) && self.told.len() < self.told.capacity() {
                self.told.push((key, channels));
            }
        }
        self.refused.clear();
    }
}
