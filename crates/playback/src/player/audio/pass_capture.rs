//! Where the captured MIDI of a pass belongs, when its master may stop and start again under it (#940). The
//! audio thread looks it up in the history of what was played, because only there it is known what an output
//! frame presented. Which instant counts depends on how the event's track is placed, which the audio thread
//! does not know, so each event carries the answer for all three ([`PassEvent::spots`]).
//!
//! - An event whose frame is not presented yet waits in a list of fixed size and is looked up again at each
//!   block, at a stop and at the close: a stop takes back what was rendered ahead. None waits into the next pass.
//! - A note played while the master is stopped waits for the next start or the close: only then is it known
//!   whether it was played with that start, which is applied some callbacks after its Clock. Controllers are in the
//!   live table, and what changed there is written once when the next part begins.
//! - A note message is a fact of its own for each track it was routed to. Which attack a release ends is not asked
//!   here: who builds a take pairs them (`one_note_a_key` in the engine), by the notes that are in
//!   it, so an attack is never given up for a release that has not come.
//!
//! No allocation, no lock, no wait. An event costs at most three lookups.

use super::*;
use crate::live_controllers::StreamEntry;
use crate::midi_capture::CapturedEvent;
use transit_dsp::event::Message;

/// The events that wait for a block to be rendered.
pub(in crate::player::audio) const WAITING: usize = 1024;

/// Where an event lies for one way of placing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spot {
    /// In a part, at this session sample.
    Part { part: u16, position: Samples },
    /// Heard before `part` began, but played into it: kept before the take's start.
    Pickup { part: u16, position: Samples },
    /// Heard in none.
    Nowhere,
}

/// One captured event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PassEvent {
    /// Its place in the order of capture, which counts from 0 in each pass. Events are given out as they are
    /// placed, so not in this order.
    pub(crate) order: u32,
    /// `frame` is the output frame it was delivered at and `frame - lead` the one it arrived at.
    pub(crate) event: CapturedEvent,
    /// The output frames from the sound of an event's arrival to what was heard then.
    pub(crate) delay: u32,
    /// For a track placed as it sounded, one placed by arrival, and one placed as heard.
    pub(crate) spots: [Spot; 3],
}

/// What a pass's capture holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Captured {
    Event(PassEvent),
    /// A controller that changed while the master was stopped, as `part` began.
    State {
        part: u16,
        order: u32,
        entry: StreamEntry,
    },
    /// A note for this track of a fill that failed: it was not heard. The reader makes these; the callback writes the
    /// note as any and does not publish it.
    GivenUp(transit_model::TrackId),
}

/// A live event as it is admitted.
#[derive(Clone, Copy)]
pub(in crate::player::audio) struct Arrived {
    pub(in crate::player::audio) event: CapturedEvent,
    /// When it arrived.
    pub(in crate::player::audio) host_ns: u64,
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
    host_ns: u64,
    event: CapturedEvent,
    /// The part open as it was admitted; none: the master was stopped.
    open: Option<u16>,
    spots: [Option<Spot>; 3],
}

impl Waiting {
    fn is_note(&self) -> bool {
        matches!(self.event.message, Message::NoteOn { .. } | Message::NoteOff { .. })
    }

    /// Some way of placing it puts it in a part, as far as is known.
    fn in_a_part(&self) -> bool {
        self.spots.iter().any(|spot| matches!(spot, Some(Spot::Part { .. })))
    }

    fn is_attack(&self) -> bool {
        matches!(self.event.message, Message::NoteOn { .. })
    }
}

/// The state of the capture, of the present pass and between passes.
pub(super) struct Capture {
    waiting: Vec<Waiting>,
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

    /// The master stopped: what the live table takes from here on is written as the next part begins.
    pub(super) fn paused(&mut self) {
        self.capture.wrote_before = self.capture.wrote;
    }

    /// One live event, captured or not.
    pub(in crate::player::audio) fn arrived(&mut self, arrived: Arrived, place: &impl Fn(f64) -> Samples) {
        let Arrived { event, host_ns, owner, .. } = arrived;
        self.capture.wrote = arrived.wrote.unwrap_or(self.capture.wrote);
        if !arrived.admitted {
            return;
        }
        if event.press && self.pass.map(|p| p.ticket) != Some(owner) {
            self.pressed(owner, host_ns, event);
            return;
        }
        let Some(pass) = self.pass else { return };
        let open = pass.open.then_some(pass.part);
        let event = self.moved_to_begin(event, open, arrived.with_clock, place);
        let mut waiting = Waiting { ticket: pass.ticket, order: 0, host_ns, event, open, spots: [None; 3] };
        self.look(&mut waiting, place);
        if open.is_none() && !waiting.is_note() && !waiting.in_a_part() {
            return;
        }
        waiting.order = self.next_order();
        self.wait(waiting);
    }

    /// An event played since the press of `ticket`'s pass, which may not have latched yet. Only a pass that has its set
    /// staged by then has a use for it.
    pub(in crate::player::audio) fn pressed(&mut self, ticket: u64, host_ns: u64, event: CapturedEvent) {
        let latched = self.pass.is_some_and(|p| p.ticket == ticket);
        if !latched && !self.staged.peek().is_ok_and(|set| set.ticket == ticket) {
            return;
        }
        let order = self.next_order();
        self.wait(Waiting { ticket, order, host_ns, event: CapturedEvent { press: true, ..event }, open: Some(0), spots: [None; 3] });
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

    /// The present part's start came with the Clock that arrived at `from` and is applied only now: the notes that
    /// arrived since were played with it, and belong to the part from its first frame on. They wait since the pause.
    /// With no Stop before it they arrived while the part before still played: there they lie by their arrival and as
    /// heard, but what the start silenced is at the start as it sounded.
    fn take_with_start(&mut self, from: u64, place: &impl Fn(f64) -> Samples) {
        let (Some(pass), Some(began)) = (self.pass.filter(|p| p.open), self.began[0]) else { return };
        for w in &mut self.capture.waiting {
            if w.ticket != pass.ticket || w.host_ns < from || !w.is_note() || w.open == Some(pass.part) {
                continue;
            }
            if w.open.is_none() {
                *w = Waiting { event: CapturedEvent { frame: began.first, lead: 0, ..w.event }, open: Some(pass.part), spots: [None; 3], ..*w };
            } else if !matches!(w.spots[0], Some(Spot::Part { .. })) {
                w.spots[0] = Some(Spot::Part { part: pass.part, position: began.from });
            }
        }
        self.look_again(self.capture.presented, false, place);
    }

    /// The same of a pass's first part: a note that arrived before the pass latched was kept elsewhere, and is given
    /// here.
    fn replayed(&mut self, host_ns: u64, event: CapturedEvent, place: &impl Fn(f64) -> Samples) {
        let (Some(pass), Some(began)) = (self.pass.filter(|p| p.open), self.began[0]) else { return };
        let event = CapturedEvent { frame: began.first, lead: 0, ..event };
        let order = self.next_order();
        let mut waiting = Waiting { ticket: pass.ticket, order, host_ns, event, open: Some(pass.part), spots: [None; 3] };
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

    fn lost(&mut self, frame: u64) {
        if let Some(set) = &mut self.set {
            set.lost_from = Some(set.lost_from.map_or(frame, |lost| lost.min(frame)));
        }
    }

    /// Into the pass's ring. `frame`: from where MIDI may be missing if it has no room.
    fn keep(&mut self, captured: Captured, frame: u64) {
        let kept = self.set.as_mut().is_some_and(|set| {
            let kept = set.events.push(captured).is_ok();
            if kept {
                set.captured += 1;
            }
            kept
        });
        if !kept {
            self.lost(frame);
        }
    }

    /// Kept if every lookup has an answer, else put with those that wait.
    fn wait(&mut self, waiting: Waiting) {
        if self.settle(&waiting, false) {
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

    /// Keeps `waiting` if it has all its answers. A note played in a pause, or silenced by the stop, waits until that is
    /// over (`closed`: the pass is), as it may have come with the next start.
    /// A note of the pause that is in no part is given out as that: which way of placing it counts, and so whether
    /// it is in its take, is known only to who reads it.
    fn settle(&mut self, waiting: &Waiting, closed: bool) -> bool {
        let pause = waiting.open.is_none();
        let stopped = !closed && self.pass.is_some_and(|p| p.ticket == waiting.ticket && !p.open);
        if stopped && waiting.is_note() && (pause || waiting.spots[0] == Some(Spot::Nowhere)) {
            return false;
        }
        let [Some(sounded), Some(arrival), Some(heard)] = waiting.spots else { return false };
        if pause && !waiting.in_a_part() && !waiting.is_attack() {
            return true;
        }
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
                    // One that is not before the part's start cannot be told from what was played into it. Positions
                    // go back within one playback only where Cycle wraps, and Cycle is refused with Record over a
                    // followed clock.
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
                if self.settle(&waiting, closed) {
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

    /// The fill failed: the notes of the present pass that wait go where those captured in the fill are, none of
    /// which is published.
    pub(super) fn give_up_waiting(&mut self) {
        let Some(ticket) = self.pass.map(|p| p.ticket) else { return };
        let mut n = 0;
        while let Some(w) = self.capture.waiting.get(n).copied() {
            n += 1;
            if w.ticket == ticket {
                let event = PassEvent { order: w.order, event: w.event, delay: 0, spots: [Spot::Nowhere; 3] };
                self.keep(Captured::Event(event), w.event.frame);
            }
        }
        self.capture.waiting.retain(|w| w.ticket != ticket);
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
                if boundaries.pass.is_some_and(|p| p.part > 0) {
                    boundaries.take_with_start(from, &place);
                } else {
                    self.press_midi.kept_since(from, false, |arrival, event| boundaries.replayed(arrival, event, &place));
                }
            }
        }
        self.transport.boundaries = Some(boundaries);
    }
}

#[cfg(test)]
#[path = "pass_capture_tests.rs"]
mod tests;
