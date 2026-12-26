//! The boundaries of a pass recorded over a followed clock (#940). Between two blocks the master can stop,
//! start again or continue, and playback jumps under the recording. The callback that applies such a
//! change writes a record of it where it is applied: the output frame it takes effect at, the musical
//! position there, and how much of the input had been received. A stretch of playback between a start and
//! a stop is a part of the pass. How often the host looks at the transport changes nothing here.
//!
//! **Nothing in transit installs or reads this yet**: without [`Audio::set_pass_boundaries`] every call
//! below returns at once, and a pass still ends at the followed stop. What ends a pass whose master
//! stopped, and what a pass of [`PARTS`] parts does at the next start, is decided where the records are first
//! read: here its records close, and the transport is told nothing.
//!
//! Everything is allocated on Main. The audio thread copies records into two rings and entries into the
//! history of what was played ([`pass_history`]): no allocation, no lock, no wait.
#![cfg_attr(not(test), expect(dead_code, reason = "installed and read by tests only until a pass is kept over its master's restart"))]

use super::follow::{Follow, MasterTransport, Why, sample_of};
use super::pass_history::{Block, Heard, History};
use super::*;
use crate::record::history::InputHistory;
use std::sync::atomic::AtomicU64;
use timeline_map::{Position, Rate};
use transit_model::Session;

/// The parts of one pass: at most 255 restarts.
pub(super) const PARTS: u16 = 256;
/// What each ring holds. A pass writes a [`What::Begin`] and a [`What::End`] for each part and one
/// [`What::Close`], so all of a pass fits whether anybody reads or not.
pub(super) const RECORDS: usize = 1024;
const _: () = assert!(RECORDS > 2 * PARTS as usize);

/// One change of what a pass is recorded over, as the callback applied it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Boundary {
    /// The sequence of the pass's record-start ticket.
    pub(super) ticket: u64,
    /// The part it begins or ends; for a [`What::Close`] the last one.
    pub(super) part: u16,
    /// The first output frame that presents the part, or the first one after it. A start the converter leads in
    /// to is presented some frames after the one it was applied at; the part begins there, the first one too.
    pub(super) output_frame: u64,
    /// When that frame is presented, while the device clock says so.
    pub(super) host_ns: Option<u64>,
    /// The input frames received when the callback began. All of them were heard before anything this
    /// callback or a later one presents. Of one input the count only grows, so while the input has no answer (its
    /// history was cut) the last one stands: still true, only lower. None without an input, or before its first
    /// block.
    pub(super) input_seen: Option<u64>,
    pub(super) what: What,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum What {
    /// Playback runs from here, at the session sample the history has for the frame.
    Begin { position: Samples },
    /// Playback stopped here: the session sample it had reached, read before it left playing.
    End { position: Samples, why: EndedBy },
    /// The pass takes no further part.
    Close { why: ClosedBy },
}

/// Why a part ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EndedBy {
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
pub(super) enum ClosedBy {
    Stop,
    RecordOff,
    /// Another pass latched.
    AnotherRecord,
    /// The host no longer follows a clock.
    SourceWithdrawn,
    /// The master started again and there were [`PARTS`] parts. All of them have their records.
    TooManyParts,
    /// The runtime faulted: nothing is rendered any more. The callback that failed is silent, and up to all of it
    /// may still count as played.
    Fault,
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

/// The audio thread's side.
pub(super) struct PassBoundaries {
    rings: [rtrb::Producer<Boundary>; 2],
    incomplete: Arc<AtomicU64>,
    input: Option<Arc<InputHistory>>,
    input_seen: Option<u64>,
    pass: Option<Pass>,
    /// Of the pass, or of the last one until another latches.
    bounds: Option<Bounds>,
    /// Where the present playback started: the first output frame that presents it, and its session sample. A
    /// followed start sets it, with a pass or without; a cycle's wrap and a punch leave it; any stop clears it. None
    /// while playback stands, and in a playback that ran before the records were installed.
    start: Option<(u64, Samples)>,
    /// The part begun last and the one before it.
    began: [Option<Began>; 2],
    history: History,
}

/// One reader's side: the thread that writes the take, and Main, have one each.
pub(super) struct Reader {
    ring: rtrb::Consumer<Boundary>,
    incomplete: Arc<AtomicU64>,
}

/// Made on Main. `input`: the open input's history, whose count of received frames the records carry.
pub(super) fn pair(input: Option<Arc<InputHistory>>) -> (Box<PassBoundaries>, [Reader; 2]) {
    let incomplete = Arc::new(AtomicU64::new(0));
    let ((a, a_rx), (b, b_rx)) = (rtrb::RingBuffer::new(RECORDS), rtrb::RingBuffer::new(RECORDS));
    let reader = |ring| Reader { ring, incomplete: Arc::clone(&incomplete) };
    let readers = [reader(a_rx), reader(b_rx)];
    (
        Box::new(PassBoundaries {
            rings: [a, b],
            incomplete,
            input,
            input_seen: None,
            pass: None,
            bounds: None,
            start: None,
            began: [None; 2],
            history: History::new(),
        }),
        readers,
    )
}

impl Reader {
    /// The records of `ticket`'s pass written since the last call, each given to `take`. Those of an
    /// earlier pass are dropped; a later pass's stay for its own reader.
    pub(super) fn drain(&mut self, ticket: u64, mut take: impl FnMut(Boundary)) {
        while self.ring.peek().is_ok_and(|b| b.ticket <= ticket) {
            if let Ok(boundary) = self.ring.pop()
                && boundary.ticket == ticket
            {
                take(boundary);
            }
        }
    }

    /// Some change of what `ticket`'s pass was recorded over has no record, so the pass cannot be placed by
    /// them. Asked after a [`Reader::drain`]. A later pass's gap counts against an earlier one.
    pub(super) fn incomplete(&self, ticket: u64) -> bool {
        self.incomplete.load(Ordering::Acquire) >= ticket
    }
}

impl PassBoundaries {
    fn write(&mut self, pass: Pass, at: Moment, what: What) {
        let boundary =
            Boundary { ticket: pass.ticket, part: pass.part, output_frame: at.output_frame, host_ns: at.host_ns, input_seen: self.input_seen, what };
        let mut lost = false;
        for ring in &mut self.rings {
            lost |= ring.push(boundary).is_err();
        }
        if lost {
            self.incomplete.fetch_max(pass.ticket, Ordering::AcqRel);
        }
    }

    /// A part begins at `at`. Its block is in the history, which says where it was; `pass.from` stands in only for
    /// a block that is not.
    fn begin(&mut self, mut pass: Pass, at: Moment, place: &impl Fn(f64) -> Samples) {
        self.history.part_from(at.output_frame, Some(pass.part));
        if pass.part == 0 {
            self.bounds = Some(Bounds { first: at.output_frame, closed: None });
        }
        self.began = [Some(Began { ticket: pass.ticket, part: pass.part, start: self.start }), self.began[0]];
        pass.from = self.history.edge(at.output_frame).map_or(pass.from, place);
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
    }

    fn stop(&mut self, at: Moment, place: &impl Fn(f64) -> Samples, why: EndedBy) {
        self.end(at, place, why);
        self.history.stop(at.output_frame);
        self.start = None;
    }

    fn close(&mut self, at: Moment, place: &impl Fn(f64) -> Samples, why: ClosedBy) {
        self.end(at, place, EndedBy::Closed);
        if let Some(pass) = self.pass.take() {
            self.write(pass, at, What::Close { why });
            if let Some(bounds) = &mut self.bounds {
                bounds.closed = Some(at.output_frame);
            }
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
fn placing(session: &Session) -> impl Fn(f64) -> Samples + '_ {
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
        if followed {
            boundaries.begin(Pass { ticket: ticket.sequence(), part: 0, from: point.position.sample, open: true }, begins, &placing(session));
        }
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

    /// The callback begins: what the input has received by now.
    pub(super) fn boundary_input(&mut self) {
        if let Some(boundaries) = &mut self.boundaries
            && let Some(committed) = boundaries.input.as_ref().and_then(|input| input.committed())
        {
            boundaries.input_seen = Some(committed.end);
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
    pub(super) fn set_pass_boundaries(&mut self, boundaries: Box<PassBoundaries>) {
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
