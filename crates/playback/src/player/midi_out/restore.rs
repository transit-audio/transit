//! The bound on a chase's restoration (ADR 0071 C2; the maintainer's first-note rulings): the
//! channels whose notes are due first are restored first, and a note-on whose channel's restored
//! state reaches the synth after it is sent late within [`RESTORE_BOUND_NS`] or withheld beyond it,
//! with its note-off dropped and the track and port reported. The estimate of when a restoration has
//! reached the synth is each port's wire time ([`WireRate`], [`Port::wire_free`]).
use super::*;

/// A note-on with a velocity: what depends on its channel's restored state.
fn note_on(message: &[u8]) -> bool {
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
    /// to come go last. A batch with nothing to restore is untouched.
    pub(super) fn order_restoration(&self, batch: &mut [Pending]) {
        if !batch.iter().any(restoring) {
            return;
        }
        let port_of = |track: u64| self.tracks.iter().find(|t| t.destination.track.0 == track).map(|t| t.port);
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
        batch.sort_by_key(key);
    }

    /// Whether playback `message` for track `i`, due at `deadline`, is not sent: a note-on whose
    /// channel's restored state leaves the port more than [`RESTORE_BOUND_NS`] after `deadline`
    /// (withheld and reported), or the note-off of a withheld note. A note-on within the bound goes
    /// out now, behind the restoration on the wire, and is counted late.
    pub(super) fn held_back(&mut self, i: usize, deadline: u64, message: &[u8]) -> bool {
        let Some(track) = self.tracks.get_mut(i) else { return false };
        let &[status, key, ..] = message else { return false };
        let (channel, key) = (usize::from(status & 0x0F), usize::from(key & 0x7F));
        let withheld = track.withheld.get_mut(channel).and_then(|c| c.get_mut(key));
        if !note_on(message) {
            // A note-off (or a note-on of velocity 0) of a withheld note is dropped with it.
            if matches!(status & 0xF0, 0x80 | 0x90)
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
        if port.ready.get(channel).is_none_or(|&ready| ready <= deadline) {
            return false;
        }
        let late = port.wire_free.saturating_sub(deadline);
        if late <= RESTORE_BOUND_NS {
            self.counters.restore_late.fetch_add(1, Ordering::Relaxed);
            self.counters.max_restore_late_ns.fetch_max(late, Ordering::Relaxed);
            return false;
        }
        if let Some(w) = withheld {
            *w = w.saturating_add(1);
        }
        self.withhold(i);
        true
    }

    /// A note-on of track `i` withheld (here, or by the audio side while its channel's chase was
    /// still continuing): counted, and the track and its port reported once since the last Stop.
    pub(super) fn withhold(&mut self, i: usize) {
        self.counters.withheld.fetch_add(1, Ordering::Relaxed);
        let Some(on) = self.tracks.get(i).map(|t| (t.destination.track.0, t.port)) else { return };
        if !self.withheld_on.contains(&on) && self.withheld_on.len() < self.withheld_on.capacity() {
            self.withheld_on.push(on);
            self.dirty = true;
        }
    }
}
