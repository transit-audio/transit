//! Whether each hardware track is silent on its external output, and the instant a silent one becomes
//! heard (#888). This is the one place that decides it, from the rule itself
//! ([`transit_mix::external_silent`]) and never from what changed it, so every cause goes through here:
//! the track's Mute, a group's or a VCA's, a Solo pressed or released anywhere, a track activated or
//! given its hardware output while playing or moved to another port or channel, and a start, locate or wrap made while it was silent.
//!
//! Something that silences by position inside a block (a Mute lane, #818) joins at two functions:
//! [`lane_silent`], the state at a sample, and [`next_edge`], where it may change next. The block is
//! cut at the edges, so an opening is always the first sample of a part.

use super::*;

/// A hardware track as the last part left it.
#[derive(Clone, Copy)]
struct Heard {
    track: u64,
    /// Its port and channel ([`destination_key`]).
    destination: Option<u64>,
    silent: bool,
    /// Heard, but its notes are held back to the end of this block ([`Hearing::hold`]).
    held: bool,
    /// It was silent, or not a hardware track, and is heard from this part's first sample on.
    opened: bool,
    /// It was heard at another port or channel up to this part.
    moved: bool,
    /// It was heard and is silent from this part's first sample on.
    closed: bool,
}

/// The hardware tracks in session order, at most [`MAX_DESTINATIONS`] (the output thread serves no
/// more), allocated up front.
pub(super) struct Hearing {
    now: Vec<Heard>,
    before: Vec<Heard>,
}

impl Hearing {
    pub(super) fn new() -> Self {
        Self { now: Vec::with_capacity(MAX_DESTINATIONS), before: Vec::with_capacity(MAX_DESTINATIONS) }
    }

    /// The transport is stopped: the next part knows nothing of what was heard before.
    pub(super) fn clear(&mut self) {
        self.now.clear();
    }

    /// `part` begins at `position`. A track moved to another port or channel is heard there from now
    /// on, so it opens too. With `part.chase` (a start, a locate, a wrap) every heard track is
    /// chased by the jump itself, so none counts as opened.
    pub(super) fn at(&mut self, session: &Session, any_solo: bool, position: Samples, part: &Part) {
        let chase = part.chase;
        std::mem::swap(&mut self.now, &mut self.before);
        self.now.clear();
        for (k, (_, t)) in hardware(session).take(MAX_DESTINATIONS).enumerate() {
            let id = t.id.0;
            // The same place as before unless the session's tracks changed.
            let was = self.before.get(k).filter(|b| b.track == id).or_else(|| self.before.iter().find(|b| b.track == id));
            let silent = transit_mix::external_silent(session, t, any_solo) || lane_silent(session, t, position);
            let destination = was.filter(|_| !part.edited).map_or_else(|| destination_key(&t.midi_output), |b| b.destination);
            // A track held back since it moved has still not been opened at the new place.
            let moved = !silent && was.is_some_and(|b| (!b.silent && b.destination != destination) || (b.held && b.moved));
            let opened = !chase && !silent && (moved || was.is_none_or(|b| b.silent || b.held));
            let closed = !chase && silent && was.is_some_and(|b| !b.silent);
            self.now.push(Heard { track: id, destination, silent, held: false, opened, moved, closed });
        }
    }

    /// Whether the hardware track at place `k` became heard at this part's start.
    pub(super) fn opened(&self, k: usize) -> bool {
        self.now.get(k).is_some_and(|t| t.opened)
    }

    /// Whether the hardware track at place `k`, heard before, is at another port or channel from this
    /// part's start on.
    pub(super) fn moved(&self, k: usize) -> bool {
        self.now.get(k).is_some_and(|t| t.moved)
    }

    /// Whether the hardware track at place `k` was silenced at this part's start.
    pub(super) fn closed(&self, k: usize) -> bool {
        self.now.get(k).is_some_and(|t| t.closed)
    }

    /// Whether the hardware track `t` at place `k` is silent at this part's start, `position`.
    pub(super) fn silent(&self, k: usize, session: &Session, t: &Track, any_solo: bool, position: Samples) -> bool {
        self.now.get(k).map_or_else(|| transit_mix::external_silent(session, t, any_solo) || lane_silent(session, t, position), |t| t.silent)
    }

    /// Events of the track at place `k` were held back in this part, though it was heard at its start:
    /// the next part that finds it heard opens it, and one that finds it silent closes it.
    pub(super) fn hold(&mut self, k: usize) {
        if let Some(t) = self.now.get_mut(k) {
            t.held = true;
        }
    }

    /// [`Self::hold`] of `track`, before its events of the part.
    pub(super) fn hold_track(&mut self, track: u64) {
        self.now.iter_mut().filter(|t| t.track == track).for_each(|t| t.held = true);
    }

    /// [`Self::hold`] of every track, before the part's events.
    pub(super) fn hold_all(&mut self) {
        self.now.iter_mut().for_each(|t| t.held = true);
    }

    /// Whether the track at place `k` is held back.
    pub(super) fn held(&self, k: usize) -> bool {
        self.now.get(k).is_some_and(|t| t.held)
    }
}

#[cfg(test)]
std::thread_local! {
    /// Test seam: tracks silent over spans of session samples (from, to), as a Mute lane would have
    /// them, on this thread.
    pub(super) static SPANS: std::cell::RefCell<Vec<(u64, Samples, Samples)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Whether something silences `_track` by position at the session sample `_at`. Nothing does yet.
pub(super) fn lane_silent(_session: &Session, _track: &Track, _at: Samples) -> bool {
    #[cfg(test)]
    let silent = SPANS.with_borrow(|s| s.iter().any(|&(t, from, to)| t == _track.id.0 && (from..to).contains(&_at)));
    #[cfg(not(test))]
    let silent = false;
    silent
}

/// How far after `_from`, within `_len` samples, some hardware track's silence by position may change
/// first; `None`: nowhere. Nothing silences by position yet.
pub(super) fn next_edge(_session: &Session, _from: Samples, _len: usize) -> Option<usize> {
    #[cfg(test)]
    let edge = SPANS
        .with_borrow(|s| s.iter().flat_map(|&(_, a, b)| [a, b]).filter_map(|e| usize::try_from(e - _from).ok()).filter(|&n| n > 0 && n < _len).min());
    #[cfg(not(test))]
    let edge = None;
    edge
}
