//! Where the captured MIDI of a pass belongs, when its master may stop and start again under it (#940). The
//! audio thread looks it up in the history of what was played, because only there it is known what an output
//! frame presented. Which instant counts depends on how the event's track is placed, which the audio thread
//! does not know, so each event carries the answer for all three ([`PassEvent::spots`]).
//!
//! - An event whose frame is not presented yet waits in a list of fixed size and is looked up again at each
//!   block, at a stop and at the close: a stop takes back what was rendered ahead. None waits into the next pass.
//! - While the master is stopped only what was still heard before the stop is captured. Other notes are
//!   counted; controllers are in the live table, and what changed there is written once when the next part
//!   begins.
//! - Every note message is told to [`Pairing`], captured or not, so a release from before a restart never ends a
//!   note played after it.
//!
//! No allocation, no lock, no wait. An event costs one entry of the pairing and at most three lookups.

use super::super::pass_pairing::{Attack, Pairing, Release};
use super::*;
use crate::live_controllers::StreamEntry;
use crate::midi_capture::CapturedEvent;
use transit_dsp::event::{CC_ALL_NOTES_OFF, CC_ALL_SOUND_OFF, Message};

/// The events that wait for a block to be rendered.
pub(in crate::player::audio) const WAITING: usize = 1024;

/// Where an event lies for one way of placing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::player::audio) enum Spot {
    /// In a part, at this session sample.
    Part { part: u16, position: Samples },
    /// Heard before `part` began, but played into it: kept before the take's start.
    Pickup { part: u16, position: Samples },
    /// Heard in none.
    Nowhere,
}

/// One captured event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::player::audio) struct PassEvent {
    /// Its place in the order of capture, which counts from 0 in each pass. Events are given out as they are
    /// placed, so not in this order.
    pub(in crate::player::audio) order: u32,
    /// `frame` is the output frame it was delivered at and `frame - lead` the one it arrived at.
    pub(in crate::player::audio) event: CapturedEvent,
    /// The output frames from the sound of an event's arrival to what was heard then.
    pub(in crate::player::audio) delay: u32,
    /// For a track placed as it sounded, one placed by arrival, and one placed as heard.
    pub(in crate::player::audio) spots: [Spot; 3],
}

/// What a pass's capture holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::player::audio) enum Captured {
    Event(PassEvent),
    /// A controller that changed while the master was stopped, as `part` began.
    State {
        part: u16,
        order: u32,
        entry: StreamEntry,
    },
}

/// What was not captured, or cannot be placed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::player::audio) struct Losses {
    /// Notes played while the master was stopped.
    pub(in crate::player::audio) paused_notes: u32,
    /// Notes whose release cannot be told from another's.
    pub(in crate::player::audio) unplaced_notes: u32,
    /// The output frame from which captured MIDI may be missing.
    pub(in crate::player::audio) lost_from: Option<u64>,
}

/// A live event as it is admitted.
#[derive(Clone, Copy)]
pub(in crate::player::audio) struct Arrived {
    pub(in crate::player::audio) event: CapturedEvent,
    /// The input it came from.
    pub(in crate::player::audio) input: u16,
    /// The ticket whose pass captures it: the one pressed, else the one that records.
    pub(in crate::player::audio) owner: u64,
    /// The instrument takes it, so a pass may.
    pub(in crate::player::audio) admitted: bool,
    /// The order of the write it made in the live table, if it is a controller.
    pub(in crate::player::audio) wrote: Option<u64>,
    /// It arrived with the first Clock of the master's present run or after it.
    pub(in crate::player::audio) with_clock: bool,
}

#[derive(Clone, Copy)]
struct Waiting {
    ticket: u64,
    order: u32,
    input: u16,
    event: CapturedEvent,
    /// The part open as it was admitted.
    open: Option<u16>,
    spots: [Option<Spot>; 3],
}

/// The state of the capture, of the present pass and between passes.
pub(super) struct Capture {
    waiting: Vec<Waiting>,
    pairing: Pairing,
    /// The pass and its heard delay in session samples, once known.
    delay: Option<(u64, Samples)>,
    /// The session's rate and the device's.
    rates: (u32, u32),
    /// The next event's place in the order.
    order: u32,
    /// The live table's last write, and its last one before the master stopped.
    wrote: u64,
    wrote_before: u64,
    /// The first output frame not presented yet, as of the last block, stop or close.
    presented: u64,
    /// From where events of a pass that has not latched had no room.
    lost_before: Option<(u64, u64)>,
}

impl Capture {
    /// On Main.
    pub(super) fn new() -> Self {
        Self {
            waiting: Vec::with_capacity(WAITING),
            pairing: Pairing::new(),
            delay: None,
            rates: (1, 1),
            order: 0,
            wrote: 0,
            wrote_before: 0,
            presented: 0,
            lost_before: None,
        }
    }

    /// The heard delay of `ticket`'s pass in output frames. None: not known yet.
    fn delay_frames(&self, ticket: u64) -> Option<u32> {
        let (_, delay) = self.delay.filter(|(of, _)| *of == ticket)?;
        let (session, device) = (i128::from(self.rates.0.max(1)), i128::from(self.rates.1));
        u32::try_from((i128::from(delay.max(0)) * device + session / 2) / session).ok()
    }
}

impl PassBoundaries {
    /// What the lookups need, at the start of a fill and after each block.
    pub(super) fn heard(&mut self, delay: Option<(u64, Samples)>, rates: (u32, u32)) {
        self.capture.delay = delay;
        self.capture.rates = rates;
    }

    /// The master's start or stop, for the notes.
    pub(super) fn stretch(&mut self, in_part: bool) {
        self.capture.pairing.boundary(in_part);
        if !in_part {
            self.capture.wrote_before = self.capture.wrote;
        }
    }

    /// Every note is off on all inputs.
    pub(in crate::player::audio) fn all_notes_off(&mut self) {
        self.capture.pairing.clear();
    }

    /// An input went away.
    pub(in crate::player::audio) fn input_closed(&mut self, input: u16) {
        self.capture.pairing.clear_input(input);
    }

    /// One live event, captured or not.
    pub(in crate::player::audio) fn arrived(&mut self, arrived: Arrived, place: &impl Fn(f64) -> Samples) {
        let Arrived { event, input, .. } = arrived;
        self.capture.wrote = arrived.wrote.unwrap_or(self.capture.wrote);
        let mut attack = None;
        match event.message {
            Message::NoteOn { key, .. } => attack = Some(self.capture.pairing.attack(input, event.channel, key)),
            Message::NoteOff { key, .. } => {
                if self.capture.pairing.release(input, event.channel, key) == Release::Nothing {
                    return;
                }
            }
            Message::Control { cc: CC_ALL_NOTES_OFF | CC_ALL_SOUND_OFF, .. } => self.capture.pairing.clear_channel(input, event.channel),
            _ => {}
        }
        if !arrived.admitted {
            return;
        }
        let present = self.pass.map(|p| p.ticket);
        if event.press && present != Some(arrived.owner) {
            if attack != Some(Attack::Unplaced) {
                self.pressed(arrived.owner, input, event);
            }
            return;
        }
        let Some(pass) = self.pass else { return };
        let open = pass.open.then_some(pass.part);
        if attack == Some(Attack::Unplaced) && open.is_some() {
            self.count(|losses| losses.unplaced_notes = losses.unplaced_notes.saturating_add(1));
            return;
        }
        let event = self.moved_to_begin(event, open, arrived.with_clock, place);
        let mut waiting = Waiting { ticket: pass.ticket, order: 0, input, event, open, spots: [None; 3] };
        self.look(&mut waiting, place);
        if open.is_none() && !waiting.spots.iter().any(|s| matches!(s, Some(Spot::Part { .. }))) {
            if attack.is_some() {
                self.count(|losses| losses.paused_notes = losses.paused_notes.saturating_add(1));
            }
            return;
        }
        waiting.order = self.next_order();
        self.wait(waiting);
    }

    /// An event played since the press of `ticket`'s pass, which may not have latched yet. Only a pass that has its set
    /// staged by then has a use for it.
    pub(in crate::player::audio) fn pressed(&mut self, ticket: u64, input: u16, event: CapturedEvent) {
        let latched = self.pass.is_some_and(|p| p.ticket == ticket);
        if !latched && !self.staged.peek().is_ok_and(|set| set.ticket == ticket) {
            return;
        }
        if latched && let Message::NoteOn { key, .. } = event.message {
            let _ = self.capture.pairing.taken_into_part(input, event.channel, key);
        }
        let order = self.next_order();
        self.wait(Waiting { ticket, order, input, event: CapturedEvent { press: true, ..event }, open: Some(0), spots: [None; 3] });
    }

    /// What was played with the master's start and arrived before the first frame that presents it belongs to
    /// the part from its first frame on, as at the start of any take.
    fn moved_to_begin(&self, event: CapturedEvent, open: Option<u16>, with_clock: bool, place: &impl Fn(f64) -> Samples) -> CapturedEvent {
        let arrival = event.frame.saturating_sub(u64::from(event.lead));
        let Some(began) = open.and_then(|part| self.began.iter().flatten().find(|b| b.part == part)) else { return event };
        if (event.press && began.part == 0) || !with_clock || arrival >= began.first || matches!(self.look_up(arrival, place), Presented::Part { .. })
        {
            return event;
        }
        let frame = event.frame.max(began.first);
        CapturedEvent { frame, lead: u32::try_from(frame - began.first).unwrap_or(u32::MAX), ..event }
    }

    /// A note played with the master's start, which was applied after it: taken into the part that began.
    pub(in crate::player::audio) fn replayed(&mut self, input: u16, event: CapturedEvent, place: &impl Fn(f64) -> Samples) {
        let (Some(pass), Some(began)) = (self.pass.filter(|p| p.open), self.began[0]) else { return };
        if let Message::NoteOn { key, .. } = event.message
            && self.capture.pairing.taken_into_part(input, event.channel, key) == Attack::Unplaced
        {
            self.count(|losses| losses.unplaced_notes = losses.unplaced_notes.saturating_add(1));
            return;
        }
        if pass.part > 0 && matches!(event.message, Message::NoteOn { .. }) {
            // Counted as played into the pause when it arrived.
            self.count(|losses| losses.paused_notes = losses.paused_notes.saturating_sub(1));
        }
        let event = CapturedEvent { frame: began.first, lead: 0, ..event };
        let order = self.next_order();
        let mut waiting = Waiting { ticket: pass.ticket, order, input, event, open: Some(pass.part), spots: [None; 3] };
        self.look(&mut waiting, place);
        self.wait(waiting);
    }

    /// A controller that changed while the master was stopped, as the present part begins.
    fn state(&mut self, entry: StreamEntry) {
        let Some((part, frame)) = self.pass.zip(self.began[0]).map(|(p, b)| (p.part, b.first)) else { return };
        let order = self.next_order();
        self.keep(Captured::State { part, order, entry }, frame);
    }

    fn next_order(&mut self) -> u32 {
        let order = self.capture.order;
        self.capture.order = order.saturating_add(1);
        order
    }

    fn count(&mut self, change: impl FnOnce(&mut Losses)) {
        if let Some(set) = &mut self.set {
            change(&mut set.losses);
        }
    }

    fn lost(&mut self, frame: u64) {
        self.count(|losses| losses.lost_from = Some(losses.lost_from.map_or(frame, |lost| lost.min(frame))));
    }

    /// Into the pass's ring. `frame`: from where MIDI may be missing if it has no room.
    fn keep(&mut self, captured: Captured, frame: u64) {
        let kept = self.set.as_mut().is_some_and(|set| {
            let kept = set.events.push(captured).is_ok();
            if kept {
                set.captured += 1;
                set.attacks += u32::from(matches!(captured, Captured::Event(e) if matches!(e.event.message, Message::NoteOn { .. })));
            }
            kept
        });
        if !kept {
            self.lost(frame);
        }
    }

    /// Kept if every lookup has an answer, else put with those that wait.
    fn wait(&mut self, waiting: Waiting) {
        if self.settle(&waiting) {
            return;
        }
        if self.capture.waiting.len() < WAITING {
            self.capture.waiting.push(waiting);
        } else if self.pass.is_some_and(|p| p.ticket == waiting.ticket) {
            self.lost(waiting.event.frame);
        } else {
            self.capture.lost_before.get_or_insert((waiting.ticket, waiting.event.frame));
        }
    }

    /// Keeps `waiting` if it has all its answers.
    fn settle(&mut self, waiting: &Waiting) -> bool {
        let [Some(sounded), Some(arrival), Some(heard)] = waiting.spots else { return false };
        let delay = self.capture.delay_frames(waiting.ticket).unwrap_or(0);
        let event = PassEvent { order: waiting.order, event: waiting.event, delay, spots: [sounded, arrival, heard] };
        self.keep(Captured::Event(event), waiting.event.frame);
        true
    }

    /// Looks up what `waiting` still has no answer to.
    fn look(&self, waiting: &mut Waiting, place: &impl Fn(f64) -> Samples) {
        let event = waiting.event;
        let arrival = event.frame.saturating_sub(u64::from(event.lead));
        let heard = self.capture.delay_frames(waiting.ticket).map(|delay| arrival.saturating_sub(u64::from(delay)));
        let instants = [Some(event.frame), Some(arrival), heard];
        for (n, (spot, instant)) in waiting.spots.iter_mut().zip(instants).enumerate() {
            if let (None, Some(instant)) = (*spot, instant) {
                *spot = self.spot(instant, (arrival, event.press && waiting.open == Some(0)), waiting.open, n == 0, place);
            }
        }
    }

    /// Where `instant` lies, of an event that arrived at output frame `arrival`, or with the press. None: the
    /// block is not rendered yet.
    fn spot(&self, instant: u64, (arrival, press): (u64, bool), open: Option<u16>, sounds: bool, place: &impl Fn(f64) -> Samples) -> Option<Spot> {
        match self.look_up(instant, place) {
            // What waited to sound as the master stopped was silenced, and does not sound in the next part.
            // Rendered, and still taken back if playback stops before it is presented.
            Presented::Part { .. } if instant >= self.capture.presented => None,
            Presented::Part { part, .. } if sounds && Some(part) != open => Some(Spot::Nowhere),
            Presented::Part { part, position } => Some(Spot::Part { part, position }),
            Presented::NotYet => None,
            Presented::Gone => Some(Spot::Nowhere),
            Presented::Outside => {
                let pickup = open.zip(self.pass).and_then(|(part, pass)| {
                    let began = self.began.iter().flatten().find(|b| (b.ticket, b.part) == (pass.ticket, part))?;
                    (instant < began.first && (press || arrival >= began.first)).then_some(())?;
                    let position = self.before_part((pass.ticket, part), instant, place, self.capture.rates)?;
                    // One that is not before the part's start cannot be told from what was played into it.
                    (position < began.from).then_some(Spot::Pickup { part, position })
                });
                Some(pickup.unwrap_or(Spot::Nowhere))
            }
        }
    }

    /// Looks up every event that waits, at a block, a stop or the close (`closed`), at which none can go on waiting.
    /// `presented`: the first output frame not presented yet.
    pub(super) fn look_again(&mut self, presented: u64, closed: bool, place: &impl Fn(f64) -> Samples) {
        self.capture.presented = presented;
        let Some(ticket) = self.pass.map(|p| p.ticket) else { return };
        let mut n = 0;
        while let Some(mut waiting) = self.capture.waiting.get(n).copied() {
            if waiting.ticket == ticket {
                self.look(&mut waiting, place);
                if closed {
                    waiting.spots = waiting.spots.map(|spot| Some(spot.unwrap_or(Spot::Nowhere)));
                }
                if self.settle(&waiting) {
                    // The order of capture is in the event.
                    self.capture.waiting.swap_remove(n);
                    continue;
                }
                if let Some(slot) = self.capture.waiting.get_mut(n) {
                    *slot = waiting;
                }
            }
            n += 1;
        }
    }

    /// A pass latched: of the events that wait, only those played since its press are its own.
    pub(super) fn capture_begins(&mut self, ticket: u64) {
        self.capture.waiting.retain(|w| w.ticket == ticket);
        // In place: at most [`WAITING`], once for each pass.
        self.capture.waiting.sort_unstable_by_key(|w| w.order);
        if let Some((_, frame)) = self.capture.lost_before.take().filter(|(of, _)| *of == ticket) {
            self.lost(frame);
        }
        let mut order = 0;
        for w in &mut self.capture.waiting {
            (w.order, order) = (order, order + 1);
        }
        self.capture.order = order;
    }

    /// The notes of the present pass that wait.
    pub(super) fn attacks_waiting(&self) -> u32 {
        let of = self.pass.map(|p| p.ticket);
        let notes = self.capture.waiting.iter().filter(|w| Some(w.ticket) == of && matches!(w.event.message, Message::NoteOn { .. }));
        u32::try_from(notes.count()).unwrap_or(u32::MAX)
    }

    /// The notes played since the press belong to the part that just began.
    pub(super) fn take_pressed(&mut self) {
        for w in &self.capture.waiting {
            if let Message::NoteOn { key, .. } = w.event.message {
                let _ = self.capture.pairing.taken_into_part(w.input, w.event.channel, key);
            }
        }
    }
}

impl Audio {
    /// A part began in this callback: the controllers that changed while the master was stopped, and what was
    /// played with its start before the callback saw it.
    pub(in crate::player::audio) fn boundary_part_began(&mut self) {
        let Some(mut boundaries) = self.transport.boundaries.take() else { return };
        if boundaries.pass.is_some_and(|p| p.open) {
            let after = boundaries.capture.wrote_before;
            if boundaries.pass.is_some_and(|p| p.part > 0)
                && let Some(capture) = &self.capture
            {
                capture.changed_after(after, |entry| boundaries.state(entry));
            }
            if let Some(from) = self.follow.origin_ns() {
                let place = placing(self.plans.engine().session());
                self.press_midi.kept_since(from, false, |input, event| boundaries.replayed(input, event, &place));
            }
        }
        self.transport.boundaries = Some(boundaries);
    }
}

#[cfg(test)]
#[path = "pass_capture_tests.rs"]
mod tests;
