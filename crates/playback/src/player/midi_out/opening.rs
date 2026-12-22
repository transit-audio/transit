//! The state of a track that became heard while playing (ADR 0071 C2, #888) on its way out. That track
//! pays for it, not the tracks beside it: everything else due on the port goes first, and a
//! restoration message, and each message that waited for one, is handed to the port only when nothing is
//! on the wire, so what comes due next has at most that one message ahead of it. Only the opened track's own notes wait for its state,
//! and what follows them on that track with them: late within [`RESTORE_BOUND_NS`], else withheld and
//! reported.
//!
//! A neighbor's own messages keep their order; what changes is their order against the restoration,
//! on a channel both use:
//!
//! * a controller, bend or pressure that arrived after the restoration is the later write: the older
//!   value is not sent behind it;
//! * a bank and program group is one indivisible unit on its channel: a neighbor's bank select or
//!   program waits for the whole of the restoration's, which then goes ahead of all else owed, and what
//!   follows it on that channel waits with it. Neither program may land on the other's bank. On a DIN
//!   port that is at most a message on the wire and a group: 3.52 ms.
use super::restore::note_on;
use super::*;

/// A restoration due and not sent yet.
pub(super) struct Owed {
    port: usize,
    item: Pending,
    /// A message of a bank and program group whose first one went.
    begun: bool,
}

impl Owed {
    pub(super) fn item_mut(&mut self) -> &mut Pending {
        &mut self.item
    }

    fn channel(&self) -> u8 {
        self.item.event.bytes[0] & 0x0F
    }

    pub(super) fn goes_to(&self, port: usize) -> bool {
        self.port == port
    }

    /// Part or whole of a bank and program group.
    fn patch(&self) -> bool {
        self.begun || matches!(self.item.event.kind, Kind::RestorePatch { .. })
    }
}

/// What a message sets: its kind and controller number. `None`: a note.
fn sets(message: &[u8]) -> Option<(u8, u8)> {
    match message {
        [status, number, ..] if status & 0xF0 == 0xB0 => Some((0xB0, *number)),
        [status, ..] if matches!(status & 0xF0, 0xC0 | 0xD0 | 0xE0) => Some((status & 0xF0, 0)),
        _ => None,
    }
}

const fn is_patch(set: (u8, u8)) -> bool {
    matches!(set, (0xB0, 0 | 32) | (0xC0, _))
}

/// Messages that keep their order among themselves while they wait: a track's own of one origin on one
/// channel. Another channel's never wait with them.
type Line = (u64, bool, u8);

fn line(p: &Pending) -> Line {
    (p.event.track, p.origin == Origin::Echo, p.event.bytes[0] & 0x0F)
}

impl Worker {
    fn place_of(&self, track: u64) -> Option<usize> {
        self.tracks.iter().position(|t| t.key == track)
    }

    /// The due restoration `item` waits for its turn on its port.
    pub(super) fn owe(&mut self, item: Pending) {
        if let Some(port) = self.place_of(item.event.track).and_then(|i| self.tracks.get(i)).map(|t| t.port) {
            self.owed.push(Owed { port, item, begun: false });
        }
    }

    /// The zero-based channel message `p` of track `i` leaves on.
    fn channel_of(&self, i: usize, p: &Pending) -> u8 {
        let channel = p.event.bytes[0] & 0x0F;
        match (p.origin, self.tracks.get(i)) {
            (Origin::Echo, Some(t)) => t.destination.channel.resolve(channel),
            _ => channel,
        }
    }

    /// Whether message `p` of track `i` has to wait: a note whose channel's state is still owed, a
    /// bank select or program that meets an owed group, or anything behind such a message.
    pub(super) fn queues(&self, i: usize, p: &Pending) -> bool {
        self.waiting.iter().any(|w| line(w) == line(p)) || self.owes(i, p) || self.meets_group(i, p)
    }

    /// Whether `p` is a bank select or a program on a channel whose bank and program group of an
    /// earlier arrival is owed.
    fn meets_group(&self, i: usize, p: &Pending) -> bool {
        let Some(port) = self.tracks.get(i).filter(|t| p.origin == Origin::Playback || t.destination.echo).map(|t| t.port) else {
            return false;
        };
        let channel = self.channel_of(i, p);
        sets(p.event.message()).is_some_and(is_patch)
            && self
                .owed
                .iter()
                .any(|o| o.port == port && o.channel() == channel && o.patch() && o.item.arrival < p.arrival && self.would_send(&o.item, port))
    }

    /// Whether track `i`'s note-on `p` depends on a restoration of its opening that has not gone:
    /// owed now, or due later (another track's output offset).
    fn owes(&self, i: usize, p: &Pending) -> bool {
        let Some(track) = self.tracks.get(i).filter(|t| t.opened != 0 && p.origin == Origin::Playback && note_on(p.event.message())) else {
            return false;
        };
        let channel = p.event.bytes[0] & 0x0F;
        let before = |q: &Pending| q.event.bytes[0] & 0x0F == channel && q.arrival < p.arrival && q.arrival <= track.opened;
        self.owed.iter().any(|o| o.port == track.port && before(&o.item) && self.would_send(&o.item, o.port))
            || self.pending.iter().any(|q| {
                q.event.yields()
                    && before(q)
                    && self.place_of(q.event.track).and_then(|t| self.tracks.get(t)).is_some_and(|t| t.port == track.port)
                    && self.would_send(q, track.port)
            })
    }

    /// `message`, about to go to track `i`'s port on its zero-based `channel`, arrived at `arrival`:
    /// what an opening still owes there of an earlier arrival goes first or not at all.
    pub(super) fn meet_owed(&mut self, i: usize, channel: u8, message: &[u8], arrival: u64) {
        let (Some(set), Some(port)) = (sets(message), self.tracks.get(i).map(|t| t.port)) else { return };
        if is_patch(set) {
            while let Some(k) = self.owed.iter().position(|o| o.port == port && o.channel() == channel && o.patch() && o.item.arrival < arrival) {
                self.send_owed(k);
            }
        } else {
            self.owed.retain(|o| {
                o.port != port || o.channel() != channel || o.item.arrival >= arrival || o.patch() || sets(o.item.event.message()) != Some(set)
            });
        }
    }

    /// A jump's restoration `p` for track `i` stands for what an opening before it owes of its kind.
    pub(super) fn supersede(&mut self, i: usize, p: &Pending) {
        let Some(port) = self.tracks.get(i).map(|t| t.port) else { return };
        let channel = p.event.bytes[0] & 0x0F;
        let patch = matches!(p.event.kind, Kind::RestorePatch { .. });
        let set = sets(p.event.message());
        self.owed.retain(|o| {
            let same = if patch { o.patch() } else { !o.patch() && sets(o.item.event.message()) == set };
            o.port != port || o.channel() != channel || o.item.arrival > p.arrival || !same
        });
    }

    /// Track `track` ends or jumps at `arrival`: its openings owe nothing more, and its notes that
    /// waited are withheld and reported.
    pub(super) fn end_opening(&mut self, track: u64, arrival: u64) {
        let notes = self.drop_opening(track, arrival);
        if let Some(i) = self.place_of(track) {
            (0..notes).for_each(|_| self.withhold(i, WithheldWhy::Restoring));
        }
    }

    /// Drops what `track`'s openings owe and what waits on it up to `arrival`: the notes among it.
    pub(super) fn drop_opening(&mut self, track: u64, arrival: u64) -> usize {
        self.owed.retain(|o| o.item.event.track != track || o.item.arrival > arrival);
        let ends = |w: &Pending| w.event.track == track && w.origin == Origin::Playback && w.arrival <= arrival;
        let notes = self.waiting.iter().filter(|w| ends(w) && note_on(w.event.message())).count();
        self.waiting.retain(|w| !ends(w));
        notes
    }

    /// Stop, a panic or the exit: nothing is owed and no playback waits. Live input goes on.
    pub(super) fn forget_openings(&mut self) {
        self.owed.clear();
        self.waiting.retain(|w| w.origin == Origin::Echo);
    }

    /// The live input of `track` that waits goes out now, behind the group it waits for: its route ends.
    pub(super) fn send_waiting_echo(&mut self, track: u64) {
        while let Some(k) = self.waiting.iter().position(|w| w.event.track == track && w.origin == Origin::Echo) {
            let p = self.waiting.remove(k);
            if let Some(i) = self.place_of(track) {
                self.play(i, &p);
            }
        }
    }

    /// Behind everything due at `now`: on every port with nothing on the wire the next message that
    /// waited and whose state has gone, else the next owed one.
    pub(super) fn send_openings(&mut self, now: u64) {
        if self.owed.is_empty() && self.waiting.is_empty() {
            return;
        }
        self.let_go(now);
        while let Some(k) = self.next_owed(now) {
            self.send_owed(k);
            self.let_go(now);
        }
    }

    /// The owed restoration to send at `now`, on a port whose wire is free: the group a neighbor's bank
    /// select or program waits for, then the rest of a group begun, then the channel whose note is due first among those waiting or due within the bound, then the
    /// order of arrival. What would send nothing is dropped.
    fn next_owed(&mut self, now: u64) -> Option<usize> {
        let mut owed = std::mem::take(&mut self.owed);
        owed.retain(|o| self.would_send(&o.item, o.port));
        self.owed = owed;
        let free = |o: &&Owed| self.ports.get(o.port).is_none_or(|p| p.wire_free <= now);
        let port = self.owed.iter().find(free)?.port;
        let mut wanted = 0u16;
        for w in self.waiting.iter().filter(|w| sets(w.event.message()).is_some_and(is_patch)) {
            if let Some(i) = self.place_of(w.event.track).filter(|&i| self.tracks.get(i).is_some_and(|t| t.port == port)) {
                wanted |= 1 << self.channel_of(i, w);
            }
        }
        let mut first = [u64::MAX; 16];
        let soon = self.pending.iter().take_while(|p| p.deadline <= now.saturating_add(RESTORE_BOUND_NS));
        for p in self.waiting.iter().chain(soon).filter(|p| p.origin == Origin::Playback && note_on(p.event.message())) {
            let opened = self.place_of(p.event.track).and_then(|i| self.tracks.get(i)).is_some_and(|t| t.port == port && t.opened != 0);
            if let Some(slot) = first.get_mut(usize::from(p.event.bytes[0] & 0x0F)).filter(|_| opened) {
                *slot = (*slot).min(p.due);
            }
        }
        let waited = |o: &Owed| o.patch() && wanted & (1 << o.channel()) != 0;
        let turn = |o: &Owed| (!waited(o), !o.begun, first.get(usize::from(o.channel())).copied().unwrap_or(u64::MAX), o.item.arrival);
        self.owed.iter().enumerate().filter(|(_, o)| o.port == port).min_by_key(|(_, o)| turn(o)).map(|(k, _)| k)
    }

    /// Sends the owed restoration `k`: of a bank and program group its first message, the rest owed in
    /// its place (decided once, against what the port was last sent at its first).
    fn send_owed(&mut self, k: usize) {
        let mut o = self.owed.remove(k);
        if let Kind::RestorePatch { quiet, group } = o.item.event.kind {
            let last = quiet.then(|| self.ports.get(o.port).map(|p| p.sent.patch(o.channel()))).flatten();
            let of = |(bytes, len)| Pending { event: OutEvent { kind: Kind::Restore { quiet: false }, bytes, len, ..o.item.event }, ..o.item };
            let mut messages = group.messages(o.channel(), last.as_ref()).into_iter().flatten().map(of);
            let Some(first) = messages.next() else { return };
            let rest: Vec<Owed> = messages.map(|item| Owed { port: o.port, item, begun: true }).collect();
            self.owed.splice(k..k, rest);
            o.item = first;
        }
        let Some(i) = self.place_of(o.item.event.track) else { return };
        self.deliver(i, Origin::Playback, o.item.event);
        let gone = self.ports.get(o.port).map_or(0, |p| p.wire_free);
        for t in self.tracks.iter_mut().filter(|t| t.port == o.port && o.item.arrival <= t.opened) {
            if let Some(ready) = t.ready.get_mut(usize::from(o.item.event.bytes[0] & 0x0F)) {
                *ready = gone;
            }
        }
    }

    /// `track` leaves its port: what it owes there that another opened track's notes wait for is that
    /// track's to send.
    pub(super) fn hand_over(&mut self, track: u64) {
        for o in self.owed.iter_mut().filter(|o| o.item.event.track == track) {
            let other = self.tracks.iter().find(|t| t.key != track && t.port == o.port && o.item.arrival <= t.opened);
            if let Some(t) = other {
                o.item.event.track = t.key;
            }
        }
    }

    /// The waiting messages whose state has gone are sent, each once its port's wire is free, in each
    /// line's order; a note past the bound is withheld and reported.
    fn let_go(&mut self, now: u64) {
        let mut held: Vec<Line> = Vec::new();
        let mut k = 0;
        while let Some(&p) = self.waiting.get(k) {
            if held.contains(&line(&p)) {
                k += 1;
                continue;
            }
            let place = self.place_of(p.event.track);
            let turn = place.map_or(0, |i| self.turn_of(i, &p));
            if turn > now {
                held.push(line(&p));
                k += 1;
                continue;
            }
            self.waiting.remove(k);
            let Some(i) = place else { continue };
            if self.owes(i, &p) {
                self.keep_back(i, p.event.message(), WithheldWhy::Restoring);
            } else {
                self.play(i, &p);
            }
        }
    }

    /// When the waiting message `p` of track `i`, the first of its line, is to be decided: past the
    /// bound while what it waits for is owed, else when its port's wire is free.
    fn turn_of(&self, i: usize, p: &Pending) -> u64 {
        if self.owes(i, p) || self.meets_group(i, p) {
            return p.due.saturating_add(RESTORE_BOUND_NS + 1);
        }
        self.tracks.get(i).and_then(|t| self.ports.get(t.port)).map_or(0, |port| port.wire_free)
    }

    /// Message `p` of track `i` goes out, unless its note is held back ([`Self::held_back`]).
    pub(super) fn play(&mut self, i: usize, p: &Pending) {
        let echo = p.origin == Origin::Echo;
        if !echo || self.tracks.get(i).is_some_and(|t| t.destination.echo) || transit_midi_io::is_release(p.event.message()) {
            self.meet_owed(i, self.channel_of(i, p), p.event.message(), p.arrival);
        }
        if echo || !self.held_back(i, p.due, p.event.message()) {
            self.deliver(i, p.origin, p.event);
        }
    }

    /// The next instant an opening has something to do: a port's wire is free for it, or a waiting
    /// note is past the bound.
    pub(super) fn opening_due(&self) -> Option<u64> {
        let free = self.owed.iter().map(|o| self.ports.get(o.port).map_or(0, |p| p.wire_free));
        let mut seen: Vec<Line> = Vec::new();
        let turns = self.waiting.iter().filter_map(|w| {
            if seen.contains(&line(w)) {
                return None;
            }
            seen.push(line(w));
            Some(self.place_of(w.event.track).map_or(0, |i| self.turn_of(i, w)))
        });
        free.chain(turns).min()
    }
}
