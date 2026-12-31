//! The stepped stream that drives the clock worker's own [`Pump::step`] with a [`Case`]'s callbacks,
//! and the take a start is latched on. Everything is stepped: host time is the rig's, never a
//! wall clock.
use super::displaced::{Cadence, Case};
use super::*;
use crate::device_clock::{ClockFitter, ClockKey, Direction, Observation, Observations, Observer, Reader, SharedCounts};
use crate::record::start;
use crate::record::start::observed::{Decision, History, Ordinal, Placement, Start, W_NS, WAIT_NS};
use std::sync::atomic::Ordering as AtomicOrdering;

/// The worker's park period.
pub(super) const TICK: u64 = 5_000_000;
const SLOW_TICK: u64 = 50_000_000;
/// The publication lane of [`Cadence::Every50MsOverflow`].
const SMALL_LANE: usize = 4;
/// How long [`Stream::resolve`] runs a start at most: well past the one-second wait.
pub(super) const RESOLVE_NS: u64 = 3_000_000_000;

/// What a start's placement published, read through the take's own reader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Exact(u64),
    Approximate(u64),
    /// Refused, with the reader's error text.
    Refused(&'static str),
    Pending,
}

impl Outcome {
    pub(super) fn frame(self) -> Option<u64> {
        match self {
            Self::Exact(frame) | Self::Approximate(frame) => Some(frame),
            Self::Refused(_) | Self::Pending => None,
        }
    }
}

pub(super) struct Take {
    control: start::Control,
    publisher: start::Publisher,
    pub start: start::Reader,
    pub reader: mapping::InputStart,
}

impl Take {
    /// Latch the start at output host time `host` (zero: the output had no map), carrying the
    /// duplex input ordinal `ordinal` when the shape publishes one.
    pub(super) fn latch(&mut self, host: u64, ordinal: Option<u64>) {
        let point =
            start::Point { host_ns: host, output_frame: 0, position: crate::timeline_map::Position { sample: 0, fraction: 0, denominator: 1 } };
        assert!(self.publisher.start_placed(self.start.ticket(), point, ordinal, host == 0));
    }
    /// The transport waits for the output clock before it latches ([`start::Publisher::waiting`]).
    pub(super) fn wait_for_clock(&mut self) {
        assert!(self.publisher.waiting(self.start.ticket()));
    }
    /// Stop, as it is submitted: a start not applied yet is cancelled first
    /// ([`start::Control::cancel`]); an applied one stays readable while the take finalizes.
    pub(super) fn stop(&self) {
        self.control.cancel();
    }
    pub(super) fn outcome(&self) -> Outcome {
        match self.reader.frame() {
            Ok(None) => Outcome::Pending,
            Ok(Some(frame)) if self.start.fallback().is_some_and(|f| f.approximate) => Outcome::Approximate(frame),
            Ok(Some(frame)) => Outcome::Exact(frame),
            Err(error) => Outcome::Refused(error),
        }
    }
}

/// The observed placement run at module level beside the pump: a history fed with exactly the
/// observations the lane published, drained at the pump's own steps, the pending start pinned
/// before each drain and placed after it (the order of the design's worker step).
pub(super) struct Shadow {
    pub history: History,
    queue: Vec<Observation>,
    /// The start's host time once latched (zero: the output had no map).
    pub latched: Option<u64>,
    /// The ordinal the latch carried where the production rule makes it eligible (a paired input
    /// whose capture does not precede its render publishes none).
    pub ordinal: Option<u64>,
    /// The first frame of the ordinal's originating callback's block (the newest delivered at the
    /// latch), as the production latch records it beside the ordinal.
    pub origin: Option<u64>,
    /// The deadline, set by the first step that sees the start.
    pub deadline: Option<u64>,
    /// The committed observed decision and the host time of the step that committed it.
    pub decided: Option<(Decision, u64)>,
    /// The committed placement (the observed decision, then the ordinal arm) and its step's time.
    pub placed: Option<(Placement, u64)>,
    start: Option<Start>,
}

impl Shadow {
    fn new(history: History) -> Self {
        Self { history, queue: Vec::new(), latched: None, ordinal: None, origin: None, deadline: None, decided: None, placed: None, start: None }
    }
    fn step(&mut self, now: u64) {
        let pending = self.latched.filter(|_| self.placed.is_none());
        if let Some(t) = pending.filter(|&t| t != 0 && self.decided.is_none()) {
            // Pinned from T alone, before the drain: a second and two windows back.
            self.history.pin(t.saturating_sub(WAIT_NS + 2 * W_NS));
        }
        for o in self.queue.drain(..) {
            self.history.push(o);
        }
        if let Some(t) = pending {
            let ordinal = self.ordinal.zip(self.origin).map(|(frame, origin)| Ordinal { frame, origin });
            let start = self.start.get_or_insert_with(|| Start::new(t, ordinal, Some(now)));
            self.deadline = Some(start.deadline_ns());
            let placement = start.step(&self.history, Some(now));
            if self.decided.is_none()
                && let Some(decision) = start.observed()
            {
                self.decided = Some((decision, now));
                self.history.unpin();
            }
            if placement != Placement::Pending {
                self.placed = Some((placement, now));
                self.history.unpin();
            }
        }
    }
}

pub(super) struct Stream {
    observer: Observer,
    pub pump: Pump,
    placements: rtrb::Producer<mapping::Mapping>,
    pub key: ClockKey,
    pub case: Case,
    /// Callbacks delivered so far (published or lost).
    pub delivered: u64,
    /// Callbacks whose observation was lost from publication (injected or lane overflow).
    pub lost: Vec<u64>,
    /// Worker steps taken.
    pub steps: u64,
    pub now: u64,
    next_tick: u64,
    /// The next listed time of [`Cadence::Steps`].
    listed: usize,
    last_due: u64,
    pub shadow: Shadow,
    /// Whether the pump pinned its history at every step since the latch (the shadow pins until its
    /// decision commits; the pump, until the map's placement does).
    pinned_alike: bool,
    /// Steps at which the pump's history decided as the shadow's.
    pub cross_checked: u64,
    /// Whether the step that committed the shadow's decision was among them.
    pub commit_checked: bool,
}

impl Stream {
    pub(super) fn open(case: &Case) -> Self {
        Self::open_generation(case, 834)
    }
    /// Open `case`'s stream as input generation `generation` (a reopened device is a new one).
    pub(super) fn open_generation(case: &Case, generation: u64) -> Self {
        let key = ClockKey { generation, domain: 834, direction: Direction::Input };
        let capacity = if case.cadence == Cadence::Every50MsOverflow { SMALL_LANE } else { crate::device_clock::OBSERVATIONS };
        let (send, receive) = rtrb::RingBuffer::new(capacity);
        let counts = Arc::new(SharedCounts::default());
        let observer = Observer { key, rate: case.rate as u32, next_frame: case.base_frame, faulted: false, send, counts: Arc::clone(&counts) };
        let observations = Observations { receive, counts };
        let reader = ClockReader { inner: Box::new(Reader { observations, fitter: ClockFitter::new(key), origin: HostOrigin::default() }) };
        let (pump, _, _, placements) = prepare(reader);
        let now = case.opened;
        Self {
            observer,
            pump,
            placements,
            key,
            case: case.clone(),
            delivered: 0,
            lost: Vec::new(),
            steps: 0,
            now,
            next_tick: now + TICK,
            listed: 0,
            last_due: 0,
            shadow: Shadow::new(History::new(key, case.rate as u32)),
            pinned_alike: true,
            cross_checked: 0,
            commit_checked: false,
        }
    }
    pub(super) fn arm(&mut self) -> Take {
        let (mut control, publisher) = start::pair(transit_mix::EngineEpoch(1));
        let start = control.prepare().unwrap();
        let (placement, reader) = mapping::pair(start.clone(), self.key);
        let reader = reader.with_lifetime(Arc::clone(&self.pump.state.finished));
        assert!(self.placements.push(placement).is_ok());
        Take { control, publisher, start, reader }
    }
    /// A take whose boundaries the worker places, and the side that asks for them.
    pub(super) fn arm_with_edges(&mut self) -> (Take, edges::EdgeAsker) {
        let (mut control, publisher) = start::pair(transit_mix::EngineEpoch(1));
        let start = control.prepare().unwrap();
        let (placement, reader) = mapping::pair(start.clone(), self.key);
        let (timer, asker) = edges::pair(self.key, 8, Arc::clone(&self.pump.state.finished));
        assert!(self.placements.push(placement.with_edges(timer)).is_ok());
        (Take { control, publisher, start, reader }, asker)
    }
    /// The duplex input ordinal a latch now would carry: the input's next frame, as its callback
    /// publishes it, where the production rule publishes one (`Recorder::build` gives an input
    /// whose capture does not precede its render no input progress).
    pub(super) fn ordinal(&self) -> Option<u64> {
        self.case.shape.capture_precedes_render().then(|| self.observer.next_frame())
    }
    /// Latch `take` and the shadow at host time `t` with the ordinal the latch carried, kept only
    /// where the production rule makes it eligible. Beside an eligible ordinal the input's position
    /// is published first, as a duplex input callback publishes it (its next frame and its newest
    /// block's length), so the production latch records the same originating block as the shadow.
    pub(super) fn latch(&mut self, take: &mut Take, t: u64, ordinal: Option<u64>) {
        let eligible = ordinal.filter(|_| self.case.shape.capture_precedes_render());
        if eligible.is_some()
            && let Some(newest) = self.delivered.checked_sub(1)
        {
            take.control.input_progress().publish(self.observer.next_frame(), self.case.frames(newest));
        }
        take.latch(t, eligible);
        self.latch_shadow(t, ordinal);
    }
    /// The input's next device frame (what its callback would publish).
    pub(super) fn next_frame(&self) -> u64 {
        self.observer.next_frame()
    }
    fn next_due(&self) -> Option<u64> {
        if self.case.callbacks.is_some_and(|n| self.delivered >= n) {
            return None;
        }
        Some(self.case.stamp(self.delivered).0)
    }
    /// Deliver the next callback without a worker step. Its observation is published, or lost
    /// (injected, or the lane is full): the ordinal advances either way, as on a device.
    fn deliver(&mut self) -> u64 {
        let callback = self.delivered;
        let (due, stamp) = self.case.stamp(callback);
        assert!(due >= self.last_due, "the rig delivers callbacks in order ({callback} at {due})");
        self.last_due = due;
        let frames = self.case.frames(callback);
        if self.case.dropped.is_some_and(|dropped| dropped(callback)) {
            self.observer.next_frame += frames;
            self.observer.counts.dropped.fetch_add(1, AtomicOrdering::Relaxed);
            self.lost.push(callback);
        } else {
            let first_frame = self.observer.next_frame;
            if self.observer.record(frames as usize, stamp) {
                let o = Observation { key: self.key, first_frame, frames: frames as u32, nominal_rate: self.case.rate as u32, stamp };
                self.shadow.queue.push(o);
            } else {
                self.lost.push(callback);
            }
        }
        self.delivered += 1;
        self.now = self.now.max(due);
        due
    }
    pub(super) fn step(&mut self, now: u64) {
        self.now = self.now.max(now);
        self.steps += 1;
        // The pump pins its history while its placement is pending (the map's, until the switch).
        let pinned = self.pump.placement.as_ref().and_then(mapping::Mapping::pin_floor).is_some();
        assert!(self.pump.step(|| Some(now)));
        let undecided = self.shadow.latched.is_some_and(|t| t != 0) && self.shadow.decided.is_none();
        self.shadow.step(now);
        self.cross_check(now, pinned, undecided);
    }
    /// THE SHADOW CROSS-CHECK: the pump's own history (made in `prepare`, fed by `poll_each`) holds
    /// what the module's shadow holds after every step, and, at every step since the latch at which
    /// both were pinned alike, decides as the shadow did (pending, or the decision it committed).
    fn cross_check(&mut self, now: u64, pinned: bool, undecided: bool) {
        let history = self.pump.history.as_deref().expect("an input pump keeps its history");
        assert_eq!(history.pushed(), self.shadow.history.pushed(), "the pump's history and the shadow's are fed alike");
        if !undecided {
            return;
        }
        self.pinned_alike &= pinned;
        let (Some(t), Some(deadline)) = (self.shadow.latched, self.shadow.deadline) else { return };
        if !self.pinned_alike {
            return;
        }
        let pump = history.decide(t, Some(now), deadline);
        match self.shadow.decided {
            Some((decision, at)) if at == now => {
                assert_eq!(pump, decision, "the pump's history decides as the shadow at {now}");
                self.commit_checked = true;
            }
            _ => assert!(matches!(pump, Decision::Pending(_)), "the pump's history decided {pump:?} at {now}, the shadow is pending"),
        }
        self.cross_checked += 1;
    }
    /// The next time the worker services on its own schedule (not after a delivery).
    fn next_timed_step(&self, stream_ended: bool) -> Option<u64> {
        match &self.case.cadence {
            Cadence::Every5Ms | Cadence::Every50MsOverflow => Some(self.next_tick),
            Cadence::EveryCallback | Cadence::EveryThird => stream_ended.then_some(self.next_tick),
            Cadence::Steps(times) => Some(times.get(self.listed).copied().unwrap_or(self.next_tick)),
        }
    }
    fn tick_period(&self) -> u64 {
        if self.case.cadence == Cadence::Every50MsOverflow { SLOW_TICK } else { TICK }
    }
    /// Run one event (a delivery or a worker step) at or before `until`; false when none is due.
    pub(super) fn advance(&mut self, until: u64) -> bool {
        let due = self.next_due();
        let timed = self.next_timed_step(due.is_none());
        match (due, timed) {
            (Some(due), timed) if due <= until && timed.is_none_or(|t| due <= t) => {
                self.deliver();
                let step = match self.case.cadence {
                    Cadence::EveryCallback => true,
                    Cadence::EveryThird => self.delivered.is_multiple_of(3),
                    _ => false,
                };
                if step {
                    self.step(due);
                }
                true
            }
            (_, Some(t)) if t <= until => {
                match &self.case.cadence {
                    Cadence::Steps(times) if self.listed < times.len() => self.listed += 1,
                    _ => {}
                }
                self.next_tick = t + self.tick_period();
                self.step(t);
                true
            }
            _ => false,
        }
    }
    /// Run the stream and its worker to host time `until`.
    pub(super) fn run_until(&mut self, until: u64) {
        while self.advance(until) {}
        self.now = self.now.max(until);
    }
    /// Run until `take` resolves, at most `limit` ns of host time; the outcome and the host time of
    /// the event that resolved it.
    pub(super) fn resolve(&mut self, take: &Take, limit: u64) -> (Outcome, Option<u64>) {
        let end = self.now + limit;
        loop {
            let outcome = take.outcome();
            if outcome != Outcome::Pending {
                return (outcome, Some(self.now));
            }
            if !self.advance(end) {
                return (take.outcome(), None);
            }
        }
    }
    /// Run on until the shadow placement commits, at most `limit` ns of host time.
    pub(super) fn settle_shadow(&mut self, limit: u64) {
        let end = self.now + limit;
        while self.shadow.latched.is_some() && self.shadow.placed.is_none() && self.advance(end) {}
    }
    /// Latch the shadow's start at `t` with the ordinal the latch carried, kept only where the
    /// production rule makes it eligible.
    pub(super) fn latch_shadow(&mut self, t: u64, ordinal: Option<u64>) {
        self.shadow.latched = Some(t);
        self.shadow.ordinal = ordinal.filter(|_| self.case.shape.capture_precedes_render());
        self.shadow.origin = self.origin();
    }
    /// The first frame of the newest delivered callback's block (published or lost): the block
    /// whose position a latch now reads. Before any delivery there is none, and no ordinal is
    /// admitted (production publishes no ordinal before the input's first callback).
    pub(super) fn origin(&self) -> Option<u64> {
        let newest = self.delivered.checked_sub(1)?;
        Some(self.observer.next_frame() - self.case.frames(newest))
    }
    /// Force `n` unsettled records into the pump's own history and the shadow's alike (store
    /// pressure in a test build; both stay fed and pinned as before).
    pub(super) fn force_unsettled(&mut self, n: usize) {
        self.pump.history.as_deref_mut().expect("an input pump keeps its history").force_unsettled(n);
        self.shadow.history.force_unsettled(n);
    }
    /// The device closes: the clock service requests its worker's stop, the worker's next step ends
    /// its loop, and the pump is dropped (a pending placement fails, as `Pump`'s drop ensures).
    pub(super) fn tear_down(self) {
        let Stream { mut pump, now, .. } = self;
        pump.state.stop.store(true, AtomicOrdering::Release);
        assert!(!pump.step(|| Some(now)), "a stopped worker ends");
        drop(pump);
    }
    pub(super) fn fitter(&self) -> &ClockFitter {
        &self.pump.reader.inner.fitter
    }
}

/// A start recorded on a case's stream.
pub(super) struct Run {
    pub outcome: Outcome,
    /// The host time of the event that resolved the start.
    pub resolved_at: Option<u64>,
    /// The oracle's frame.
    pub truth: Option<u64>,
    /// The ordinal the latch carried.
    pub ordinal: Option<u64>,
    /// Where the stream was run to before the latch, and the latch's host time (None: a run a
    /// test drove by hand, which the cadence matrix does not repeat).
    pub latched: Option<(u64, u64)>,
    pub stream: Stream,
}

/// Open the case's stream, arm a take, latch at `case.at()` with the shape's ordinal and run until
/// it resolves.
pub(super) fn record(case: &Case) -> Run {
    record_at(case, case.at())
}

/// As [`record`], the stream run to `latch_at` and the start latched there with host time `t`.
pub(super) fn record_latched(case: &Case, latch_at: u64, t: u64) -> Run {
    let mut stream = Stream::open(case);
    let mut take = stream.arm();
    stream.run_until(latch_at);
    let ordinal = stream.ordinal();
    stream.latch(&mut take, t, ordinal);
    let (outcome, resolved_at) = stream.resolve(&take, RESOLVE_NS);
    stream.settle_shadow(RESOLVE_NS);
    Run { outcome, resolved_at, truth: case.truth(t), ordinal, latched: Some((latch_at, t)), stream }
}

/// As [`record`], with the start latched at host time `t` (reached by the stream first).
pub(super) fn record_at(case: &Case, t: u64) -> Run {
    record_latched(case, t, t)
}
