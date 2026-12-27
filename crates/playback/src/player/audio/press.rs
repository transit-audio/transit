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
    /// The event was admitted (a press replays it); false for a controller write the table
    /// observed without admitting it (rejected, or a rack's input), kept for its prior entry only.
    replay: bool,
    /// A controller write: its slot's entry before and after it (G8 as amended 2026-12-16).
    write: Option<crate::live_controllers::Write>,
    /// The input it came from.
    input: u16,
}

/// One override per ring entry at most.
const _: () = assert!(crate::live_controllers::AtPress::CAPACITY >= RECENT);

/// The audio thread's MIDI side of a punch's press (ADR 0073 rule 3.13): the window of arrival
/// times whose events are press lead, and a ring of the last [`RECENT`] live events no capture
/// took, replayed into the capture when a press is first seen (pending, or latched before any look
/// saw it pending), for those that arrived at
/// or after it. G8 as amended 2026-12-16 (N7(b)): a controller change after the press is replayed
/// as a timed event like any other, and the capture's live controller snapshot, copied at the same
/// capture start, holds each slot's state AT the press: the ring keeps every controller write's
/// prior entry (observation-only writes too), and the one forward replay selects the state before
/// the press per slot ([`crate::live_controllers::AtPress`]); the live table is not touched, and one
/// value is never both an entry and an event. A slot whose history before the press is exhausted
/// keeps the live entry and its changes are not replayed (as before the amendment), and the press
/// says MIDI may be missing. Preallocated on Main; nothing here allocates, locks or waits.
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
    /// The snapshot's slots as they stood at the press, from the latest replay, for the capture
    /// start in the same service ([`PressMidi::at_press`]).
    at_press: crate::live_controllers::AtPress,
    /// Option B, K2: the latest owner (ticket sequence) a look or MIDI service acted for while a
    /// later pass's capture began (0: none); the next look for a newer ticket marks that ticket.
    stale: u64,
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
            at_press: crate::live_controllers::AtPress::new(),
            stale: 0,
            #[cfg(test)]
            work: Work::default(),
        }
    }

    /// The ticket whose press was last replayed (a look compares it before and after its replay).
    pub(super) fn replayed(&self) -> Option<start::Ticket> {
        self.replayed
    }

    /// Option B (ADR 0073 gate 2: loss at the Record press under an audio-thread stall is reported,
    /// never silent), after a look that acted for `owner`; `fresh`: it replayed `owner`'s ring or
    /// began `owner`'s capture (its snapshot). One SeqCst fence and two loads; no allocation, lock
    /// or wait.
    /// - K1: Main had already consumed `owner`'s pass, so that replay or snapshot went into a drained
    ///   capture: `owner` is marked.
    /// - K2: a later pass's capture had begun while this look acted for `owner`: carried, and the next
    ///   look for a newer ticket marks that ticket (`owner`'s step may have taken its snapshot arm or
    ///   given its events `owner`'s ticket).
    pub(super) fn check_look(
        &mut self,
        owner: Option<start::Ticket>,
        fresh: bool,
        capture: Option<&crate::midi_capture::Sink>,
        publisher: &start::Publisher,
    ) {
        let (Some(owner), Some(capture)) = (owner, capture) else { return };
        let (consumed, begun_after) = capture.press_checks();
        if fresh && consumed >= owner.sequence() {
            publisher.mark_press_interrupted(owner);
        }
        if self.stale != 0 && owner.sequence() > self.stale {
            publisher.mark_press_interrupted(owner);
            self.stale = 0;
        }
        self.note_stale(owner, begun_after);
    }

    /// Option B after a MIDI service that acted for `owner` (its events carry `owner`'s ticket): one
    /// SeqCst fence and two loads.
    /// - K1 (review 1A): the service `pushed` for `owner` and Main had already consumed `owner`'s
    ///   pass, so a push may have landed in a drained capture: `owner` is marked.
    /// - K2: a later pass's capture had begun while this service acted for `owner`: carried.
    pub(super) fn check_service(
        &mut self,
        owner: Option<start::Ticket>,
        pushed: bool,
        capture: Option<&crate::midi_capture::Sink>,
        publisher: &start::Publisher,
    ) {
        let (Some(owner), Some(capture)) = (owner, capture) else { return };
        let (consumed, begun_after) = capture.press_checks();
        if pushed && consumed >= owner.sequence() {
            publisher.mark_press_interrupted(owner);
        }
        self.note_stale(owner, begun_after);
    }

    fn note_stale(&mut self, owner: start::Ticket, begun_after: u64) {
        if begun_after >= owner.sequence() {
            self.stale = self.stale.max(owner.sequence());
        }
    }

    /// The overrides the replay in this service made (the capture start that follows it reads
    /// them; [`PressMidi::retire`] then spends them).
    pub(super) fn at_press(&self) -> &crate::live_controllers::AtPress {
        &self.at_press
    }

    /// After the capture start that follows a [`PressMidi::begin`]: no later snapshot reads this
    /// press's overrides.
    pub(super) fn retire(&mut self) {
        self.at_press.retire();
    }

    /// Before a MIDI service: the press time whose later arrivals are press lead, `None` without a
    /// pressed pass. `view` is the look's one read of the press (the pending ticket's, else the
    /// recording pass's own once latched): a press first seen in it, pending or already latched,
    /// replays the ring into `capture`, and says when the ring lost an event that may be the
    /// press's: it evicted an entry that arrived at or after the press (whatever the arrival order;
    /// a full ring alone, or its oldest entry, proves nothing).
    pub(super) fn begin(
        &mut self,
        view: Option<(start::Ticket, u64)>,
        publisher: &start::Publisher,
        recording: bool,
        capture: Option<&mut crate::midi_capture::Sink>,
    ) -> Option<u64> {
        match view {
            Some((ticket, press)) => {
                self.window = Some(press);
                if self.replayed != Some(ticket) {
                    self.replayed = Some(ticket);
                    if self.evicted.is_some_and(|a| a >= press) {
                        publisher.mark_press_lost(ticket);
                    }
                    if let Some(capture) = capture {
                        self.at_press.begin(ticket);
                        for k in 0..self.filled {
                            let at = (self.next + RECENT - self.filled + k) % RECENT;
                            #[cfg(test)]
                            {
                                self.work.scanned += 1;
                            }
                            let Some(Some(r)) = self.recent.get(at) else { continue };
                            // A controller write: the slot's state at the press, from its prior
                            // entry; an exhausted history keeps the live entry, unreplayed.
                            let exact = r.write.is_none_or(|w| self.at_press.see(&w, r.arrival >= press, press));
                            if !exact && r.arrival >= press {
                                publisher.mark_press_lost(ticket);
                            }
                            if r.replay && r.arrival >= press && exact && (r.write.is_some() || !crate::live_controllers::held(&r.event.message)) {
                                capture.push(crate::midi_capture::CapturedEvent {
                                    press: true,
                                    ticket: crate::midi_capture::ticket_of(ticket.sequence()),
                                    ..r.event
                                });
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

    /// Clock follow: a Record held for the followed start just latched at output frame
    /// `latch`. The MIDI serviced in this callback and before it while the Record waited found no
    /// recording and was kept here. What the musician played at or after the master's start
    /// (`from`, its host time: the arrival of the running count's first Clock) is heard, so it
    /// goes into pass `ticket`'s capture, placed exactly at the latch (the take's start, before
    /// anything captured live, which is never placed before the latch); what arrived before it
    /// belongs to the stopped wait and stays out. Each event is taken on its own arrival, per track as captured:
    /// the release of a note-on left out has no note-on in the take, and placement takes no
    /// unmatched release on its track, as for any note held across a Record press. Controller
    /// state stays with the live snapshot, as in a press replay. Bounded by the ring; no
    /// allocation, lock or wait.
    pub(super) fn replay_from(&mut self, from: u64, latch: u64, ticket: u64, capture: &mut crate::midi_capture::Sink) {
        for k in 0..self.filled {
            let at = (self.next + RECENT - self.filled + k) % RECENT;
            let Some(Some(r)) = self.recent.get(at) else { continue };
            if !r.replay || r.write.is_some() || crate::live_controllers::held(&r.event.message) || r.arrival < from {
                continue;
            }
            // Its arrival stamp is the latch too (no lead): a HEARD take is placed by arrival.
            capture.push(crate::midi_capture::CapturedEvent { ticket: crate::midi_capture::ticket_of(ticket), frame: latch, lead: 0, ..r.event });
        }
        self.filled = 0;
        self.evicted = None;
    }

    /// Gives `take` the events kept that arrived at or after `from`, with their inputs, in order. Controllers only if
    /// `controllers`. They stay kept.
    pub(super) fn kept_since(&self, from: u64, controllers: bool, mut take: impl FnMut(u16, crate::midi_capture::CapturedEvent)) {
        for k in 0..self.filled {
            let at = (self.next + RECENT - self.filled + k) % RECENT;
            let Some(Some(r)) = self.recent.get(at) else { continue };
            let controller = r.write.is_some() || crate::live_controllers::held(&r.event.message);
            if r.replay && r.arrival >= from && (controllers || !controller) {
                take(r.input, r.event);
            }
        }
    }

    /// Tests: an admitted live event no capture took, kept for a press that may yet be seen.
    #[cfg(test)]
    pub(super) fn remember(&mut self, arrival: u64, event: crate::midi_capture::CapturedEvent) {
        self.keep(arrival, event, true, None);
    }

    /// [`PressMidi::keep_from`] of no known input.
    #[cfg(test)]
    pub(super) fn keep(
        &mut self,
        arrival: u64,
        event: crate::midi_capture::CapturedEvent,
        replay: bool,
        write: Option<crate::live_controllers::Write>,
    ) {
        self.keep_from(u16::MAX, arrival, event, replay, write);
    }

    /// A live event serviced while no press is open: kept when it was admitted (`replay`) or wrote
    /// a controller slot (`write`, its prior entry: G8 as amended 2026-12-16).
    pub(super) fn keep_from(
        &mut self,
        input: u16,
        arrival: u64,
        event: crate::midi_capture::CapturedEvent,
        replay: bool,
        write: Option<crate::live_controllers::Write>,
    ) {
        if let Some(slot) = self.recent.get_mut(self.next) {
            // A full ring overwrites its oldest entry: remember the latest arrival it evicts.
            if self.filled == RECENT
                && let Some(old) = slot
            {
                self.evicted = Some(self.evicted.map_or(old.arrival, |a| a.max(old.arrival)));
            }
            *slot = Some(Recent { arrival, event, replay, write, input });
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
