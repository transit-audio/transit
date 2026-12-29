//! The boundaries of a pass recorded over a followed clock (#940). Between two blocks the master can stop,
//! start again or continue, and playback jumps under the recording. The callback that applies such a
//! change writes a record of it where it is applied: the output frame it takes effect at, the musical
//! position there, and how much of the input had been received. A stretch of playback between a start and
//! a stop is a part of the pass. How often the host looks at the transport changes nothing here.
//!
//! **Nothing in transit installs or reads this yet**: without [`Audio::set_pass_boundaries`] every call
//! below returns at once, and a pass ends at the followed stop (`Audio::end_recording`). One that has parts is
//! never ended so ([`Transport::pass_has_parts`]): what ends one whose master stopped, and what one of
//! [`PARTS`] parts does at the next start, is decided where the records are first read: here its records close, and
//! the transport is told nothing.
//!
//! Everything is allocated on Main. The audio thread copies records into two rings and entries into the
//! history of what was played ([`pass_history`]): no allocation, no lock, no wait.
//!
//! **Each pass has its own rings and its own publication** ([`PassSet`]), which Main stages before the Record is
//! submitted ([`Staging`]) and the callback installs at its latch. So a pass always begins with empty rings, and
//! nothing of one counts against another. What a set holds counts for a reader only once a fill is over
//! ([`pass_publication`]). A set another one replaced goes back to Main after that: the audio thread frees
//! nothing.

use super::follow::{Follow, MasterTransport, Why, sample_of};
use super::pass_history::{Block, Heard, History};
use super::pass_publication::{Events, FaultEnd, Publication, Reader, Word};
use super::*;
use crate::record::history::InputHistory;
use timeline_map::{Position, Rate};
use transit_model::Session;

/// The parts of one pass: at most 255 restarts.
pub(crate) const PARTS: u16 = 256;
/// What each ring holds. A pass writes a [`What::Begin`] and a [`What::End`] for each part and one
/// [`What::Close`], so all of a pass fits whether anybody reads or not.
pub(crate) const RECORDS: usize = 1024;
/// One more than a pass writes.
const _: () = assert!(RECORDS >= 2 * PARTS as usize + 2);
/// The sets that can be with the callback or on the way back: the pass's, the one it replaced, one that did not
/// latch and one staged.
const SETS: usize = 4;

#[path = "pass_capture.rs"]
mod capture;
pub(super) use capture::Arrived;
pub(crate) use capture::{Captured, Spot};

/// How long a pass waits for its master to start again.
pub(super) const RESTART_SECONDS: u64 = 2;

/// One change of what a pass is recorded over, as the callback applied it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Boundary {
    /// The sequence of the pass's record-start ticket.
    pub(crate) ticket: u64,
    /// The part it begins or ends; for a [`What::Close`] the last one.
    pub(crate) part: u16,
    /// The first output frame that presents the part, or the first one after it. A start the converter leads in
    /// to is presented some frames after the one it was applied at; the part begins there, the first one too.
    pub(crate) output_frame: u64,
    /// When that frame is presented, while the device clock says so.
    pub(crate) host_ns: Option<u64>,
    /// The input frames received when the callback began. All of them were heard before anything this
    /// callback or a later one presents. Of one input the count only grows, so while the input has no answer (its
    /// history was cut) the last one stands: still true, only lower. None without an input, or before its first
    /// block.
    pub(crate) input_seen: Option<u64>,
    pub(crate) what: What,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum What {
    /// Playback runs from here, at the session sample the history has for the frame.
    Begin { position: Samples },
    /// Playback stopped here: the session sample it had reached, read before it left playing.
    End { position: Samples, why: EndedBy },
    /// The pass takes no further part.
    Close { why: ClosedBy },
}

/// Why a part ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndedBy {
    MasterStop,
    /// The master began again, with or without a Stop before it that a block saw.
    Restart,
    ClockLost,
    /// The followed source went away.
    SourceGone,
    /// The pass closed while it played.
    Closed,
}

/// Why a pass closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClosedBy {
    Stop,
    RecordOff,
    /// Another pass latched.
    AnotherRecord,
    /// The host no longer follows a clock.
    SourceWithdrawn,
    /// The master did not start again within [`RESTART_SECONDS`].
    NotContinued,
    /// The master started again and there were [`PARTS`] parts. All of them have their records.
    TooManyParts,
    /// A fill failed: the pass ended at its first frame, and nothing is rendered any more. A reader makes this
    /// record from what was published; the callback writes none.
    Fault,
}

impl FaultEnd {
    /// The records of the fault for the pass of `ticket`: the end of the part that was open, and the close.
    pub(super) fn records(self, ticket: u64) -> [Option<Boundary>; 2] {
        let record =
            |what| Boundary { ticket, part: self.part, output_frame: self.output_frame, host_ns: self.host_ns, input_seen: self.input_seen, what };
        let end = self.ended.map(|position| record(What::End { position, why: EndedBy::Closed }));
        [end, Some(record(What::Close { why: ClosedBy::Fault }))]
    }
}

/// Where in the output a boundary lies.
#[derive(Clone, Copy)]
struct Moment {
    output_frame: u64,
    host_ns: Option<u64>,
}

#[derive(Clone, Copy)]
struct Pass {
    ticket: u64,
    part: u16,
    /// Where the part began.
    from: Samples,
    /// The part plays (else the pass waits for the master).
    open: bool,
}

/// The start of the playback a part began in, kept with the part: a note that arrives in a part shorter than the
/// compensation is looked up after that part has ended, when playback has stopped or started again elsewhere.
#[derive(Clone, Copy)]
struct Began {
    ticket: u64,
    part: u16,
    start: Option<(u64, Samples)>,
    /// Its first frame, and the session sample there.
    first: u64,
    from: Samples,
}

/// The output frames of a pass: from its first part's first one up to where it closed, once it did. Output frames
/// only grow and passes do not overlap, so a frame here is of this pass and of no other. The history outlives a
/// pass and has bare part numbers, which every pass counts from 0.
#[derive(Clone, Copy)]
struct Bounds {
    first: u64,
    closed: Option<u64>,
}

/// What an output frame presented, to the pass: see [`PassBoundaries::look_up`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Presented {
    /// This session sample, in this part.
    Part { part: u16, position: Samples },
    /// None of its parts: before the first, in a pause, or from its close on.
    Outside,
    /// The block holding the frame is not rendered yet.
    NotYet,
    /// Older than what is kept, or not known for another reason ([`Heard::Gone`]).
    Gone,
}

/// What one pass is written into, made on Main for that pass alone.
pub(super) struct PassSet {
    ticket: u64,
    rings: [rtrb::Producer<Boundary>; 2],
    events: rtrb::Producer<Captured>,
    publication: Arc<Publication>,
    input: Option<Arc<InputHistory>>,
    input_seen: Option<u64>,
    /// The records written, and whether the pass is closed: published when the fill is over.
    records: u16,
    captured: u32,
    /// The output frame from which captured MIDI may be missing.
    lost_from: Option<u64>,
    closed: bool,
    /// The close was published: nothing more is.
    done: bool,
}

impl PassSet {
    /// What the input has received by now.
    fn receive(&mut self) {
        if let Some(committed) = self.input.as_ref().and_then(|input| input.committed()) {
            self.input_seen = Some(committed.end);
        }
    }

    fn publish(&mut self) {
        if !self.done {
            self.publication.lost_from(self.lost_from);
            let word = Word { records: self.records, events: self.captured, closed: self.closed, fault: false, latched: true };
            self.publication.publish(self.input_seen, word);
            self.done = self.closed;
        }
    }

    fn fail(&mut self, end: Option<FaultEnd>) {
        if !self.done {
            self.publication.lost_from(self.lost_from);
            self.publication.fail(end);
            self.done = true;
        }
    }
}

/// What is published if the fill about to begin fails: its first frame, and what was open there.
#[derive(Clone, Copy)]
struct Entry {
    ticket: u64,
    end: FaultEnd,
}

/// The audio thread's side.
pub(crate) struct PassBoundaries {
    /// The set Main staged, for the next pass that latches.
    staged: rtrb::Consumer<Box<PassSet>>,
    /// Of the last pass that latched.
    set: Option<Box<PassSet>>,
    /// Done with, on the way back when the fill is over: the set the present one replaced, and one whose pass did
    /// not latch.
    leaving: [Option<Box<PassSet>>; 2],
    back: rtrb::Producer<Box<PassSet>>,
    entry: Option<Entry>,
    pass: Option<Pass>,
    /// Of the pass, or of the last one until another latches.
    bounds: Option<Bounds>,
    /// Where the present playback started: the first output frame that presents it, and its session sample. A
    /// followed start sets it, with a pass or without; a cycle's wrap and a punch leave it; any stop clears it. None
    /// while playback stands, and in a playback that ran before the records were installed.
    start: Option<(u64, Samples)>,
    /// The part begun last and the one before it.
    began: [Option<Began>; 2],
    /// Where the last part ended: while the pass waits, the restart is counted from there.
    ended: u64,
    history: History,
    capture: capture::Capture,
}

/// Main's side of the sets: at most one waits for its latch.
pub(crate) struct Staging {
    staged: rtrb::Producer<Box<PassSet>>,
    back: rtrb::Consumer<Box<PassSet>>,
    /// The publication of the set staged last, until its fate is published.
    waits: Option<Arc<Publication>>,
}

/// An earlier Record still waits to start.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Busy;

/// Made on Main, once for each callback.
pub(crate) fn boundaries() -> (Box<PassBoundaries>, Staging) {
    let (staged, staged_rx) = rtrb::RingBuffer::new(1);
    let (back, back_rx) = rtrb::RingBuffer::new(SETS);
    let callback = PassBoundaries {
        staged: staged_rx,
        set: None,
        leaving: [None, None],
        back,
        entry: None,
        pass: None,
        bounds: None,
        start: None,
        began: [None; 2],
        ended: 0,
        history: History::new(),
        capture: capture::Capture::new(),
    };
    (Box::new(callback), Staging { staged, back: back_rx, waits: None })
}

impl Staging {
    /// Whether a set can be staged. The sets that came back are freed here.
    pub(crate) fn ready(&mut self) -> bool {
        while let Ok(set) = self.back.pop() {
            if self.waits.as_ref().is_some_and(|waits| Arc::ptr_eq(waits, &set.publication)) {
                self.waits = None;
            }
        }
        if self.waits.as_ref().is_some_and(|waits| waits.word().latched || waits.word().closed) {
            self.waits = None;
        }
        self.waits.is_none()
    }

    /// Before the Record of `ticket` is submitted: what its pass is written into, and its two readers. `input`: the
    /// open input's history, whose count of received frames the records carry.
    pub(crate) fn stage(&mut self, ticket: u64, input: Option<Arc<InputHistory>>) -> Result<([Reader; 2], Events), Busy> {
        if !self.ready() {
            return Err(Busy);
        }
        let publication = Arc::new(Publication::new());
        let ((a, a_rx), (b, b_rx)) = (rtrb::RingBuffer::new(RECORDS), rtrb::RingBuffer::new(RECORDS));
        let (events, events_rx) = rtrb::RingBuffer::new(crate::midi_capture::CAPACITY);
        let set = PassSet {
            ticket,
            rings: [a, b],
            events,
            publication: Arc::clone(&publication),
            input,
            input_seen: None,
            records: 0,
            captured: 0,
            lost_from: None,
            closed: false,
            done: false,
        };
        self.staged.push(Box::new(set)).map_err(|_| Busy)?;
        self.waits = Some(Arc::clone(&publication));
        let events = Events::new(events_rx, Arc::clone(&publication));
        Ok(([a_rx, b_rx].map(|ring| Reader::new(ticket, ring, Arc::clone(&publication))), events))
    }
}

impl PassBoundaries {
    fn write(&mut self, pass: Pass, at: Moment, what: What) {
        let Some(set) = self.set.as_mut().filter(|set| set.ticket == pass.ticket) else { return };
        let boundary =
            Boundary { ticket: pass.ticket, part: pass.part, output_frame: at.output_frame, host_ns: at.host_ns, input_seen: set.input_seen, what };
        let mut lost = false;
        for ring in &mut set.rings {
            lost |= ring.push(boundary).is_err();
        }
        if lost {
            set.publication.lose();
        } else {
            set.records += 1;
        }
    }

    /// A pass latches: the set staged for it is installed, and the one before it leaves. False: there is none, and
    /// the pass has no records. One staged for an earlier pass, which did not latch, leaves too.
    fn install(&mut self, ticket: u64) -> bool {
        if self.staged.peek().is_ok_and(|set| set.ticket < ticket) {
            self.unlatched();
        }
        // One set is staged at a time, and the next one not before this fill is over, so the place is free.
        if self.leaving[0].is_some() || !self.staged.peek().is_ok_and(|set| set.ticket == ticket) {
            return false;
        }
        let Ok(mut set) = self.staged.pop() else { return false };
        set.receive();
        self.leaving[0] = self.set.replace(set);
        true
    }

    /// The staged set, for a pass that did not latch, leaves.
    fn unlatched(&mut self) {
        if self.leaving[1].is_none() {
            self.leaving[1] = self.staged.pop().ok();
        }
    }

    /// A fill begins at output frame `at`: what the input has received by now, and what is published if the fill fails.
    fn fill_begins(&mut self, at: Moment, place: &impl Fn(f64) -> Samples) {
        let (pass, position) = (self.pass, self.history.edge(at.output_frame));
        self.entry = self.set.as_mut().map(|set| {
            let input_seen = set.input_seen;
            set.receive();
            // A part still being led in to is empty: it ends where it would have begun.
            let ended = pass.filter(|p| p.open).map(|p| position.map_or(p.from, place));
            let part = pass.map_or(0, |p| p.part);
            Entry { ticket: set.ticket, end: FaultEnd { output_frame: at.output_frame, host_ns: at.host_ns, input_seen, part, ended } }
        });
    }

    /// The fill is over: what was written counts now, or, if it failed, none of it. Then what is done with goes back
    /// to Main.
    fn fill_ends(&mut self, presented: bool) {
        if presented {
            self.leaving[0].iter_mut().chain(&mut self.set).for_each(|set| set.publish());
            if self.staged.peek().is_ok_and(|set| set.publication.withdrawn()) {
                self.unlatched();
            }
        } else {
            self.give_up_waiting();
            let entry = self.entry.take();
            let of = |set: &PassSet| entry.filter(|e| e.ticket == set.ticket).map(|e| e.end);
            for set in self.leaving[0].iter_mut().chain(&mut self.set) {
                set.fail(of(set));
            }
            self.pass = None;
            if let Some(entry) = entry {
                // Nothing from this fill's first frame on was heard.
                self.history.stop(entry.end.output_frame);
                self.start = None;
                if let Some(bounds) = &mut self.bounds {
                    bounds.closed = Some(bounds.closed.map_or(entry.end.output_frame, |closed| closed.min(entry.end.output_frame)));
                }
            }
            self.unlatched();
        }
        // A pass that did not latch: its reader is told that nothing comes.
        if let Some(set) = &mut self.leaving[1] {
            set.fail(None);
        }
        for leaving in &mut self.leaving {
            // The way back holds every set there can be. If it had no room the set would wait here.
            if let Some(set) = leaving.take()
                && let Err(rtrb::PushError::Full(set)) = self.back.push(set)
            {
                *leaving = Some(set);
            }
        }
    }

    /// A part begins at `at`. Its block is in the history, which says where it was; `pass.from` stands in only for
    /// a block that is not.
    fn begin(&mut self, mut pass: Pass, at: Moment, place: &impl Fn(f64) -> Samples) {
        self.history.part_from(at.output_frame, Some(pass.part));
        if pass.part == 0 {
            self.bounds = Some(Bounds { first: at.output_frame, closed: None });
        }
        pass.from = self.history.edge(at.output_frame).map_or(pass.from, place);
        let began = Began { ticket: pass.ticket, part: pass.part, start: self.start, first: at.output_frame, from: pass.from };
        self.began = [Some(began), self.began[0]];
        self.write(pass, at, What::Begin { position: pass.from });
        self.pass = Some(pass);
    }

    /// The part that plays ends. `place`: the session sample of a musical position.
    fn end(&mut self, at: Moment, place: &impl Fn(f64) -> Samples, why: EndedBy) {
        let Some(pass) = self.pass.filter(|p| p.open) else { return };
        // Before its first frame (a start the converter led in to, cut short) a part is empty.
        let position = self.history.edge(at.output_frame).map_or(pass.from, place);
        self.write(pass, at, What::End { position, why });
        self.history.part_from(at.output_frame, None);
        self.pass = Some(Pass { open: false, ..pass });
        self.ended = at.output_frame;
        self.paused();
        self.look_again(at.output_frame, false, place);
    }

    fn stop(&mut self, at: Moment, place: &impl Fn(f64) -> Samples, why: EndedBy) {
        self.end(at, place, why);
        self.history.stop(at.output_frame);
        self.start = None;
    }

    fn close(&mut self, at: Moment, place: &impl Fn(f64) -> Samples, why: ClosedBy) {
        self.end(at, place, EndedBy::Closed);
        if let Some(pass) = self.pass {
            self.write(pass, at, What::Close { why });
            if let Some(set) = &mut self.set {
                set.closed = true;
            }
            if let Some(bounds) = &mut self.bounds {
                bounds.closed = Some(at.output_frame);
            }
            self.look_again(at.output_frame, true, place);
            self.pass = None;
        }
    }

    /// Between the close of a pass and the latch of the next: the pass that closed is done with. Every event of its
    /// that waited for a block has its answer by now, since a frame at or after the close is in no part and one
    /// before it was rendered; whoever keeps such events gives them up here. From here on its bounds and its parts' starts are gone.
    fn settled(&mut self) {
        self.bounds = None;
        self.began = [None; 2];
    }

    /// What an output frame presented, to the pass: the one way to ask for an event. `place`: the session sample
    /// of a musical position. The pass's bounds come before the part number, which may be an earlier pass's.
    pub(super) fn look_up(&self, frame: u64, place: &impl Fn(f64) -> Samples) -> Presented {
        let within = |b: Bounds| b.first <= frame && b.closed.is_none_or(|closed| frame < closed);
        if !self.bounds.is_some_and(within) {
            return Presented::Outside;
        }
        match self.history.at(frame) {
            Heard::Played { part: Some(part), q } => Presented::Part { part, position: place(q) },
            Heard::Played { part: None, .. } | Heard::Stopped => Presented::Outside,
            Heard::NotYet => Presented::NotYet,
            Heard::Gone => Presented::Gone,
        }
    }

    /// Where a note belongs that is heard in no part of its pass ([`PassBoundaries::look_up`] comes first), whose
    /// sound lies before the part that was open as it arrived: `ticket`'s `part`. `None`, and the note has no place:
    /// that part is neither the last one nor the one before it, or nothing is known of the frame. `rates`: the
    /// session's and the device's.
    ///
    /// From the start of the playback that part began in on it is where playback was, whatever began to record
    /// when. Before that nothing of this playback was heard and the history has at most another one, from before a
    /// stop, at any position: there one session sample is one sample of time, counted back from the start, not from
    /// the part. A playback that ran before the records were installed has no known start. The installation is not
    /// taken for one, as playback was heard before it: only what the history has is placed.
    pub(super) fn before_part(&self, (ticket, part): (u64, u16), frame: u64, place: &impl Fn(f64) -> Samples, rates: (u32, u32)) -> Option<Samples> {
        let began = self.began.iter().flatten().find(|b| (b.ticket, b.part) == (ticket, part))?;
        match began.start {
            Some((first, position)) if frame < first => {
                let (session, device) = (u128::from(rates.0), u128::from(rates.1.max(1)));
                let back = (u128::from(first - frame) * session + device / 2) / device;
                Samples::try_from(back).ok().and_then(|back| position.checked_sub(back))
            }
            _ => self.history.edge(frame).map(place),
        }
    }
}

/// The session sample of a musical position, as the published playhead has it.
pub(super) fn placing(session: &Session) -> impl Fn(f64) -> Samples + '_ {
    move |q| sample_of(&session.tempo, session.sample_rate, q.max(0.0)).round() as Samples
}

impl Transport {
    fn moment(&self, output_frame: u64) -> Moment {
        Moment { output_frame, host_ns: self.presented(output_frame) }
    }

    /// The first output frame at or after `output_frame` that presents followed music: a start being led in to is
    /// presented where the converter reaches it.
    fn presents_from(&self, output_frame: u64) -> Moment {
        self.moment(self.hold.map_or(output_frame, |hold| hold.until.max(output_frame)))
    }

    /// A pass latched at `point`. One latched at a followed position begins its first part, at the frame that
    /// presents it; any other has no parts, and closes the one before it all the same.
    pub(super) fn boundary_latched(&mut self, ticket: start::Ticket, point: start::Point, session: &Session) {
        if self.boundaries.is_none() {
            return;
        }
        let (at, begins) = (self.moment(point.output_frame), self.presents_from(point.output_frame));
        let followed = self.follow_pass.is_some();
        let Some(boundaries) = &mut self.boundaries else { return };
        boundaries.close(at, &placing(session), ClosedBy::AnotherRecord);
        boundaries.settled();
        let installed = boundaries.install(ticket.sequence());
        if !followed && let Some(set) = boundaries.set.as_mut().filter(|_| installed) {
            // Closed with no record: a pass that has no parts.
            set.closed = true;
        }
        if installed {
            boundaries.capture_begins(ticket.sequence());
        }
        if followed && installed {
            boundaries.begin(Pass { ticket: ticket.sequence(), part: 0, from: point.position.sample, open: true }, begins, &placing(session));
        }
    }

    /// The transport records a pass that has parts: it goes on over its master's stops and starts, and its records
    /// alone say where it ends. Any other pass ends at the first of them, records or not.
    pub(super) fn pass_has_parts(&self) -> bool {
        let of = |b: &PassBoundaries| b.bounds.is_some() && b.set.as_ref().map(|set| set.ticket) == self.pass.map(|ticket| ticket.sequence());
        self.pass.is_some() && self.boundaries.as_deref().is_some_and(of)
    }

    /// Playback stopped at the next output frame.
    pub(super) fn boundary_stopped(&mut self, session: &Session, why: EndedBy) {
        if self.boundaries.is_none() {
            return;
        }
        let at = self.moment(self.timeline.next_output());
        if let Some(boundaries) = &mut self.boundaries {
            boundaries.stop(at, &placing(session), why);
        }
    }

    /// The pass ends for good at the next output frame, if there is one.
    pub(super) fn boundary_closed(&mut self, session: &Session, why: ClosedBy) {
        if self.boundaries.is_none() {
            return;
        }
        let at = self.moment(self.timeline.next_output());
        if let Some(boundaries) = &mut self.boundaries {
            boundaries.close(at, &placing(session), why);
        }
    }

    /// A fill begins, before anything is applied in it.
    pub(super) fn boundary_fill_begins(&mut self, session: &Session) {
        if self.boundaries.is_none() {
            return;
        }
        let at = self.moment(self.timeline.next_output());
        let (delay, rates) = (self.heard_delay, (session.sample_rate.hz(), self.device_rate));
        if let Some(boundaries) = &mut self.boundaries {
            boundaries.heard(delay, rates);
            boundaries.fill_begins(at, &placing(session));
        }
    }

    /// The fill is over, and was heard, or is silence (`presented`: false).
    pub(super) fn boundary_fill_ends(&mut self, presented: bool) {
        if let Some(boundaries) = &mut self.boundaries {
            boundaries.fill_ends(presented);
        }
    }
}

impl Follow {
    /// Why the step that just ran stopped playback.
    pub(super) fn ended_by(&self) -> EndedBy {
        match self.adopted.map(|s| s.transport) {
            None => EndedBy::SourceGone,
            _ if self.why == Why::ClockLost => EndedBy::ClockLost,
            Some(MasterTransport::Stopped) => EndedBy::MasterStop,
            Some(MasterTransport::Pending | MasterTransport::Running) => EndedBy::Restart,
        }
    }
}

impl Audio {
    /// Main, before the callback starts.
    pub(in crate::player) fn set_pass_boundaries(&mut self, boundaries: Box<PassBoundaries>) {
        self.transport.boundaries = Some(boundaries);
    }

    /// After the follow step of a block that plays, with the transport where the step put it: the block goes
    /// into the history as the step left it. Constant work, one entry.
    pub(super) fn boundary_block(&mut self) {
        let state = &mut self.transport;
        let Some(boundaries) = &mut state.boundaries else { return };
        let (Some(playhead), Ok(at)) = (self.follow.playhead, state.timeline.position()) else { return };
        let (from, to) = (playhead.offset, playhead.next);
        let over = presented_over((from, to), (at, playhead.from), state.rate);
        let first = i128::from(state.timeline.next_output()) + over.first;
        let (Ok(first), Ok(frames)) = (u64::try_from(first), u32::try_from(over.frames)) else { return };
        let per_output = state.rate.numerator() as f64 / state.rate.denominator().max(1) as f64;
        boundaries.history.block(Block { first, frames, q: playhead.q + playhead.v * over.into, v: playhead.v * per_output });
        boundaries.look_again(state.timeline.next_output(), false, &placing(self.plans.engine().session()));
    }

    /// After the follow step of a block, whose start still counts: a pass whose master has not started again for
    /// [`RESTART_SECONDS`] of output closes. Counted in output frames, so the host has no part in it.
    pub(super) fn boundary_waited(&mut self) {
        let state = &self.transport;
        let frame = state.timeline.next_output();
        let limit = RESTART_SECONDS * u64::from(self.device_rate);
        if state.boundaries.as_ref().is_some_and(|b| b.pass.is_some_and(|p| !p.open) && frame.saturating_sub(b.ended) >= limit) {
            self.transport.boundary_closed(self.plans.engine().session(), ClosedBy::NotContinued);
        }
    }

    /// A followed start at session sample `from` was applied and its first block is known: a pass whose
    /// last part ended begins the next one, at the frame that presents the start.
    pub(super) fn boundary_started(&mut self, from: Samples) {
        if self.transport.boundaries.is_none() {
            return;
        }
        self.boundary_block();
        let state = &self.transport;
        let at = state.presents_from(state.timeline.next_output());
        let Some(boundaries) = &mut self.transport.boundaries else { return };
        boundaries.start = Some((at.output_frame, from));
        let Some(pass) = boundaries.pass.filter(|p| !p.open) else { return };
        if pass.part + 1 < PARTS {
            boundaries.begin(Pass { part: pass.part + 1, from, open: true, ..pass }, at, &placing(self.plans.engine().session()));
        } else {
            boundaries.close(at, &placing(self.plans.engine().session()), ClosedBy::TooManyParts);
        }
    }
}

/// The output frames a block is presented over: the first one from the next consumed frame on, how many, and
/// how far into the block (in render frames, under one output frame) the first one reads.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Over {
    first: i128,
    frames: i128,
    into: f64,
}

/// `block`: its first render frame and the one after its last, counted since playback started; `at`: the
/// timeline's position at the next consumed output frame and the sample playback started at; `rate`: render
/// frames per output frame. As the published playhead reads it: an output frame belongs to the block once
/// the timeline has reached the block's first frame. In integers, so two blocks share no frame and leave none
/// between them at any pair of rates.
fn presented_over(block: (i64, i64), (at, start): (Position, Samples), rate: Rate) -> Over {
    let (num, den, unit) = (i128::from(rate.numerator()), i128::from(rate.denominator()), i128::from(at.denominator));
    let shown = (i128::from(at.sample) - i128::from(start)) * unit + i128::from(at.fraction);
    let until = |frame: i64| (i128::from(frame) * unit - shown) * den;
    let per = (unit * num).max(1);
    let up = |x: i128| x.div_euclid(per) + i128::from(x.rem_euclid(per) != 0);
    let first = up(until(block.0));
    Over { first, frames: up(until(block.1)) - first, into: (first * per - until(block.0)) as f64 / (unit * den).max(1) as f64 }
}

#[cfg(test)]
#[path = "pass_boundary_tests.rs"]
mod tests;
