//! A bank select, a program or a group of them refused at one of the output's limits ([`PENDING`]), #888.
//! The limit stays: the message is dropped and counted. What depends on it is not sent as if it had gone:
//! a program whose bank was refused, and the notes on a channel whose program was, are withheld and
//! reported until the next bank select, program or group of the channel puts it right.

use super::*;

/// What a channel of a port lacks.
pub(super) struct Refused {
    port: usize,
    channel: u8,
    /// Since when, for CC 0, CC 32 and the program; 0: it does not lack it.
    since: [u64; 3],
    /// What arrived from here on is another lap's, whose state is sent anew; `u64::MAX`: no jump since.
    until: u64,
}

impl Refused {
    fn lacks(&self, part: usize, arrival: u64) -> bool {
        self.since.get(part).is_some_and(|&since| since != 0 && since < arrival) && arrival < self.until
    }
}

/// Which of the three `message` sets.
fn part(message: &[u8]) -> Option<usize> {
    match message {
        [status, 0, _] if status & 0xF0 == 0xB0 => Some(0),
        [status, 32, _] if status & 0xF0 == 0xB0 => Some(1),
        [status, ..] if status & 0xF0 == 0xC0 => Some(2),
        _ => None,
    }
}

impl Worker {
    /// `p` is dropped at a limit. A group that was waited for before it came is lacked since then.
    pub(super) fn refuse_patch(&mut self, p: &Pending) {
        let parts = match p.event.kind {
            Kind::Message => std::array::from_fn(|k| part(p.event.message()) == Some(k)),
            Kind::RestorePatch { group, .. } => {
                let bank = |k: usize| group.selecting[k].or(group.latch[k]).is_some();
                [bank(0), bank(1), group.program.is_some()]
            }
            _ => return,
        };
        let Some(i) = self.place_of(p.event.track).filter(|&i| p.origin == Origin::Playback || self.echoes(i, p.event.message())) else { return };
        let Some(port) = self.tracks.get(i).map(|t| t.port).filter(|_| parts.contains(&true)) else { return };
        let channel = self.channel_of(i, p);
        self.seq += 1;
        let at = [p.awaited, p.arrival].into_iter().find(|&at| at != 0).unwrap_or(self.seq);
        self.lack(port, channel, parts, at);
        // A clip's own bank select that was to take a restored group's place: what was played live and waited
        // for the group has neither.
        if p.origin == Origin::Playback
            && let Some(since) = self.replaced_group(port, channel, at)
        {
            self.lack(port, channel, [true, true, false], since);
        }
    }

    /// `channel` of `port` lacks `parts` since `at`, if it did not already.
    fn lack(&mut self, port: usize, channel: u8, parts: [bool; 3], at: u64) {
        let known = self.refused.iter().position(|r| r.port == port && r.channel == channel && r.until == u64::MAX);
        let k = known.unwrap_or_else(|| {
            self.refused.push(Refused { port, channel, since: [0; 3], until: u64::MAX });
            self.refused.len() - 1
        });
        let Some(r) = self.refused.get_mut(k) else { return };
        for (since, _) in r.since.iter_mut().zip(parts).filter(|(since, lacks)| *lacks && (**since == 0 || **since > at)) {
            *since = at;
        }
    }

    /// Whether `p` of track `i`, about to go out, is a program without its bank or a note without its
    /// program. What goes out and is lacked puts that right; a program that does not is lacked in turn.
    pub(super) fn lacks_patch(&mut self, i: usize, p: &Pending) -> bool {
        if self.refused.is_empty() {
            return false;
        }
        let (channel, port) = (self.channel_of(i, p), self.tracks.get(i).map(|t| t.port));
        let set = part(p.event.message());
        let mut lacks = false;
        for r in self.refused.iter_mut().filter(|r| Some(r.port) == port && r.channel == channel) {
            match set {
                Some(2) if r.lacks(0, p.arrival) || r.lacks(1, p.arrival) => {
                    if r.since[2] == 0 {
                        r.since[2] = p.arrival;
                    }
                    lacks = true;
                }
                Some(set) if r.lacks(set, p.arrival) => {
                    if let Some(since) = r.since.get_mut(set) {
                        *since = 0;
                    }
                }
                None => lacks |= restore::note_on(p.event.message()) && r.lacks(2, p.arrival),
                Some(_) => {}
            }
        }
        self.refused.retain(|r| r.since != [0; 3]);
        lacks
    }

    /// The bank and program group `p` of track `i` goes out: nothing refused on its channel before it is
    /// lacked any more.
    pub(super) fn group_goes(&mut self, i: usize, p: &Pending) {
        let (channel, port) = (p.event.bytes[0] & 0x0F, self.tracks.get(i).map(|t| t.port));
        for r in self.refused.iter_mut().filter(|r| Some(r.port) == port && r.channel == channel) {
            r.since.iter_mut().filter(|since| **since < p.arrival).for_each(|since| *since = 0);
        }
        self.refused.retain(|r| r.since != [0; 3]);
    }

    /// Playback jumped: the state in force where it lands is sent anew, so only what arrived before the
    /// jump and is still to go lacks what was refused.
    pub(super) fn jump_refusals(&mut self) {
        let mut refused = std::mem::take(&mut self.refused);
        refused.retain(|r| {
            let of_its_lap = |p: &Pending| p.arrival < r.until;
            r.until == u64::MAX || self.pending.iter().any(of_its_lap) || self.waiting.iter_mut().any(|w| of_its_lap(w.item_mut()))
        });
        let until = self.seq + 1;
        refused.iter_mut().for_each(|r| r.until = r.until.min(until));
        self.refused = refused;
    }
}
