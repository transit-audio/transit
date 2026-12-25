//! The interval before a bank and program group reaches the output (ADR 0071 C2, #888): a track became
//! heard or playback jumped, and the state is still being read from the session, or the ring refused the
//! group. A bank select or program on such a channel would go out on a bank that is not in force. The
//! output is told the channels ([`Kind::Banks`]) and keeps those messages, and what comes behind them
//! there, until the group has gone or none is to come: late, never on another bank. For an opening that
//! is everything played there; for a jump live input alone, since the chase itself keeps the clips'
//! programs. Nothing else waits: not a note ahead of them, nor another channel or port.

use super::*;

/// What the output was told of a port: the channels everything waits on, and those live input does.
#[derive(Clone, Copy)]
struct Told {
    key: u64,
    clips: u16,
    live: u16,
}

/// Fixed state, allocated up front: at most one entry a port chased.
pub(super) struct Banks {
    /// As the output knows it. An entry with no channel left stays until its room is needed: after a
    /// jump the output is told again of every port here ([`Self::jumped`]).
    told: Vec<Told>,
    /// The ports and channels whose group the ring refused in this part: chased again in the next one.
    refused: Vec<(u64, u16)>,
    jumped: bool,
}

impl Banks {
    pub(super) fn new() -> Self {
        Self { told: Vec::with_capacity(transit_mix::CHASE_PORTS), refused: Vec::with_capacity(transit_mix::CHASE_PORTS), jumped: false }
    }

    /// The output took a Stop: nothing waits there.
    pub(super) fn stop(&mut self, taken: bool) {
        if taken {
            self.told.clear();
        }
    }

    /// Playback jumped, or a track's clips did: what the output was told is told again, for the groups
    /// that are to come now.
    pub(super) fn jumped(&mut self) {
        self.jumped = true;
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
    /// tracks whose clips would have waited there are held back and opened again with the next part, as
    /// those of a plan it was not told of. Live input is not: until the output takes the news it goes at
    /// once.
    pub(super) fn tell(&mut self, session: &Session, chase: &transit_mix::ExternalChase, out: &mut Producer, hearing: &mut Hearing) {
        let refused = |key: u64| self.refused.iter().find(|r| r.0 == key).map_or(0, |r| r.1);
        let now = |key: u64| {
            let (clips, live) = chase.banks_to_come(key);
            Told { key, clips: clips | refused(key), live: clips | live | refused(key) }
        };
        let mut push = |was: Told, now: Told| {
            let on = |t: &Track| transit_mix::port_key(&t.midi_output) == Some(now.key);
            // Any track the output serves names the port; a port known there needs none.
            let track = hardware(session).take(MAX_DESTINATIONS).find(|(_, t)| on(t)).map_or(0, |(_, t)| t.id.0);
            let kind = Kind::Banks { port: now.key, clips: now.clips, live: now.live };
            let taken = out.push(OutEvent { kind, track, ..OutEvent::default() });
            let new = now.clips & !was.clips;
            if !taken && new != 0 {
                for (_, t) in hardware(session).filter(|(_, t)| transit_mix::plays_on(t, now.key, new)) {
                    hearing.hold_track(t.id.0);
                }
            }
            taken
        };
        let mut again = false;
        for told in &mut self.told {
            let now = now(told.key);
            if self.jumped || (now.clips, now.live) != (told.clips, told.live) {
                if push(*told, now) {
                    *told = now;
                } else {
                    again = true;
                }
            }
        }
        for key in chase.ports_chased().chain(self.refused.iter().map(|r| r.0)) {
            let now = now(key);
            if now.live == 0 || self.told.iter().any(|t| t.key == key) {
                continue;
            }
            if push(Told { key, clips: 0, live: 0 }, now) {
                if self.told.len() == self.told.capacity() {
                    self.told.retain(|t| t.live != 0);
                }
                if self.told.len() < self.told.capacity() {
                    self.told.push(now);
                }
            }
        }
        self.jumped &= again;
        self.refused.clear();
    }
}
