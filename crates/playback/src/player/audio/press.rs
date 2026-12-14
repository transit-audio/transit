//! The audio thread's side of a punch's press (ADR 0073 rule 3.13, step S5): from the first block
//! after Main publishes a pending press, a copy of the transport history (the live history then,
//! and every segment after it, up to a bound), handed to Main with the latch so the press lead can
//! be placed through the history even when a short loop crossed more boundaries than the live
//! history keeps. Preallocated on Main; nothing here allocates, locks or waits.

use crate::record::start;
use crate::timeline_map::{History, Segment, press::PressCopy};

pub(super) struct PressState {
    /// The ticket whose pending press the copy follows.
    ticket: Option<start::Ticket>,
    copy: Box<PressCopy>,
    #[cfg(test)]
    pub(super) work: Work,
}

/// Section 7's bounded-work probe (tests): the press work the audio thread did, counted where it
/// is done. Every count per callback is bounded by a constant: a copy at most the live history
/// ([`crate::timeline_map::SEGMENTS`]) once per ticket, one segment per segment the live history
/// takes, at most [`start::LEAD_SEGMENTS`] staged at the latch, at most [`RECENT`] ring entries
/// read and replayed once per ticket, one remembered per live event serviced.
#[cfg(test)]
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Work {
    pub(super) copied: u64,
    pub(super) pushed: u64,
    pub(super) staged: u64,
    pub(super) scanned: u64,
    pub(super) replayed: u64,
    pub(super) remembered: u64,
}

impl PressState {
    /// Main, with the stream.
    pub(super) fn new() -> Self {
        Self {
            ticket: None,
            copy: Box::default(),
            #[cfg(test)]
            work: Work::default(),
        }
    }

    /// Once per consumed block, before the timeline advances: a newly pending press begins a copy.
    pub(super) fn observe(&mut self, publisher: &start::Publisher, history: &History) {
        if let Some((ticket, _)) = publisher.pending_press()
            && self.ticket != Some(ticket)
        {
            self.copy.begin(history);
            #[cfg(test)]
            {
                self.work.copied += self.copy.segments().count() as u64;
            }
            self.ticket = Some(ticket);
        }
    }

    /// Every segment the live history takes.
    pub(super) fn push(&mut self, segment: Segment) {
        if self.ticket.is_some() {
            self.copy.push(segment);
            #[cfg(test)]
            {
                self.work.pushed += 1;
            }
        }
    }

    /// Just before `ticket`'s latch is published: hand over the copy and the live history. A press
    /// latched before any block saw it pending gets the live history alone.
    pub(super) fn stage(&mut self, publisher: &mut start::Publisher, ticket: start::Ticket, history: &History, press_output: Option<u64>) {
        if publisher.pending_press().is_some_and(|(pending, _)| pending == ticket) {
            if self.ticket != Some(ticket) {
                self.copy.clear();
            }
            let _staged = publisher.stage_press_lead(ticket, &self.copy, history, press_output);
            #[cfg(test)]
            {
                self.work.staged += _staged as u64;
            }
        }
        self.ticket = None;
    }
}

/// Live MIDI events the ring keeps while no capture takes them, for a mapped controller's press:
/// its arrival time can precede the block that first sees the press pending.
pub(super) const RECENT: usize = 1024;

#[derive(Clone, Copy)]
struct Recent {
    arrival: u64,
    event: crate::midi_capture::CapturedEvent,
}

/// The audio thread's MIDI side of a punch's press (ADR 0073 rule 3.13): the window of arrival
/// times whose events are press lead, and a ring of the last [`RECENT`] live events no capture
/// took, replayed into the capture when a press is first seen pending, for those that arrived at
/// or after it. A controller event is not replayed: the capture's live controller snapshot, taken
/// as it starts, already holds its value, and one value is never both an entry and an event
/// (G8). Preallocated on Main; nothing here allocates, locks or waits.
pub(super) struct PressMidi {
    recent: Box<[Option<Recent>]>,
    next: usize,
    filled: usize,
    /// The latest arrival among the entries the ring evicted since it was last replayed: an entry
    /// a press at or before it may have lost (N7 judgment 4, replay capacity).
    evicted: Option<u64>,
    /// The ticket whose press was replayed.
    replayed: Option<start::Ticket>,
    /// The press time of the pass pending or recording, when it has one.
    window: Option<u64>,
    #[cfg(test)]
    pub(super) work: Work,
}

impl PressMidi {
    /// Main, with the stream.
    pub(super) fn new() -> Self {
        Self {
            recent: vec![None; RECENT].into_boxed_slice(),
            next: 0,
            filled: 0,
            evicted: None,
            replayed: None,
            window: None,
            #[cfg(test)]
            work: Work::default(),
        }
    }

    /// Before a MIDI service: the press time whose later arrivals are press lead, `None` without a
    /// pressed pass. A press first seen pending replays the ring into `capture`, and says when the
    /// ring lost an event that may be the press's: it evicted an entry that arrived at or after the
    /// press (whatever the arrival order; a full ring alone, or its oldest entry, proves nothing).
    pub(super) fn begin(&mut self, publisher: &start::Publisher, recording: bool, capture: Option<&mut crate::midi_capture::Sink>) -> Option<u64> {
        match publisher.pending_press() {
            Some((ticket, press)) => {
                self.window = Some(press);
                if self.replayed != Some(ticket) {
                    self.replayed = Some(ticket);
                    if self.evicted.is_some_and(|a| a >= press) {
                        publisher.mark_press_lost(ticket);
                    }
                    if let Some(capture) = capture {
                        for k in 0..self.filled {
                            let at = (self.next + RECENT - self.filled + k) % RECENT;
                            #[cfg(test)]
                            {
                                self.work.scanned += 1;
                            }
                            if let Some(Some(r)) = self.recent.get(at)
                                && r.arrival >= press
                                && !crate::live_controllers::held(&r.event.message)
                            {
                                capture.push(crate::midi_capture::CapturedEvent { press: true, ..r.event });
                                #[cfg(test)]
                                {
                                    self.work.replayed += 1;
                                }
                            }
                        }
                    }
                    self.filled = 0;
                    self.evicted = None;
                }
            }
            None if !recording => self.window = None,
            None => {}
        }
        self.window
    }

    /// The window [`PressMidi::begin`] will return, without replaying: whether the capture runs.
    pub(super) fn window_peek(&self, publisher: &start::Publisher, recording: bool) -> Option<u64> {
        match publisher.pending_press() {
            Some((_, press)) => Some(press),
            None if !recording => None,
            None => self.window,
        }
    }

    /// A live event no capture took: kept for a press that may yet be seen.
    pub(super) fn remember(&mut self, arrival: u64, event: crate::midi_capture::CapturedEvent) {
        if let Some(slot) = self.recent.get_mut(self.next) {
            // A full ring overwrites its oldest entry: remember the latest arrival it evicts.
            if self.filled == RECENT
                && let Some(old) = slot
            {
                self.evicted = Some(self.evicted.map_or(old.arrival, |a| a.max(old.arrival)));
            }
            *slot = Some(Recent { arrival, event });
        }
        self.next = (self.next + 1) % RECENT;
        self.filled = (self.filled + 1).min(RECENT);
        #[cfg(test)]
        {
            self.work.remembered += 1;
        }
    }
}

#[cfg(test)]
#[path = "press_ring_tests.rs"]
mod ring_tests;
