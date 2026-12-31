//! The bound on a chase's restoration (ADR 0071 C2; the maintainer's first-note rulings): the
//! channels whose notes are due first are restored first, and a note-on whose channel's restored
//! state reaches the synth after it is sent late within [`RESTORE_BOUND_NS`] or withheld beyond it,
//! with its note-off dropped and the track and port reported. The estimate of when a restoration has
//! reached the synth is each port's wire time ([`WireRate`], [`Port::wire_free`]).
use super::*;

/// A note-on with a velocity: what depends on its channel's restored state.
pub(super) fn note_on(message: &[u8]) -> bool {
    matches!(message, [status, _, velocity] if status & 0xF0 == 0x90 && *velocity > 0)
}

fn restoring(p: &Pending) -> bool {
    matches!(p.event.kind, Kind::Restore { .. } | Kind::RestorePatch { .. })
}

impl Worker {
    /// Within a batch, channel by channel in the order of each channel's first playback note-on still
    /// to go (in the batch or pending): a restored channel's restoration, then that channel's own
    /// playback messages of the batch (its notes among them), so a note waits only for its own
    /// channel's state, not for other channels' on its port. Messages on channels with nothing to
    /// restore in the batch go first, in their order. The sort is stable: inside a channel the
    /// chase's order holds (bank before program, a 14-bit MSB before its LSB) and playback stays
    /// behind it (a bank the chase sends before the landing block's program); channels with no note
    /// to come go last. A release (or Stop) keeps its place: each run of the batch between two of
    /// them is ordered on its own, so nothing due before a release moves after it and nothing due
    /// after it moves before it (a note the release must end is sent before it). A channel restored a
    /// second time in the batch (#888) begins a run too, so what was played on its first state stays
    /// ahead of the second. A batch with nothing to restore is untouched.
    pub(super) fn order_restoration(&self, batch: &mut [Pending]) {
        if !batch.iter().any(restoring) {
            return;
        }
        let port_of = |track: u64| self.tracks.iter().find(|t| t.key == track).map(|t| t.port);
        let channel = |p: &Pending| usize::from(p.event.bytes[0] & 0x0F);
        // The earliest note-on per port and channel, and the channels restored in this batch.
        let mut first: Vec<[u64; 16]> = vec![[u64::MAX; 16]; self.ports.len()];
        let mut restored: Vec<u16> = vec![0; self.ports.len()];
        // Per port and channel, the earliest restoration deadline in the batch: the channel's own
        // playback due before it stays ahead of it, as the deadlines order them.
        let mut from: Vec<[u64; 16]> = vec![[u64::MAX; 16]; self.ports.len()];
        for (q, in_batch) in batch.iter().map(|q| (q, true)).chain(self.pending.iter().map(|q| (q, false))) {
            let Some(port) = port_of(q.event.track) else { continue };
            if restoring(q) {
                if let Some(r) = restored.get_mut(port).filter(|_| in_batch) {
                    *r |= 1 << channel(q);
                }
                if let Some(slot) = from.get_mut(port).and_then(|f| f.get_mut(channel(q))).filter(|_| in_batch) {
                    *slot = (*slot).min(q.deadline);
                }
            } else if q.origin == Origin::Playback
                && q.event.kind == Kind::Message
                && note_on(q.event.message())
                && let Some(slot) = first.get_mut(port).and_then(|f| f.get_mut(channel(q)))
            {
                *slot = (*slot).min(q.deadline);
            }
        }
        // Each restored channel's turn: by its first note, then port and channel.
        let mut turns: Vec<(u64, usize, usize)> = Vec::new();
        for (port, bits) in restored.iter().enumerate() {
            for c in (0..16).filter(|c| bits & (1 << c) != 0) {
                turns.push((first.get(port).and_then(|f| f.get(c)).copied().unwrap_or(u64::MAX), port, c));
            }
        }
        turns.sort_unstable();
        let key = |p: &Pending| {
            let Some(port) = port_of(p.event.track).filter(|_| p.origin == Origin::Playback && p.event.kind.for_track()) else { return (0, 0) };
            let behind = restoring(p) || from.get(port).and_then(|f| f.get(channel(p))).is_some_and(|&r| p.deadline >= r);
            match turns.iter().position(|&(_, tp, tc)| tp == port && tc == channel(p)).filter(|_| behind) {
                Some(turn) => (turn + 1, if restoring(p) { 1 } else { 2 }),
                None => (0, 0),
            }
        };
        let mut start = 0;
        while start < batch.len() {
            // Per port and channel of the run: restored, and the earliest arrival played after that.
            let mut run: Vec<[Option<u64>; 16]> = vec![[None; 16]; self.ports.len()];
            let mut again = |p: &Pending| {
                let slot = port_of(p.event.track).and_then(|port| run.get_mut(port)?.get_mut(channel(p)));
                let Some(slot) = slot.filter(|_| p.origin == Origin::Playback && p.event.kind.for_track()) else { return false };
                if restoring(p) {
                    return slot.replace(slot.unwrap_or(u64::MAX)).is_some_and(|played| played < p.arrival);
                }
                *slot = slot.map(|played| played.min(p.arrival));
                false
            };
            let end = batch
                .get(start..)
                .and_then(|rest| rest.iter().position(|p| !p.event.kind.for_track() || again(p)))
                .map_or(batch.len(), |k| start + k);
            let release = batch.get(end).is_some_and(|p| !p.event.kind.for_track());
            if let Some(run) = batch.get_mut(start..end) {
                run.sort_by_key(key);
            }
            start = end + usize::from(release);
        }
    }

    /// Whether playback `message` for track `i`, due at `deadline`, is not sent: a note-on whose
    /// channel's restored state leaves the port more than [`RESTORE_BOUND_NS`] after `deadline`
    /// (withheld and reported), or the note-off of a withheld note. A note-on within the bound goes
    /// out now, behind the restoration on the wire, and is counted late.
    pub(super) fn held_back(&mut self, i: usize, deadline: u64, message: &[u8]) -> bool {
        let Some(track) = self.tracks.get_mut(i) else { return false };
        let &[status, key, ..] = message else { return false };
        let (channel, key) = (usize::from(status & 0x0F), usize::from(key & 0x7F));
        let sounding = track.held.notes[0].get(channel).and_then(|c| c.get(key)).is_some_and(|&n| n > 0);
        let withheld = track.withheld.get_mut(channel).and_then(|c| c.get_mut(key));
        if !note_on(message) {
            // A note-off (or a note-on of velocity 0) of a withheld note is dropped with it. With the
            // key also sounding (struck again after the withheld note), the off ends the sounding
            // note first, as the audio side counts its own (one off per open note-on of the key), so
            // the audible note keeps its own length; the withheld note's off comes when none sounds.
            if matches!(status & 0xF0, 0x80 | 0x90)
                && !sounding
                && let Some(w) = withheld.filter(|w| **w > 0)
            {
                *w -= 1;
                return true;
            }
            return false;
        }
        // Only a note whose channel's restoration is still leaving after its deadline depends on it;
        // its lateness is when it starts on the wire, behind what the port has before it.
        let Some(port) = self.ports.get(track.port) else { return false };
        // An opening's restoration holds back only the track it was made for.
        if port.ready.get(channel).is_none_or(|&ready| ready <= deadline) && track.ready.get(channel).is_none_or(|&ready| ready <= deadline) {
            return false;
        }
        let late = port.wire_free.saturating_sub(deadline);
        if late <= RESTORE_BOUND_NS {
            self.counters.restore_late.fetch_add(1, Ordering::Relaxed);
            self.counters.max_restore_late_ns.fetch_max(late, Ordering::Relaxed);
            return false;
        }
        self.keep_back(i, message, WithheldWhy::Restoring);
        true
    }

    /// The note-on `message` of track `i` is not sent: its note-off is owed to nobody, and it is
    /// counted and reported ([`Self::withhold`]).
    pub(super) fn keep_back(&mut self, i: usize, message: &[u8], why: WithheldWhy) {
        let &[status, key, ..] = message else { return };
        if let Some(w) = self.tracks.get_mut(i).and_then(|t| t.withheld.get_mut(usize::from(status & 0x0F))?.get_mut(usize::from(key & 0x7F))) {
            *w = w.saturating_add(1);
        }
        self.withhold(i, why);
    }

    /// The outstanding restoration of track `i`'s playback note-on `p`: the latest deadline of a
    /// restoration message still to go on its port and channel (later in this pass, `rest`, or
    /// scheduled), of the same jump or an earlier one, that will send something. "The same jump or
    /// an earlier one" is arrival order (`Pending::arrival`): a jump's restoration is pushed ahead of
    /// the notes of its blocks, and a later jump's after them. Not the stamps: a bare MIDI track's
    /// are moved by the mix's delay compensation and an External Instrument's are not, so a
    /// restoration of the same jump can be stamped after the note it must precede. The one
    /// definition with the pass's order ([`Self::order_restoration`]): a restoration sorted ahead of
    /// the note has gone by the time the note is reached, so only one due later (another track's
    /// output offset, or a deadline after the note's) is found here; one already sent is the port's
    /// `ready` ([`Self::held_back`]). An opening's is waited for by its own track only
    /// ([`Self::queues`]). `None` when nothing is outstanding.
    pub(super) fn restoration_ahead(&self, i: usize, p: &Pending, rest: &std::collections::VecDeque<Pending>) -> Option<u64> {
        if !note_on(p.event.message()) {
            return None;
        }
        let port = self.tracks.get(i)?.port;
        let channel = p.event.bytes[0] & 0x0F;
        let port_of = |track: u64| self.tracks.iter().find(|t| t.key == track).map(|t| t.port);
        rest.iter()
            .chain(&self.pending)
            .filter(|q| restoring(q) && !q.event.yields() && q.event.bytes[0] & 0x0F == channel && q.arrival < p.arrival)
            .filter(|q| port_of(q.event.track) == Some(port) && self.would_send(q, port))
            .map(|q| q.deadline)
            .max()
    }

    /// Whether restoration `q` on `port` will send something: a wrap's (quiet) sends nothing the
    /// port was last sent.
    pub(super) fn would_send(&self, q: &Pending, port: usize) -> bool {
        let Some(sent) = self.ports.get(port).map(|p| &p.sent) else { return false };
        match q.event.kind {
            Kind::Restore { quiet } => !quiet || !sent.holds(q.event.message()),
            Kind::RestorePatch { quiet, group } => {
                let channel = q.event.bytes[0] & 0x0F;
                let last = quiet.then(|| sent.patch(channel));
                group.messages(channel, last.as_ref()).iter().any(Option::is_some)
            }
            _ => false,
        }
    }

    /// Track `i`'s note-on `p` depends on a restoration due at `until` (the first-note rulings: "Wait
    /// within the established limit for shared-channel state dependencies, but explicitly report
    /// incompatible routing or timing requirements"). Within [`RESTORE_BOUND_NS`] of its musical
    /// deadline it waits: scheduled again at `until`, behind the restoration, with every later
    /// message of its track (the rest of this pass, and what is scheduled up to `until`), so its
    /// note-off cannot overtake it; the track's later arrivals queue behind it (`Track::hold`),
    /// each keeping its own musical deadline for the bound.
    /// Beyond the bound, when it waited once already, or when a release of its track lies between,
    /// it is withheld and reported. Returns the instant it was scheduled at (`u64::MAX` withheld).
    pub(super) fn wait_for(&mut self, i: usize, p: Pending, until: u64, rest: &mut std::collections::VecDeque<Pending>) -> u64 {
        let id = p.event.track;
        let follows = |q: &Pending| q.origin == Origin::Playback && q.event.track == id;
        let release = |q: &Pending| follows(q) && q.event.kind == Kind::Release;
        let crosses = rest.iter().any(release) || self.pending.iter().any(|q| q.deadline <= until && release(q));
        if p.waited || crosses || until.saturating_sub(p.due) > RESTORE_BOUND_NS {
            self.keep_back(i, p.event.message(), WithheldWhy::Restoring);
            return u64::MAX;
        }
        let mut moved = vec![Pending { deadline: until, waited: true, ..p }];
        let (later, keep): (Vec<Pending>, Vec<Pending>) = rest.drain(..).partition(follows);
        rest.extend(keep);
        moved.extend(later);
        let mut k = 0;
        while let Some(q) = self.pending.get(k) {
            if q.deadline > until {
                break;
            }
            if follows(q) {
                moved.push(self.pending.remove(k));
            } else {
                k += 1;
            }
        }
        for q in moved {
            self.schedule_at(Pending { deadline: q.deadline.max(until), ..q });
        }
        if let Some(t) = self.tracks.get_mut(i) {
            t.hold = t.hold.max(until);
        }
        until
    }

    /// A note-on of track `i` withheld (here, or by the audio side while its channel's chase was
    /// still continuing), for the reason `why`: counted, and the
    /// track and its port reported once in this playing run.
    pub(super) fn withhold(&mut self, i: usize, why: WithheldWhy) {
        let Some((track, port)) = self.tracks.get(i).map(|t| (t.destination.track.0, t.port)) else { return };
        self.withhold_on(track, port, why);
    }

    /// [`Self::withhold`] of `track` on `port`.
    pub(super) fn withhold_on(&mut self, track: u64, port: usize, why: WithheldWhy) {
        self.counters.withheld.fetch_add(1, Ordering::Relaxed);
        self.report_withheld(track, port, why);
    }

    /// A note-on of a track past the [`MAX_DESTINATIONS`] served, reported on no port.
    pub(super) fn unserved(&mut self, track: u64) {
        self.counters.withheld.fetch_add(1, Ordering::Relaxed);
        self.report_withheld(track, usize::MAX, WithheldWhy::NoRoom);
    }

    /// One entry a track and port in a run, with the first reason; [`WithheldWhy::PatchRefused`] takes the
    /// place of another, for it alone lasts until something is done.
    fn report_withheld(&mut self, track: u64, port: usize, why: WithheldWhy) {
        let run = self.run;
        if let Some(w) = self.withheld_on.iter_mut().find(|w| (w.0, w.1, w.2) == (run, track, port)) {
            if why == WithheldWhy::PatchRefused && w.3 != why {
                w.3 = why;
                self.dirty = true;
            }
        } else if self.withheld_on.len() < self.withheld_on.capacity() {
            self.withheld_on.push((run, track, port, why));
            self.dirty = true;
        }
    }

    /// The first playback after a Stop starts a playing run: the report keeps the run that ended
    /// (the host may not have read it yet) and drops the one before it.
    pub(super) fn next_run(&mut self) {
        if !self.stopped {
            return;
        }
        self.stopped = false;
        let ended = self.run;
        self.withheld_on.retain(|w| w.0 == ended);
        self.run += 1;
        self.dirty = true;
    }
}
