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
}

impl PressState {
    /// Main, with the stream.
    pub(super) fn new() -> Self {
        Self { ticket: None, copy: Box::default() }
    }

    /// Once per consumed block, before the timeline advances: a newly pending press begins a copy.
    pub(super) fn observe(&mut self, publisher: &start::Publisher, history: &History) {
        if let Some((ticket, _)) = publisher.pending_press()
            && self.ticket != Some(ticket)
        {
            self.copy.begin(history);
            self.ticket = Some(ticket);
        }
    }

    /// Every segment the live history takes.
    pub(super) fn push(&mut self, segment: Segment) {
        if self.ticket.is_some() {
            self.copy.push(segment);
        }
    }

    /// Just before `ticket`'s latch is published: hand over the copy and the live history. A press
    /// latched before any block saw it pending gets the live history alone.
    pub(super) fn stage(&mut self, publisher: &mut start::Publisher, ticket: start::Ticket, history: &History) {
        if publisher.pending_press().is_some_and(|(pending, _)| pending == ticket) {
            if self.ticket != Some(ticket) {
                self.copy.clear();
            }
            publisher.stage_press_lead(ticket, &self.copy, history);
        }
        self.ticket = None;
    }
}
