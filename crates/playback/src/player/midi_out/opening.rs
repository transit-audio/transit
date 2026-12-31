//! The state of a track that became heard while playing (ADR 0071 C2, #888) on its way out. That track
//! pays for it, not the tracks beside it: everything else due on the port goes first, and a
//! restoration message, and each message that waited for one, is handed to the port only when nothing
//! is on the wire, so what comes due next has at most that one message ahead of it. Only the opened
//! track's own notes wait for its state, and what follows them on that track and channel with them:
//! late within [`RESTORE_BOUND_NS`], else withheld and reported.
//!
//! A neighbor's own messages keep their order; what changes is their order against the restoration,
//! on a channel both use:
//!
//! * a controller, bend or pressure that arrived after the restoration is the later write: the older
//!   value is not sent behind it;
//! * a bank and program group is one indivisible unit on its channel: a neighbor's bank select or
//!   program waits for the whole of the restoration's, which then goes ahead of all else owed. While
//!   one waits, everything of later arrival on that port and channel queues behind it, whichever track
//!   it is of, live input included. No program lands on another's bank, and no note on a program that
//!   was not in force at its time;
//! * a note still waiting for its own track's state when a later program goes is withheld and reported:
//!   the opened track pays, not the program.
//!
//! That wait is bounded by what was already due ahead of the program on that wire: the message leaving,
//! every group owed on its channel, and each note of the opened track that was due before the program
//! and needs an earlier group. Nothing due after it on its channel goes first; what other channels have
//! due meanwhile keeps its time and adds its own. A group is up to five messages, 14 bytes: the bank
//! that selected the program, the program, the bank latched since. On a DIN port (320 us a byte) a
//! message on the wire and such a group take 5.44 ms, 6.40 ms with one such note, 8.32 ms with three,
//! 10.88 ms with two groups and one note; with the usual group of 8 bytes and no note, 3.52 ms. So a
//! neighbor's program can go more than [`RESTORE_BOUND_NS`] late. It is late, and what
//! queued behind it is too; the opened track's note that would start past that bound is withheld, and
//! adds nothing. Nothing goes faster past a limit.
//!
//! The group can be waited for before it comes: while the audio side still reads the opened track's
//! state, it names the channels ([`Kind::Banks`]), and a bank select or program that arrives there
//! after that waits as behind a group owed ([`BankToCome`]), with what comes behind it. That takes as
//! long as the reading does; on a channel not named nothing waits for it. A jump's state is waited for
//! in the same way by live input alone: the audio side keeps the clips' programs itself, and a clip's own
//! bank select or program there means that the group will not come. What was played live before it can
//! then not be given its bank: it is withheld and reported ([`Worker::clip_selects`]).
//!
//! What is owed is bounded: a newer value replaces the older one of its kind, unless something waiting
//! between the two needs the older ([`Worker::merge_owed`]). Past [`MAX_OWED`] a bank and program group
//! is given up only together with the programs that need it: withheld and reported, never sent on another
//! bank.
use super::restore::note_on;
use super::*;

/// A restoration due and not sent yet.
pub(super) struct Owed {
    port: usize,
    item: Pending,
    /// A message of a bank and program group whose first one went.
    begun: bool,
}

/// A channel and what is set there (its kind and controller number); `None`: the bank and program.
type OwedKind = (u8, Option<(u8, u8)>);

impl Owed {
    pub(super) fn item_mut(&mut self) -> &mut Pending {
        &mut self.item
    }

    fn channel(&self) -> u8 {
        self.item.event.bytes[0] & 0x0F
    }

    fn kind(&self) -> OwedKind {
        (self.channel(), if self.patch() { None } else { sets(self.item.event.message()) })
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

/// `p` is a bank select or a program.
fn changes_patch(p: &Pending) -> bool {
    p.event.kind == Kind::Message && sets(p.event.message()).is_some_and(is_patch)
}

/// A pedal ([`PEDALS`]) going down.
fn holds(message: &[u8]) -> bool {
    pedal(message).is_some() && message.get(2).is_some_and(|value| *value >= 64)
}

/// A message due that waits: for its track's state, for a bank and program group, or behind one that
/// does.
pub(super) struct Waiting {
    port: usize,
    /// The zero-based channel it leaves on.
    channel: u8,
    /// In its channel's queue: a bank select or program, or of later arrival than one that waited.
    queued: bool,
    item: Pending,
}

/// Messages that keep their order among themselves while they wait: a track's own of one origin on one
/// channel.
type Line = (u64, bool, u8);

impl Waiting {
    pub(super) fn item_mut(&mut self) -> &mut Pending {
        &mut self.item
    }

    pub(super) fn is_of(&self, track: u64) -> bool {
        self.item.event.track == track
    }

    fn line(&self) -> Line {
        (self.item.event.track, self.item.origin == Origin::Echo, self.channel)
    }

    fn on(&self, port: usize, channel: u8) -> bool {
        self.port == port && self.channel == channel
    }

    /// A note-on of playback: what a track's state is waited for by.
    fn played_note(&self) -> bool {
        self.item.origin == Origin::Playback && note_on(self.item.event.message())
    }
}

/// How often a place a track left is looked at while what it still sends waits for a group to come.
const BANK_LOOK_NS: u64 = 1_000_000;

/// A channel whose bank and program group is still to come from the audio side ([`Kind::Banks`]).
pub(super) struct BankToCome {
    /// The port as the audio side names it, and here.
    key: u64,
    port: usize,
    channel: u8,
    /// What arrived after this waits for the group.
    since: u64,
    /// When the audio side last named the channel.
    named: u64,
    /// Playback's bank selects and programs that arrived before this wait too, not only live ones:
    /// `u64::MAX` while the audio side names the channel for them.
    clips: u64,
    /// The audio side no longer names the channel, but what ends the wait is still scheduled.
    ending: bool,
}

impl BankToCome {
    /// Whether `p`, a bank select or program on the channel, waits for the group.
    fn keeps(&self, p: &Pending) -> bool {
        self.since < p.arrival && (p.arrival < self.clips || played_live(p))
    }

    /// Whether `p`, a bank select or program on the channel, is a clip's that takes the group's place.
    fn replaced_by(&self, p: &Pending) -> bool {
        self.named < p.arrival && self.clips <= p.arrival && !played_live(p)
    }
}

/// Live input, its route still there or not ([`Worker::end_echo`]).
fn played_live(p: &Pending) -> bool {
    p.origin == Origin::Echo || (p.event.kind == Kind::Message && p.awaited != 0)
}

/// The most restorations owed on one port. The kinds of 16 channels are under half of it; more are
/// older values that waiting messages need.
pub(super) const MAX_OWED: usize = 4_096;

impl Worker {
    pub(super) fn place_of(&self, track: u64) -> Option<usize> {
        self.tracks.iter().position(|t| t.key == track)
    }

    /// Of the port of `track`, which the audio side calls `key`, the groups of the channels `live` are
    /// still to come, and of no other channel; playback waits for those of `clips`.
    pub(super) fn await_banks(&mut self, track: u64, key: u64, clips: u16, live: u16) {
        let known = self.banks.iter().find(|b| b.key == key).map(|b| b.port);
        self.seq += 1;
        let seq = self.seq;
        for b in self.banks.iter_mut().filter(|b| b.key == key) {
            let bit = 1 << b.channel;
            b.ending = live & bit == 0;
            if !b.ending {
                b.named = seq;
                b.clips = if clips & bit != 0 { u64::MAX } else { b.clips.min(seq) };
            }
        }
        self.end_waits();
        let Some(port) = known.or_else(|| self.place_of(track).and_then(|i| self.tracks.get(i)).map(|t| t.port)) else { return };
        for channel in (0..16u8).filter(|c| live & (1 << c) != 0) {
            if !self.banks.iter().any(|b| b.key == key && b.channel == channel) {
                let clips = if clips & (1 << channel) != 0 { u64::MAX } else { 0 };
                self.banks.push(BankToCome { key, port, channel, since: seq, named: seq, clips, ending: false });
            }
        }
    }

    /// The channels no longer named are waited on until what ends the wait has gone out: the group that
    /// came, or the clip's own bank select or program in its place. Runs behind each pass, so that is
    /// never in the pass's batch.
    pub(super) fn end_waits(&mut self) {
        if !self.banks.iter().any(|b| b.ending) {
            return;
        }
        let mut banks = std::mem::take(&mut self.banks);
        banks.retain(|b| {
            let ends = |p: &Pending| match p.event.kind {
                Kind::RestorePatch { .. } => p.awaited != 0,
                _ => changes_patch(p) && b.replaced_by(p),
            };
            !b.ending || self.pending.iter().any(|p| ends(p) && p.event.bytes[0] & 0x0F == b.channel && self.on_port(p, b.port).is_some())
        });
        self.banks = banks;
    }

    /// A jump takes back what of playback is `gone`: a group that was waited for among it is waited for
    /// still, until the audio side says otherwise (it does, behind every jump).
    pub(super) fn bank_taken_back(&mut self, gone: impl Fn(&Pending) -> bool) {
        for k in 0..self.pending.len() {
            let Some(p) = self.pending.get(k).filter(|p| p.awaited != 0 && matches!(p.event.kind, Kind::RestorePatch { .. }) && gone(p)) else {
                continue;
            };
            let (since, channel, place) = (p.awaited, p.event.bytes[0] & 0x0F, self.place_of(p.event.track));
            let port = place.and_then(|i| self.tracks.get(i)).map(|t| t.port);
            for b in self.banks.iter_mut().filter(|b| Some(b.port) == port && b.channel == channel) {
                (b.since, b.ending) = (b.since.min(since), false);
            }
        }
    }

    /// Since when live input on `channel` of `port` waits for a group whose place a clip's bank select or
    /// program of arrival `at` takes; `None`: none does.
    pub(super) fn replaced_group(&self, port: usize, channel: u8, at: u64) -> Option<u64> {
        self.banks.iter().find(|b| b.port == port && b.channel == channel && b.named < at && b.clips <= at).map(|b| b.since)
    }

    /// Playback's own `p` of track `i` is about to go. Where only live input waits for a group, a clip's
    /// bank select or program means that the group does not come: `p` keeps its time, the wait is over,
    /// and what was played live before it and waited has no bank to go on. That is withheld and reported,
    /// with the notes behind it.
    pub(super) fn clip_selects(&mut self, i: usize, p: &Pending) {
        if !changes_patch(p) {
            return;
        }
        let (channel, port) = (self.channel_of(i, p), self.tracks.get(i).map(|t| t.port));
        let over = |b: &BankToCome| Some(b.port) == port && b.channel == channel && b.replaced_by(p);
        if let Some(b) = self.banks.iter().position(over).map(|k| self.banks.swap_remove(k)) {
            self.withhold_behind_patch(b.port, channel, b.since, u64::MAX, false);
        }
    }

    /// The group of `channel` on `port` came: since when it was waited for (0: it was not). What arrives
    /// from now on waits for another one, while that is still to come.
    pub(super) fn bank_came(&mut self, port: usize, channel: u8) -> u64 {
        let Some(bank) = self.banks.iter_mut().find(|b| b.port == port && b.channel == channel) else { return 0 };
        self.seq += 1;
        std::mem::replace(&mut bank.since, self.seq)
    }

    /// The due restoration `item` waits for its turn on its port. Its port and kind, for
    /// [`Self::merge_owed`] at the end of the pass.
    pub(super) fn owe(&mut self, item: Pending) -> Option<(usize, OwedKind)> {
        let port = self.place_of(item.event.track).and_then(|i| self.tracks.get(i)).map(|t| t.port)?;
        let new = Owed { port, item, begun: false };
        let kind = new.kind();
        self.owed.push(new);
        Some((port, kind))
    }

    /// A pass added restorations of these ports and kinds, and what it played stands in `waiting` or is
    /// gone: each older value of the kinds that nothing needs is dropped, so a track silenced and heard
    /// again and again owes its state once. No port owes more than [`MAX_OWED`].
    pub(super) fn merge_owed(&mut self, mut added: Vec<(usize, OwedKind)>) {
        added.sort_unstable();
        added.dedup();
        for &(port, kind) in &added {
            self.merge(port, kind, false);
        }
        added.dedup_by_key(|a| a.0);
        for (port, _) in added {
            if self.owed_on(port) > MAX_OWED {
                self.shed(port);
            }
        }
    }

    /// How many restorations of each port, channel and kind are owed, a group begun aside.
    #[cfg(test)]
    pub(super) fn owed_each(&self) -> std::collections::BTreeMap<(usize, OwedKind), usize> {
        let mut each = std::collections::BTreeMap::new();
        for o in self.owed.iter().filter(|o| !o.begun) {
            *each.entry((o.port, o.kind())).or_default() += 1;
        }
        each
    }

    fn owed_on(&self, port: usize) -> usize {
        self.owed.iter().filter(|o| o.port == port).count()
    }

    /// Of the restorations of one `kind` owed on `port`, each older one that nothing between it and the
    /// next needs is dropped: with `all`, a needed one too, counted. A track that waited for the older
    /// waits for the newer.
    fn merge(&mut self, port: usize, kind: OwedKind, all: bool) {
        let alike = |o: &Owed| !o.begun && o.port == port && o.kind() == kind;
        let mut arrivals: Vec<(u64, u64)> = self.owed.iter().filter(|o| alike(o)).map(|o| (o.item.arrival, o.item.since())).collect();
        arrivals.sort_unstable();
        let mut stale: Vec<u64> = Vec::new();
        for (&(older, from), &(newer, to)) in arrivals.iter().zip(arrivals.iter().skip(1)) {
            if self.needed(port, kind, older..newer, from..to) {
                if !all {
                    continue;
                }
                self.counters.dropped.fetch_add(1, Ordering::Relaxed);
            }
            stale.push(older);
            for t in self.tracks.iter_mut().filter(|t| t.port == port && (older..newer).contains(&t.opened)) {
                t.opened = newer;
            }
        }
        self.owed.retain(|o| !(alike(o) && stale.contains(&o.item.arrival)));
    }

    /// Whether a message needs the restoration of `kind` that arrived at the start of `notes` on `port`,
    /// and not the next one, at its end: an opened track's note that arrived between them, or for a bank
    /// and program a neighbor's that arrived within `patches` (since when each is waited for).
    fn needed(&self, port: usize, kind: OwedKind, notes: std::ops::Range<u64>, patches: std::ops::Range<u64>) -> bool {
        self.waiting.iter().map(|w| &w.item).chain(&self.pending).any(|m| {
            let (note, patch) = (notes.contains(&m.arrival), kind.1.is_none() && patches.contains(&m.arrival) && changes_patch(m));
            if !note && !patch {
                return false;
            }
            let Some(i) = self.place_of(m.event.track) else { return false };
            let Some(t) = self.tracks.get(i).filter(|t| t.port == port) else { return false };
            let note = note && m.origin == Origin::Playback && note_on(m.event.message()) && t.opened >= notes.start;
            self.channel_of(i, m) == kind.0 && (note || patch)
        })
    }

    /// Too much is owed on `port`: the notes that keep older values there are withheld and reported, and
    /// of each kind only the newest value is kept, but for the bank and program groups a waiting bank
    /// select or program needs. Where those alone are too many, the oldest go
    /// ([`Self::give_up_groups`]).
    fn shed(&mut self, port: usize) {
        let mut notes: Vec<Pending> = self.waiting.iter().map(|w| w.item).chain(self.pending.iter().copied()).collect();
        notes.retain(|p| p.event.kind == Kind::Message && self.on_port(p, port).is_some_and(|i| self.owes(i, p, true)));
        self.waiting.retain(|w| !notes.iter().any(|n| n.arrival == w.item.arrival));
        self.pending.retain(|p| !notes.iter().any(|n| n.arrival == p.arrival));
        for p in notes {
            if let Some(i) = self.place_of(p.event.track) {
                self.keep_back(i, p.event.message(), WithheldWhy::Restoring);
            }
        }
        let mut kinds: Vec<OwedKind> = self.owed.iter().filter(|o| o.port == port).map(Owed::kind).collect();
        kinds.sort_unstable();
        kinds.dedup();
        for kind in kinds {
            self.merge(port, kind, kind.1.is_some());
        }
        self.give_up_groups(port, self.owed_on(port).saturating_sub(MAX_OWED));
    }

    /// Drops the `excess` oldest of the bank and program groups owed on `port` that a newer one of their
    /// channel follows. What needs a dropped group does not go on another bank: it is withheld and
    /// reported, and what comes behind the newer group sounds on that.
    fn give_up_groups(&mut self, port: usize, excess: usize) {
        if excess == 0 {
            return;
        }
        // Of each group: its arrival, since when it is waited for, and its channel.
        let of = |o: &Owed| (o.item.arrival, o.item.since(), o.channel());
        let mut groups: Vec<(u64, u64, u8)> = self.owed.iter().filter(|o| o.port == port && !o.begun && o.patch()).map(of).collect();
        groups.sort_unstable();
        let mut older = groups.iter();
        let mut given_up = Vec::new();
        while let Some(&group) = older.next().filter(|_| given_up.len() < excess) {
            given_up.extend(older.clone().find(|newer| newer.2 == group.2).map(|&newer| (group, newer)));
        }
        for &((from, since, channel), (to, until, _)) in &given_up {
            self.withhold_behind_patch(port, channel, since, until, true);
            for t in self.tracks.iter_mut().filter(|t| t.port == port && (from..to).contains(&t.opened)) {
                t.opened = to;
            }
        }
        self.owed.retain(|o| o.port != port || o.begun || !o.patch() || !given_up.iter().any(|g| g.0 == of(o)));
    }

    /// Of what arrived between `from` and `to` for `channel` of `port`, every bank select and program,
    /// and each note-on from the first of those on, is withheld and reported: of what waits, and with
    /// `scheduled` also of what is not due yet.
    fn withhold_behind_patch(&mut self, port: usize, channel: u8, from: u64, to: u64, scheduled: bool) {
        let depends = |p: &Pending| {
            let sent = |i: &usize| p.origin == Origin::Playback || self.echoes(*i, p.event.message());
            from < p.arrival
                && p.arrival < to
                && (changes_patch(p) || (p.event.kind == Kind::Message && note_on(p.event.message())))
                && self.on_port(p, port).filter(sent).is_some_and(|i| self.channel_of(i, p) == channel)
        };
        let later = self.pending.iter().copied().filter(|_| scheduled);
        let mut gone: Vec<Pending> = self.waiting.iter().map(|w| w.item).chain(later).filter(depends).collect();
        let Some(first) = gone.iter().filter(|p| changes_patch(p)).map(|p| p.arrival).min() else { return };
        gone.retain(|p| p.arrival >= first);
        gone.sort_unstable_by_key(|p| p.arrival);
        let goes = |p: &Pending| gone.binary_search_by_key(&p.arrival, |g| g.arrival).is_ok();
        self.waiting.retain(|w| !goes(&w.item));
        self.pending.retain(|p| !goes(p));
        for p in &gone {
            let Some(i) = self.place_of(p.event.track) else { continue };
            if p.origin == Origin::Playback && note_on(p.event.message()) {
                self.keep_back(i, p.event.message(), WithheldWhy::Restoring);
            } else {
                self.withhold(i, WithheldWhy::Restoring);
            }
        }
    }

    /// The place of `p`'s track, if that is on `port`.
    fn on_port(&self, p: &Pending, port: usize) -> Option<usize> {
        self.place_of(p.event.track).filter(|&i| self.tracks.get(i).is_some_and(|t| t.port == port))
    }

    /// The zero-based channel message `p` of track `i` leaves on.
    pub(super) fn channel_of(&self, i: usize, p: &Pending) -> u8 {
        let channel = p.event.bytes[0] & 0x0F;
        match (p.origin, self.tracks.get(i)) {
            (Origin::Echo, Some(t)) => t.destination.channel.resolve(channel),
            _ => channel,
        }
    }

    /// Whether message `p` of track `i` has to wait: a note whose channel's state is still owed, a bank
    /// select or program that meets an owed group or anything waiting on its channel, or anything
    /// behind such a message.
    pub(super) fn queues(&self, i: usize, p: &Pending) -> bool {
        let Some(t) = self.tracks.get(i) else { return false };
        let channel = self.channel_of(i, p);
        let line = (p.event.track, p.origin == Origin::Echo, channel);
        // The end of a key or pedal that still waits goes behind it, if that goes.
        let key = |q: &Pending| q.event.bytes[1] & 0x7F;
        let pressed = |w: &Waiting| w.line() == line && (note_on(w.item.event.message()) || holds(w.item.event.message())) && key(&w.item) == key(p);
        let ends = transit_midi_io::is_release(p.event.message());
        if p.origin == Origin::Echo && !self.echoes(i, p.event.message()) && !(ends && self.waiting.iter().any(pressed)) {
            return false;
        }
        self.waiting.iter().any(|w| w.on(t.port, channel) && (w.queued || changes_patch(p) || w.line() == line))
            || self.owes(i, p, true)
            || self.meets_group(i, p)
    }

    /// `p` of track `i`, which [`Self::queues`], waits.
    pub(super) fn wait_turn(&mut self, i: usize, p: Pending) {
        let Some(port) = self.tracks.get(i).map(|t| t.port) else { return };
        if self.waiting.len() >= PENDING && !p.event.protected() {
            self.counters.dropped.fetch_add(1, Ordering::Relaxed);
            self.refuse_patch(&p);
            return;
        }
        let channel = self.channel_of(i, &p);
        let queued = changes_patch(&p) || self.waiting.iter().any(|w| w.queued && w.on(port, channel));
        self.waiting.push(Waiting { port, channel, queued, item: p });
    }

    /// Whether `p` is a bank select or a program on a channel whose bank and program group waited for
    /// from before it is owed, due later, or still to come ([`Kind::Banks`]).
    fn meets_group(&self, i: usize, p: &Pending) -> bool {
        if !changes_patch(p) || (p.origin == Origin::Echo && !self.echoes(i, p.event.message())) {
            return false;
        }
        let Some(port) = self.tracks.get(i).map(|t| t.port) else { return false };
        let channel = self.channel_of(i, p);
        self.owed
            .iter()
            .any(|o| o.port == port && o.channel() == channel && o.patch() && o.item.since() < p.arrival && self.would_send(&o.item, port))
            || self.banks.iter().any(|b| b.port == port && b.channel == channel && b.keeps(p))
            || self.meets_group_of(i, p, &self.pending)
    }

    /// Whether `p` of track `i` is a bank select or a program that waits for a group of an opening among
    /// `later`, what is still to go: also one that would send nothing now, since what goes first may
    /// change that.
    pub(super) fn meets_group_of<'a>(&self, i: usize, p: &Pending, later: impl IntoIterator<Item = &'a Pending>) -> bool {
        if !changes_patch(p) || (p.origin == Origin::Echo && !self.echoes(i, p.event.message())) {
            return false;
        }
        let Some(port) = self.tracks.get(i).map(|t| t.port) else { return false };
        let channel = self.channel_of(i, p);
        later.into_iter().any(|q| {
            matches!(q.event.kind, Kind::RestorePatch { .. })
                && (q.event.yields() || q.awaited != 0)
                && q.event.bytes[0] & 0x0F == channel
                && q.since() < p.arrival
                && self.on_port(q, port).is_some()
        })
    }

    /// Whether track `i`'s note-on `p` depends on a restoration of its opening that has not gone:
    /// owed now, or due later (another track's output offset; looked for with `later`).
    fn owes(&self, i: usize, p: &Pending, later: bool) -> bool {
        let Some(track) = self.tracks.get(i).filter(|t| t.opened != 0 && p.origin == Origin::Playback && note_on(p.event.message())) else {
            return false;
        };
        let channel = p.event.bytes[0] & 0x0F;
        let before = |q: &Pending| q.event.bytes[0] & 0x0F == channel && q.arrival < p.arrival && q.arrival <= track.opened;
        self.owed.iter().any(|o| o.port == track.port && before(&o.item) && self.would_send(&o.item, o.port))
            || later
                && self.pending.iter().any(|q| {
                    q.event.yields()
                        && before(q)
                        && self.place_of(q.event.track).and_then(|t| self.tracks.get(t)).is_some_and(|t| t.port == track.port)
                        && self.would_send(q, track.port)
                })
    }

    /// `message`, about to go to track `i`'s port on its zero-based `channel`, arrived at `arrival`:
    /// what an opening still owes there of an earlier arrival goes first or not at all. A bank select or
    /// program finds a group owed only where a jump's restoration sends it at once ([`Self::supersede`]).
    pub(super) fn meet_owed(&mut self, i: usize, channel: u8, message: &[u8], arrival: u64) {
        let (Some(set), Some(port)) = (sets(message), self.tracks.get(i).map(|t| t.port)) else { return };
        if is_patch(set) {
            while let Some(k) = self.owed.iter().position(|o| o.port == port && o.channel() == channel && o.patch() && o.item.since() < arrival) {
                self.send_owed(k);
            }
        } else {
            self.owed.retain(|o| {
                o.port != port || o.channel() != channel || o.item.arrival >= arrival || o.patch() || sets(o.item.event.message()) != Some(set)
            });
        }
    }

    /// A jump's restoration `p` for track `i` stands for what an opening before it owes of its kind.
    /// What queued on its channel before it goes first, at once, as the jump's own state does.
    pub(super) fn supersede(&mut self, i: usize, p: &Pending) {
        let Some(port) = self.tracks.get(i).map(|t| t.port) else { return };
        let channel = p.event.bytes[0] & 0x0F;
        let patch = matches!(p.event.kind, Kind::RestorePatch { .. });
        let set = sets(p.event.message());
        while let Some(k) = self.waiting.iter().position(|w| w.queued && w.on(port, channel) && w.item.arrival < p.since()) {
            let item = self.waiting.remove(k).item;
            let Some(at) = self.place_of(item.event.track) else { continue };
            if self.owes(at, &item, true) {
                self.keep_back(at, item.event.message(), WithheldWhy::Restoring);
            } else {
                self.play(at, &item);
            }
        }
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
        let ends = |w: &Waiting| w.is_of(track) && w.item.origin == Origin::Playback && w.item.arrival <= arrival;
        let notes = self.waiting.iter().filter(|w| ends(w) && w.played_note()).count();
        self.waiting.retain(|w| !ends(w));
        notes
    }

    /// Stop, a panic or the exit: nothing is owed and no playback waits. Live input goes on. A note that
    /// waited in its channel's queue, behind a bank select or program, may be long overdue: it is reported.
    /// One that waited for its own track's state only (at most [`RESTORE_BOUND_NS`]) is not: Stop ends
    /// every note, also one due in its last milliseconds.
    pub(super) fn forget_openings(&mut self) {
        self.owed.clear();
        let overdue: Vec<u64> = self.waiting.iter().filter(|w| w.queued && w.played_note()).map(|w| w.item.event.track).collect();
        for track in overdue {
            if let Some(i) = self.place_of(track) {
                self.withhold(i, WithheldWhy::Restoring);
            }
        }
        self.waiting.retain(|w| w.item.origin == Origin::Echo);
    }

    /// The live route to `track` ends: of its input that waits, the notes and the pedals go nowhere (its
    /// release follows and ends what the echo holds), nor what the track would not send
    /// ([`worker::sends_live`]), and the rest keeps its turn, as playback, which no route stops.
    pub(super) fn end_echo(&mut self, track: &Track) {
        self.waiting.retain_mut(|w| {
            if !w.is_of(track.key) || w.item.origin != Origin::Echo {
                return true;
            }
            let message = w.item.event.message();
            let status = w.item.event.bytes[0] & 0xF0;
            if status < 0xB0 || pedal(message).is_some() || !worker::sends_live(track, true, message) {
                return false;
            }
            w.item.origin = Origin::Playback;
            w.item.awaited = w.item.arrival;
            w.item.event.bytes[0] = status | w.channel;
            true
        });
    }

    /// The place `track` left ends at this instant. A pedal it still had to press, owed or waiting, goes
    /// nowhere. A note that waits is withheld and reported, for it would end as it began. The releases
    /// that wait go now, whatever the wire has to carry. Of the rest only what neighbors wait behind
    /// stays: a bank select or program, and what queued behind one. A controller that waited ahead of
    /// it, behind the track's own note, is not sent: a neighbor may have sent its own since.
    pub(super) fn vacate(&mut self, track: u64) {
        self.owed.retain(|o| o.item.event.track != track || !holds(o.item.event.message()));
        let mut k = 0;
        while let Some(w) = self.waiting.get(k) {
            let (item, queued) = (w.item, w.queued);
            let message = item.event.message();
            let ends = transit_midi_io::is_release(message);
            let stays = queued && !ends && !holds(message) && !note_on(message);
            let Some(i) = self.place_of(track).filter(|_| item.event.track == track && !stays) else {
                k += 1;
                continue;
            };
            self.waiting.remove(k);
            if note_on(message) {
                self.keep_back(i, message, WithheldWhy::Restoring);
            } else if ends {
                self.play(i, &item);
            }
        }
    }

    /// The place `track` left still has something neighbors wait behind ([`Self::vacate`]), and when to
    /// look again.
    pub(super) fn still_queued(&self, track: u64, now: u64) -> Option<u64> {
        self.waiting.iter().any(|w| w.is_of(track)).then(|| self.opening_due().unwrap_or(now + BANK_LOOK_NS).max(now + 1))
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
    /// select or program waits for, then the rest of a group begun, then the channel whose note is due
    /// first among those waiting or due within the bound, then the order of arrival. What would send
    /// nothing is dropped, unless an older value of its kind goes before it.
    fn next_owed(&mut self, now: u64) -> Option<usize> {
        let keep: Vec<bool> = self
            .owed
            .iter()
            .map(|o| {
                let older = |q: &Owed| q.port == o.port && q.item.arrival < o.item.arrival && q.kind() == o.kind();
                self.would_send(&o.item, o.port) || self.owed.iter().any(older)
            })
            .collect();
        for (k, _) in keep.iter().enumerate().filter(|(_, keep)| !**keep) {
            // The port has what this group would set.
            if let Some((item, i)) = self.owed.get(k).filter(|o| o.patch()).map(|o| o.item).and_then(|p| Some((p, self.place_of(p.event.track)?))) {
                self.group_goes(i, &item);
            }
        }
        let mut keep = keep.into_iter();
        self.owed.retain(|_| keep.next().unwrap_or(true));
        let free = |o: &&Owed| self.ports.get(o.port).is_none_or(|p| p.wire_free <= now);
        let port = self.owed.iter().find(free)?.port;
        // Per channel, the arrival of the latest bank select or program that waits.
        let mut wanted = [0u64; 16];
        for w in self.waiting.iter().filter(|w| w.port == port && changes_patch(&w.item)) {
            if let Some(slot) = wanted.get_mut(usize::from(w.channel)) {
                *slot = (*slot).max(w.item.arrival);
            }
        }
        let mut first = [u64::MAX; 16];
        let soon = self.pending.iter().take_while(|p| p.deadline <= now.saturating_add(RESTORE_BOUND_NS));
        for p in self.waiting.iter().map(|w| &w.item).chain(soon).filter(|p| p.origin == Origin::Playback && note_on(p.event.message())) {
            let opened = self.place_of(p.event.track).and_then(|i| self.tracks.get(i)).is_some_and(|t| t.port == port && t.opened != 0);
            if let Some(slot) = first.get_mut(usize::from(p.event.bytes[0] & 0x0F)).filter(|_| opened) {
                *slot = (*slot).min(p.due);
            }
        }
        let at = |of: &[u64; 16], o: &Owed| of.get(usize::from(o.channel())).copied().unwrap_or(0);
        let turn = |o: &Owed| (!(o.patch() && o.item.since() < at(&wanted, o)), !o.begun, at(&first, o), o.item.arrival);
        self.owed.iter().enumerate().filter(|(_, o)| o.port == port).min_by_key(|(_, o)| turn(o)).map(|(k, _)| k)
    }

    /// Sends the owed restoration `k`: of a bank and program group its first message, the rest owed in
    /// its place (decided once, against what the port was last sent at its first).
    fn send_owed(&mut self, k: usize) {
        let mut o = self.owed.remove(k);
        if let Kind::RestorePatch { quiet, group } = o.item.event.kind {
            if let Some(i) = self.place_of(o.item.event.track) {
                self.group_goes(i, &o.item);
            }
            let last = quiet.then(|| self.ports.get(o.port).map(|p| p.sent.patch(o.channel()))).flatten();
            let of = |(bytes, len)| Pending { event: OutEvent { kind: Kind::Restore { quiet: false }, bytes, len, ..o.item.event }, ..o.item };
            let mut messages = group.messages(o.channel(), last.as_ref()).into_iter().flatten().map(of);
            let Some(first) = messages.next() else { return };
            let rest: Vec<Owed> = messages.map(|item| Owed { port: o.port, item, begun: true }).collect();
            self.owed.splice(k..k, rest);
            self.overtake(o.port, o.channel(), usize::MAX, o.item.arrival);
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

    /// A program goes out on `port` and `channel`, ahead of a note that still waits for its own track's
    /// state: one of the first `ahead` waiting that arrived before `arrival`. It would sound on that
    /// program, so it is withheld and reported.
    fn overtake(&mut self, port: usize, channel: u8, mut ahead: usize, arrival: u64) {
        let mut k = 0;
        while let Some(w) = self.waiting.get(k).filter(|_| k < ahead) {
            let item = w.item;
            let place = self.place_of(item.event.track).filter(|_| w.on(port, channel) && item.arrival < arrival);
            if let Some(i) = place.filter(|&i| self.owes(i, &item, true)) {
                self.waiting.remove(k);
                self.keep_back(i, item.event.message(), WithheldWhy::Restoring);
                ahead -= 1;
            } else {
                k += 1;
            }
        }
    }

    /// `track` leaves its port: what it owes there that another opened track's notes wait for is that
    /// track's to send, on the channels that track's output can play. No pedal held down is among it:
    /// only its writer would lift it, and that plays elsewhere now ([`Self::vacate`] dropped it).
    pub(super) fn hand_over(&mut self, track: u64) {
        let tracks = &self.tracks;
        self.owed.retain_mut(|o| {
            if o.item.event.track != track {
                return true;
            }
            let channel = o.channel();
            let plays = |t: &&Track| t.port == o.port && o.item.arrival <= t.opened && t.destination.channel.resolve(channel) == channel;
            // One whose output is that channel before one that sends on whichever its notes carry.
            let others = tracks.iter().filter(|t| t.key != track).filter(plays);
            if let Some(t) = others.min_by_key(|t| t.destination.channel == MidiOutChannel::AsRecorded) {
                o.item.event.track = t.key;
            }
            true
        });
    }

    /// The waiting messages whose state has gone are sent, each once its port's wire is free, in order;
    /// a note past the bound is withheld and reported.
    fn let_go(&mut self, now: u64) {
        while let Some((k, goes)) = self.turns().into_iter().enumerate().find(|(_, t)| t.0 <= now).map(|(k, t)| (k, t.1)) {
            let w = self.waiting.remove(k);
            let Some(i) = self.on_port(&w.item, w.port) else { continue };
            if !goes {
                self.keep_back(i, w.item.event.message(), WithheldWhy::Restoring);
                continue;
            }
            // Its track was silenced while it waited: it is not sent, so it overtakes nothing.
            if w.item.origin == Origin::Echo && !self.echoes(i, w.item.event.message()) {
                continue;
            }
            if w.item.event.bytes[0] & 0xF0 == 0xC0 {
                self.overtake(w.port, w.channel, k, u64::MAX);
            }
            self.play(i, &w.item);
        }
    }

    /// For each waiting message the instant it is decided, and whether it then goes: when its port's
    /// wire is free, if nothing holds it; past the bound, for a note that still waits for its track's
    /// state (withheld); never, while something before it has to go first.
    fn turns(&self) -> Vec<(u64, bool)> {
        let later = self.pending.iter().any(|q| q.event.yields());
        // The lines with a message still here, and whether only for their own track's state: that holds
        // up no other track. The channels whose queue is held.
        let mut lines: Vec<(Line, bool)> = Vec::new();
        let mut shut: Vec<(usize, u8)> = Vec::new();
        let turn = |w: &Waiting| {
            let Some(i) = self.on_port(&w.item, w.port) else {
                return (0, true);
            };
            let owes = self.owes(i, &w.item, later);
            let before = lines.iter().find(|l| l.0 == w.line()).map(|l| l.1);
            let behind = before.is_some() || (w.queued && shut.contains(&(w.port, w.channel)));
            let own = before.unwrap_or(owes) && !changes_patch(&w.item);
            if before.is_none() {
                lines.push((w.line(), own));
            }
            if !own {
                shut.push((w.port, w.channel));
            }
            if owes {
                (w.item.due.saturating_add(RESTORE_BOUND_NS + 1), false)
            } else if behind || self.meets_group(i, &w.item) {
                (u64::MAX, false)
            } else {
                (self.ports.get(w.port).map_or(0, |port| port.wire_free), true)
            }
        };
        self.waiting.iter().map(turn).collect()
    }

    /// Message `p` of track `i` goes out, unless its note is held back ([`Self::held_back`]) or the patch
    /// it depends on was refused ([`Self::lacks_patch`]).
    pub(super) fn play(&mut self, i: usize, p: &Pending) {
        let echo = p.origin == Origin::Echo;
        if echo && !self.echoes(i, p.event.message()) {
            return;
        }
        if self.lacks_patch(i, p) {
            if !echo && note_on(p.event.message()) {
                self.keep_back(i, p.event.message(), WithheldWhy::PatchRefused);
            } else {
                self.withhold(i, WithheldWhy::PatchRefused);
            }
            return;
        }
        self.meet_owed(i, self.channel_of(i, p), p.event.message(), p.arrival);
        if echo || !self.held_back(i, p.due, p.event.message()) {
            self.deliver(i, p.origin, p.event);
        }
    }

    /// The next instant an opening has something to do: a port's wire is free for it, or a waiting
    /// note is past the bound.
    pub(super) fn opening_due(&self) -> Option<u64> {
        let free = self.owed.iter().map(|o| self.ports.get(o.port).map_or(0, |p| p.wire_free));
        free.chain(self.turns().into_iter().map(|t| t.0).filter(|&at| at != u64::MAX)).min()
    }
}
