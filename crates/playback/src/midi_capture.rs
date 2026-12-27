//! MIDI recording capture: the audio thread copies every admitted live event, with the device
//! frame it is placed at, into a bounded lock-free queue; the control side drains it into a
//! take list. The queue is preallocated when the player is prepared, so the callback never
//! allocates, locks or waits; a full queue drops the event and counts it.
//!
//! A second, smaller queue carries render-overrun marks ([`OverrunMark`], ADR 0029): a block in
//! which a render worker's strip was silence while the pass recorded. They go into the take
//! journal; the take itself is unaffected (events are captured at admission, before any render).
//!
//! A third carries the live controller snapshot (ADR 0069 section 4.3, S1,
//! [`crate::live_controllers`]): the audio side keeps the table of every live stream's controller
//! values on the sink and copies it into this queue once per pass, when the pass's capture starts.
//! The queue holds the whole table, so the snapshot is never cut short.
use crate::live_controllers::{LiveControllers, Route, SnapshotEntry, Stream, StreamEntry};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use transit_mix::Message;
use transit_model::TrackId;

/// The most events one recording pass holds, in the queue and in the control-side take list.
pub const CAPACITY: usize = 64 * 1024;
/// Slots kept free for releases (note-offs, pedal-ups): losing one leaves a note open.
const RELEASE_RESERVE: usize = 1024;

/// One admitted event as the instrument receives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapturedEvent {
    /// The output-device frame the event is placed at (fitted from the device clock, else the
    /// approximate callback-relative placement).
    pub frame: u64,
    pub track: TrackId,
    pub channel: u8,
    pub message: Message,
    pub approximate: bool,
    /// The ingress lookahead this event was given, in output-device frames (ADR 0073 amendment
    /// A1): `frame` is its delivery stamp, `frame - lead` its arrival stamp. Recorded only;
    /// delivery reads neither.
    pub lead: u32,
    /// Session samples a track placed as heard takes off its arrival beyond its shift: while a clock
    /// is followed at another tempo than the session's, the heard delay is a longer or shorter stretch
    /// of the session than its length in samples. 0 in every other pass; read only with that shift.
    pub tempo_shift: i32,
    /// The event's OWN arrival could not be mapped through the device clock (no map, or an
    /// expired one): its stamps are the approximate fallback. Independent of `approximate`,
    /// which also says when live source ordering postponed it behind an earlier unclocked event.
    pub unmapped: bool,
    /// It arrived at or after the press of a punch in on the fly (ADR 0073 rule 3.13): press lead,
    /// kept and placed even before the latch.
    pub press: bool,
    /// The sequence of the record-start ticket whose pass captured it (0: none, a pass without a
    /// ticket). T2 (c), the pass owns its press state: an event of an earlier pass is never taken
    /// into a later pass's capture.
    pub ticket: u32,
}

/// A record-start ticket's sequence as an event carries it. Sequences count a runtime's Record presses
/// in steps of eight, so 32 bits hold half a billion of them; one past that reads as the last, never as an
/// earlier pass's.
pub(crate) fn ticket_of(sequence: u64) -> u32 {
    u32::try_from(sequence).unwrap_or(u32::MAX)
}

/// The event as it was before the lookahead and the mapping quality were recorded: the two fields
/// cost at most 8 bytes per queued event (64 Ki events: 512 KiB, allocated when a pass is prepared).
#[allow(dead_code)]
struct BeforeLead {
    frame: u64,
    track: TrackId,
    channel: u8,
    message: Message,
    approximate: bool,
}
const _: () = assert!(std::mem::size_of::<CapturedEvent>() <= std::mem::size_of::<BeforeLead>() + 8);

/// Overrun marks one pass keeps (a mark per block at most).
pub const MARK_CAPACITY: usize = 1024;
/// Snapshot entries one pass keeps: every entry the table can hold, so none is ever dropped (the
/// snapshot is written once per pass, [`Capture::clear`]).
pub const SNAPSHOT_CAPACITY: usize = crate::live_controllers::STREAMS * crate::live_controllers::ENTRIES;

/// A block in which strips were silence because their render worker overran (ADR 0029), while a
/// pass recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverrunMark {
    /// The output-device frame of the block's first sample.
    pub frame: u64,
    /// Strips silent in that block.
    pub strips: u32,
}

impl From<OverrunMark> for (u64, u32) {
    /// `(frame, strips)`, as the take journal writes a mark.
    fn from(m: OverrunMark) -> Self {
        (m.frame, m.strips)
    }
}

struct Counters {
    /// Events the audio side dropped because the queue was full.
    dropped: AtomicU64,
    /// The next capture start writes the snapshot: set when a pass is prepared ([`Capture::clear`])
    /// and taken by the first capture start after it, so each pass's snapshot is written once and
    /// its queue never holds two.
    snapshot_armed: AtomicBool,
    /// The streams the armed snapshot copies: those the prepared pass's tracks take
    /// ([`Capture::begin_pass`]), written before `snapshot_armed` is set and read after it is taken.
    wanted: [AtomicU64; crate::live_controllers::STREAMS],
    wanted_len: AtomicUsize,
    /// Snapshot entries the queue refused. Never expected: the queue holds the whole table, and
    /// the debug build asserts it. Counted and told apart from lost events.
    held_lost: AtomicU64,
    /// Events the audio side has committed, for the UI's provisional notes.
    committed: AtomicU64,
    /// Option B, K1: the highest ticket whose pass Main consumed ([`Capture::consume`]), stored before
    /// the drain; a replay or capture start for it after that went into a drained capture.
    consumed: AtomicU64,
    /// Option B, K2: the floor of the latest capture Main began ([`Capture::begin_pass_after`]),
    /// stored before its queues are emptied and its snapshot armed: a step that acted for a ticket at
    /// or below it acted while a later pass's capture began.
    begun_after: AtomicU64,
    /// Tests: live events whose capture the audio thread has decided (captured or not), counted
    /// after the decision and its push. Only with `test-hooks`: a normal build has no field.
    #[cfg(feature = "test-hooks")]
    decided: AtomicU64,
}

impl Default for Counters {
    fn default() -> Self {
        Counters {
            dropped: AtomicU64::new(0),
            snapshot_armed: AtomicBool::new(true),
            wanted: std::array::from_fn(|_| AtomicU64::new(0)),
            wanted_len: AtomicUsize::new(0),
            held_lost: AtomicU64::new(0),
            committed: AtomicU64::new(0),
            consumed: AtomicU64::new(0),
            begun_after: AtomicU64::new(0),
            #[cfg(feature = "test-hooks")]
            decided: AtomicU64::new(0),
        }
    }
}

/// The audio thread's producer. All operations are bounded and allocation free.
pub struct Sink {
    queue: rtrb::Producer<CapturedEvent>,
    marks: rtrb::Producer<OverrunMark>,
    counters: Arc<Counters>,
    /// The live controller table (S1), updated by every live event from an input stream.
    table: LiveControllers,
    snapshot: rtrb::Producer<StreamEntry>,
    /// A table carried across an audio device reopen ([`Capture::seed`]), taken before any message
    /// of the new runtime; the empty table it replaces goes back for the control side to drop.
    seed: rtrb::Consumer<Box<LiveControllers>>,
    spent: rtrb::Producer<Box<LiveControllers>>,
    /// The capture the last look ran for: `Some(owner)`, the sequence of the ticket whose pass
    /// captured (0: a pass without a ticket), or `None` when it did not run. T2 (b), the pass owns
    /// its press state: a capture start is per ticket, so a pass's snapshot never depends on what
    /// the previous pass left set (review delta3 item 2: B prepared before A's receipt).
    capturing: Option<u64>,
}

/// The control side's consumer and take list.
pub struct Capture {
    queue: rtrb::Consumer<CapturedEvent>,
    marks_rx: rtrb::Consumer<OverrunMark>,
    counters: Arc<Counters>,
    events: Vec<CapturedEvent>,
    marks: Vec<OverrunMark>,
    snapshot_rx: rtrb::Consumer<StreamEntry>,
    /// The pass's live controller snapshot, per stream, in the order its values were sent.
    snapshot: Vec<StreamEntry>,
    seed_tx: rtrb::Producer<Box<LiveControllers>>,
    spent_rx: rtrb::Consumer<Box<LiveControllers>>,
    /// Snapshot queue entries written and read once when the pair was made, so its memory is
    /// touched off the audio thread, before any capture start.
    pretouched: usize,
    /// Tests: snapshot entries given to tracks directly, standing in for the audio thread.
    #[cfg(feature = "test-hooks")]
    injected_held: Vec<SnapshotEntry>,
    held_lost_seen: u64,
    dropped_seen: u64,
    /// Events the take list refused: past the [`CAPACITY`] it holds, or past the last ticket an event can
    /// name ([`ticket_of`]).
    overflow: u64,
    /// The last ticket issued before this pass's capture was begun ([`Capture::begin_pass_after`]):
    /// an event of a ticket at or below it belongs to an earlier pass and is never taken (T2 (c)).
    floor: u64,
    #[cfg(feature = "test-hooks")]
    injected: Vec<CapturedEvent>,
}

pub fn pair(capacity: usize) -> (Capture, Sink) {
    let (producer, consumer) = rtrb::RingBuffer::new(capacity.max(1));
    let (marks, marks_rx) = rtrb::RingBuffer::new(MARK_CAPACITY);
    let (mut snapshot, mut snapshot_rx) = rtrb::RingBuffer::new(SNAPSHOT_CAPACITY);
    // Touch the whole snapshot queue here, on the thread that makes the pair: the audio thread's
    // copy at a capture start then writes memory already in place, never a first-touch page fault.
    let blank = StreamEntry { stream: 0, channel: 0, message: Message::Program { program: 0 }, order: 0 };
    let mut pretouched = 0;
    while snapshot.push(blank).is_ok() {
        pretouched += 1;
    }
    while snapshot_rx.pop().is_ok() {}
    let (seed_tx, seed) = rtrb::RingBuffer::new(1);
    let (spent, spent_rx) = rtrb::RingBuffer::new(1);
    let counters = Arc::new(Counters::default());
    (
        Capture {
            queue: consumer,
            marks_rx,
            counters: Arc::clone(&counters),
            events: Vec::new(),
            marks: Vec::new(),
            snapshot_rx,
            snapshot: Vec::new(),
            seed_tx,
            spent_rx,
            pretouched,
            #[cfg(feature = "test-hooks")]
            injected_held: Vec::new(),
            held_lost_seen: 0,
            dropped_seen: 0,
            overflow: 0,
            floor: 0,
            #[cfg(feature = "test-hooks")]
            injected: Vec::new(),
        },
        Sink { queue: producer, marks, counters, table: LiveControllers::default(), snapshot, seed, spent, capturing: None },
    )
}

impl Sink {
    /// Push one event; false when it was dropped (and counted). A non-release event leaves
    /// [`RELEASE_RESERVE`] slots to releases.
    pub fn push(&mut self, event: CapturedEvent) -> bool {
        let free = self.queue.slots();
        let room = if event.message.is_release() { free > 0 } else { free > RELEASE_RESERVE.min(self.queue.buffer().capacity() / 2) };
        if room && self.queue.push(event).is_ok() {
            self.counters.committed.fetch_add(1, Ordering::Release);
            true
        } else {
            self.counters.dropped.fetch_add(1, Ordering::Relaxed);
            false
        }
    }

    /// Push one overrun mark; false when the mark queue was full (the mark is lost, the take is
    /// not). Bounded and allocation free.
    pub fn mark_overrun(&mut self, mark: OverrunMark) -> bool {
        self.marks.push(mark).is_ok()
    }

    /// A live `message` on `channel` arrived from `stream`: the controller table remembers it
    /// (S1), whether or not a pass records. Bounded and allocation free.
    pub fn observe(&mut self, stream: Stream, channel: u8, message: &Message) {
        self.table.observe(stream, channel, message);
    }

    /// [`Sink::observe`] for a message that arrived at host time `arrival`: the controller write
    /// it made, with the slot's prior entry, for the press's ring (G8 as amended 2026-12-16).
    pub(crate) fn observe_at(&mut self, stream: Stream, channel: u8, message: &Message, arrival: u64) -> Option<crate::live_controllers::Write> {
        self.table.observe_at(stream, channel, message, arrival)
    }

    /// Take a table carried across an audio device reopen, if one waits: called before any
    /// message of a service is observed. The empty table it replaces goes back to the control side
    /// (never dropped here). Bounded and allocation free.
    pub fn take_seed(&mut self) {
        let Ok(mut carried) = self.seed.pop() else { return };
        std::mem::swap(&mut self.table, &mut *carried);
        if let Err(rtrb::PushError::Full(back)) = self.spent.push(carried) {
            // One seed per Player, and the control side drains `spent`: never full.
            debug_assert!(false, "the spent table queue holds one table");
            std::mem::forget(back);
        }
    }

    /// The table, for the Player being dropped to carry to its replacement (control side, after
    /// the audio thread let go of it).
    pub fn into_table(self) -> LiveControllers {
        self.table
    }

    /// Whether the capture runs now (a record count-in, or recording while playing). At the first
    /// capture start after a pass was prepared, the written entries of the streams that pass's
    /// tracks take go into the snapshot queue, before any event of the pass; the queue holds the
    /// whole table. Bounded by what is in use, allocation free.
    pub fn follow_capture(&mut self, capturing: bool) {
        self.follow_capture_at(capturing.then_some(0), None);
    }

    /// [`Sink::follow_capture`] for the pass of ticket `owner` (`Some`: the capture runs; 0: a pass
    /// without a ticket), a snapshot it copies reading the slots a press changed as they stood at
    /// the press (`at_press`, G8 as amended 2026-12-16). The live table is not touched. A capture
    /// start is the first look that captures for a ticket the last look did not (T2 (b)): a new
    /// ticket starts its own capture even when the previous pass's capture never stopped.
    pub(crate) fn follow_capture_at(&mut self, owner: Option<u64>, at_press: Option<&crate::live_controllers::AtPress>) {
        if owner.is_some() && owner != self.capturing && self.counters.snapshot_armed.swap(false, Ordering::AcqRel) {
            let mut wanted = [0u64; crate::live_controllers::STREAMS];
            let n = self.counters.wanted_len.load(Ordering::Acquire).min(wanted.len());
            for (w, slot) in wanted.iter_mut().zip(&self.counters.wanted).take(n) {
                *w = slot.load(Ordering::Relaxed);
            }
            let (snapshot, counters) = (&mut self.snapshot, &self.counters);
            self.table.snapshot_at(&wanted[..n], at_press, |entry| {
                if snapshot.push(entry).is_err() {
                    debug_assert!(false, "the snapshot queue holds the whole table");
                    counters.held_lost.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        self.capturing = owner;
    }

    /// The controllers written after the table's write `order`, of the streams the last snapshot copied: what changed
    /// while a followed master stood still. Bounded by the table, allocation free.
    pub(crate) fn changed_after(&self, order: u64, mut out: impl FnMut(StreamEntry)) {
        let mut wanted = [0u64; crate::live_controllers::STREAMS];
        let n = self.counters.wanted_len.load(Ordering::Acquire).min(wanted.len());
        for (w, slot) in wanted.iter_mut().zip(&self.counters.wanted).take(n) {
            *w = slot.load(Ordering::Relaxed);
        }
        self.table.snapshot(&wanted[..n], |entry| {
            if entry.order > order {
                out(entry);
            }
        });
    }

    /// The ticket whose capture the last look ran for (`None`: it did not run).
    pub(crate) fn capturing(&self) -> Option<u64> {
        self.capturing
    }

    /// Option B's keyed checks (K1, K2), after the step's pushes and snapshot: the highest ticket whose
    /// pass Main consumed, and the floor of the latest capture Main began. One SeqCst fence, then two
    /// loads, allocation free. The fence pairs with the one in [`Capture::consume`] and in
    /// [`Capture::begin_pass_after`] (a store, a fence, then a load on each side): either Main's drain
    /// sees what this side pushed, or this side sees Main's store.
    pub(crate) fn press_checks(&self) -> (u64, u64) {
        std::sync::atomic::fence(Ordering::SeqCst);
        (self.counters.consumed.load(Ordering::SeqCst), self.counters.begun_after.load(Ordering::SeqCst))
    }

    /// Tests: the audio thread has decided one live event's capture (after any push), so a test
    /// can wait for an event to reach that decision. One atomic add, allocation and lock free.
    #[cfg(feature = "test-hooks")]
    pub fn note_decided(&self) {
        self.counters.decided.fetch_add(1, Ordering::Release);
    }
}

impl Capture {
    /// Move everything the audio side committed into the take list. Control thread, any rate.
    pub fn poll(&mut self) {
        // An empty table the audio thread swapped out for a carried one is dropped here.
        while self.spent_rx.pop().is_ok() {}
        while let Ok(event) = self.queue.pop() {
            // T2 (c), the pass owns its press state: an event an earlier pass's ticket captured (a
            // stale replay that reached the queue after this pass began) is never this pass's.
            if event.ticket != 0 && u64::from(event.ticket) <= self.floor {
                // Past the 32 bits no pass can be told from an earlier one: lost, so counted.
                if event.ticket == u32::MAX {
                    self.overflow += 1;
                }
                continue;
            }
            if self.events.len() < CAPACITY {
                self.events.push(event);
            } else {
                self.overflow += 1;
            }
        }
        while let Ok(mark) = self.marks_rx.pop() {
            if self.marks.len() < MARK_CAPACITY {
                self.marks.push(mark);
            }
        }
        let fresh = self.snapshot.len();
        while let Ok(entry) = self.snapshot_rx.pop() {
            self.snapshot.push(entry);
        }
        if self.snapshot.len() > fresh {
            self.snapshot.sort_by_key(|e| e.order);
        }
        #[cfg(feature = "test-hooks")]
        self.events.append(&mut self.injected);
    }

    /// The pass's live controller snapshot so far (after [`Capture::poll`]), per stream, in
    /// sending order.
    pub fn snapshot(&self) -> &[StreamEntry] {
        &self.snapshot
    }

    /// The pass's live controller snapshot given to the tracks of `routes`
    /// ([`crate::live_controllers::attribute`]), in sending order.
    pub fn held(&self, routes: &[Route]) -> Vec<SnapshotEntry> {
        #[allow(unused_mut)]
        let mut held = crate::live_controllers::attribute(&self.snapshot, routes);
        #[cfg(feature = "test-hooks")]
        {
            held.extend_from_slice(&self.injected_held);
            held.sort_by_key(|e| e.order);
        }
        held
    }

    /// Snapshot entries lost since the last [`Capture::clear`] (never expected: the queue holds the
    /// whole table).
    pub fn held_lost(&self) -> u64 {
        self.counters.held_lost.load(Ordering::Relaxed).saturating_sub(self.held_lost_seen)
    }

    /// The events captured so far, oldest first (after [`Capture::poll`]).
    pub fn events(&self) -> &[CapturedEvent] {
        &self.events
    }

    /// The overrun marks of the pass so far, oldest first (after [`Capture::poll`]).
    pub fn marks(&self) -> &[OverrunMark] {
        &self.marks
    }

    /// Events lost to a full queue or take list since the last [`Capture::clear`].
    pub fn dropped(&self) -> u64 {
        self.counters.dropped.load(Ordering::Relaxed).saturating_sub(self.dropped_seen) + self.overflow
    }

    /// Events the audio side has committed since the player was prepared.
    pub fn committed(&self) -> u64 {
        self.counters.committed.load(Ordering::Acquire)
    }

    /// Start a new pass with no stream's controller state wanted ([`Capture::begin_pass`]).
    pub fn clear(&mut self) {
        self.begin_pass(&[]);
    }

    /// Start a new pass whose tracks take `streams` (input identities): forget the take list, the
    /// snapshot and the drop counts. Leftovers still in the queues from before the pass are
    /// discarded; the next capture start writes the snapshot of those streams (once).
    pub fn begin_pass(&mut self, streams: &[u64]) {
        self.begin_pass_after(streams, 0);
    }

    /// [`Capture::begin_pass`] for a pass whose tickets are all issued after ticket `issued`: an
    /// event captured for a ticket at or below it is never taken into this pass (T2 (c)).
    pub fn begin_pass_after(&mut self, streams: &[u64], issued: u64) {
        self.floor = issued;
        // K2 (option B): published before anything of the earlier pass is discarded or the snapshot
        // re-armed, so a step of the audio thread still acting for a ticket at or below `issued`
        // finds it after its own fence (or its pushes are drained here, before the new pass).
        // The test-only mutation `--cfg transit_history_mutation="begun_fence"` weakens this as
        // `consume_fence` weakens [`Capture::consume`] (never in a product build).
        #[cfg(not(transit_history_mutation = "begun_fence"))]
        {
            self.counters.begun_after.fetch_max(issued, Ordering::SeqCst);
            std::sync::atomic::fence(Ordering::SeqCst);
        }
        #[cfg(transit_history_mutation = "begun_fence")]
        self.counters.begun_after.store(self.counters.begun_after.load(Ordering::Relaxed).max(issued), Ordering::Release);
        self.counters.snapshot_armed.store(false, Ordering::Release);
        while self.queue.pop().is_ok() {}
        while self.marks_rx.pop().is_ok() {}
        while self.snapshot_rx.pop().is_ok() {}
        self.events.clear();
        self.marks.clear();
        self.snapshot.clear();
        self.overflow = 0;
        self.dropped_seen = self.counters.dropped.load(Ordering::Relaxed);
        self.held_lost_seen = self.counters.held_lost.load(Ordering::Relaxed);
        #[cfg(feature = "test-hooks")]
        {
            self.injected.clear();
            self.injected_held.clear();
        }
        let mut n = 0;
        for &stream in streams {
            if n < self.counters.wanted.len() && !self.counters.wanted[..n].iter().any(|w| w.load(Ordering::Relaxed) == stream) {
                self.counters.wanted[n].store(stream, Ordering::Relaxed);
                n += 1;
            }
        }
        self.counters.wanted_len.store(n, Ordering::Release);
        self.counters.snapshot_armed.store(true, Ordering::Release);
    }

    /// Hand the replacement's audio thread a table carried across an audio device reopen; false
    /// when one already waits. Control side.
    pub fn seed(&mut self, table: Box<LiveControllers>) -> bool {
        self.seed_tx.push(table).is_ok()
    }

    /// Snapshot queue entries touched when the pair was made: the whole queue.
    pub fn pretouched(&self) -> usize {
        self.pretouched
    }

    /// Option B, K1: Main is about to drain the pass of `ticket` for good. Stored before the drain
    /// with a SeqCst fence: either the drain sees what the audio thread pushed for `ticket`, or the
    /// audio thread's check after its push (its own fence, then [`Sink::press_checks`]) sees this.
    pub fn consume(&mut self, ticket: u64) {
        // The test-only mutation `--cfg transit_history_mutation="consume_fence"` (never in a product
        // build) weakens this to a release store with no fence: the drain's loads may then pass the
        // store, on x86 as well, and the stress test in this module's tests sees a push neither side
        // saw. (A locked read-modify-write is itself a full barrier on x86, so the fence alone would
        // not bite there.)
        #[cfg(not(transit_history_mutation = "consume_fence"))]
        {
            self.counters.consumed.fetch_max(ticket, Ordering::SeqCst);
            std::sync::atomic::fence(Ordering::SeqCst);
        }
        #[cfg(transit_history_mutation = "consume_fence")]
        self.counters.consumed.store(self.counters.consumed.load(Ordering::Relaxed).max(ticket), Ordering::Release);
    }

    /// Take the list and the drop count, ending the pass (the overrun marks stay readable through
    /// [`Capture::take_marks`] until the next [`Capture::clear`]; the snapshot is taken with
    /// [`Capture::take_snapshot`]).
    pub fn finish(&mut self) -> (Vec<CapturedEvent>, u64) {
        self.poll();
        let dropped = self.dropped();
        let events = std::mem::take(&mut self.events);
        self.overflow = 0;
        self.dropped_seen = self.counters.dropped.load(Ordering::Relaxed);
        (events, dropped)
    }

    /// The pass's live controller snapshot given to the tracks of `routes`, taken.
    pub fn take_snapshot(&mut self, routes: &[Route]) -> Vec<SnapshotEntry> {
        self.poll();
        let held = self.held(routes);
        self.snapshot.clear();
        #[cfg(feature = "test-hooks")]
        self.injected_held.clear();
        held
    }

    /// Stand in for the audio thread's snapshot in device-free tests: an entry already given to
    /// its track.
    #[cfg(feature = "test-hooks")]
    pub fn inject_snapshot(&mut self, entry: SnapshotEntry) {
        self.injected_held.push(entry);
    }

    /// The pass's overrun marks, taken.
    pub fn take_marks(&mut self) -> Vec<OverrunMark> {
        std::mem::take(&mut self.marks)
    }

    /// Tests: live events whose capture the audio thread has decided since the player was
    /// prepared. Read with Acquire: an event pushed before its count is then in the queue.
    #[cfg(feature = "test-hooks")]
    pub fn decided(&self) -> u64 {
        self.counters.decided.load(Ordering::Acquire)
    }

    /// Stand in for the audio thread in device-free tests.
    #[cfg(feature = "test-hooks")]
    pub fn inject(&mut self, event: CapturedEvent) {
        self.injected.push(event);
    }
}

#[cfg(test)]
#[path = "midi_capture_fence_tests.rs"]
mod fence_tests;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use transit_mix::NoteId;
    use transit_rt::testing::measure;

    fn on(frame: u64) -> CapturedEvent {
        CapturedEvent {
            frame,
            track: TrackId(1),
            channel: 0,
            message: Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE },
            approximate: false,
            lead: 0,
            tempo_shift: 0,
            unmapped: false,
            press: false,
            ticket: 0,
        }
    }
    fn off(frame: u64) -> CapturedEvent {
        CapturedEvent { message: Message::NoteOff { key: 60, velocity: 0, id: NoteId::NONE }, ..on(frame) }
    }

    #[test]
    fn pushing_allocates_nothing_and_keeps_frames_in_order() {
        let (mut capture, mut sink) = pair(64);
        let (pushed, heap) = measure(|| (0..10).filter(|i| sink.push(on(*i * 100))).count());
        assert!(heap.is_zero(), "{heap:?}");
        assert_eq!(pushed, 10);
        assert_eq!(capture.committed(), 10);
        capture.poll();
        assert_eq!(capture.events().iter().map(|e| e.frame).collect::<Vec<_>>(), (0..10).map(|i| i * 100).collect::<Vec<_>>());
        assert_eq!(capture.dropped(), 0);
    }

    /// A ticket whose sequence does not fit the event's 32 bits reads as the last one, so an event past
    /// them is never taken into another pass; it is counted as lost. An earlier pass's event left over
    /// within them is not this pass's loss. Control: keeping the low 32 bits gives it an early pass's
    /// ticket, uncounted.
    #[test]
    fn an_event_past_the_ticket_limit_is_dropped_and_counted_never_another_passs() {
        let limit = u64::from(u32::MAX);
        assert_eq!([0, 8, limit - 7, limit].map(ticket_of), [0, 8, u32::MAX - 7, u32::MAX]);
        assert_eq!([limit + 1, limit + 9, u64::MAX].map(ticket_of), [u32::MAX; 3], "past it: the last, not a wrapped one");
        let (mut capture, mut sink) = pair(64);
        capture.begin_pass_after(&[], limit + 1);
        assert!(sink.push(CapturedEvent { ticket: ticket_of(limit + 9), ..on(100) }));
        assert!(sink.push(CapturedEvent { ticket: ticket_of(limit - 7), ..on(200) }));
        capture.poll();
        assert_eq!((capture.events().len(), capture.dropped()), (0, 1), "the event past the limit is lost; the earlier pass's is not");
    }

    #[test]
    fn a_full_queue_drops_and_counts_but_keeps_room_for_releases() {
        let (mut capture, mut sink) = pair(8);
        let ((ons, offs), heap) = measure(|| {
            let ons = (0..8).filter(|i| sink.push(on(*i))).count();
            let offs = (0..8).filter(|i| sink.push(off(100 + *i))).count();
            (ons, offs)
        });
        assert!(heap.is_zero(), "{heap:?}");
        // Half the queue is reserved for releases in a queue this small.
        assert_eq!((ons, offs), (4, 4));
        assert_eq!(capture.dropped(), 8);
        capture.poll();
        assert_eq!(capture.events().len(), 8);
        let (events, dropped) = capture.finish();
        assert_eq!((events.len(), dropped), (8, 8));
        assert_eq!(capture.dropped(), 0, "finish ends the pass");
    }

    #[test]
    fn overrun_marks_travel_beside_the_events_allocation_free() {
        let (mut capture, mut sink) = pair(16);
        let (ok, heap) = measure(|| sink.push(on(5)) && sink.mark_overrun(OverrunMark { frame: 128, strips: 2 }));
        assert!(ok && heap.is_zero(), "{heap:?}");
        capture.poll();
        assert_eq!(capture.events().len(), 1);
        assert_eq!(capture.marks(), [OverrunMark { frame: 128, strips: 2 }]);
        assert_eq!(capture.take_marks().len(), 1);
        sink.mark_overrun(OverrunMark { frame: 256, strips: 1 });
        capture.clear();
        capture.poll();
        assert!(capture.marks().is_empty(), "a new pass forgets the old marks");
    }

    /// ADR 0069 section 4.3, S1: the table goes into the capture once per pass, when the capture
    /// starts, with the live input's own values; a value sent after the start is an event, not a
    /// snapshot entry; a second capture start in the same pass writes nothing more. Allocation free
    /// on the audio side.
    #[test]
    fn the_snapshot_is_written_once_when_the_capture_starts() {
        let (mut capture, mut sink) = pair(64);
        let keys = Stream { slot: 0, id: 7 };
        capture.begin_pass(&[7]);
        let pedal = |value| Message::Control { cc: 64, value };
        let ((), heap) = measure(|| {
            sink.observe(keys, 0, &pedal(100));
            sink.observe(keys, 0, &Message::Control { cc: 1, value: 30 });
            sink.follow_capture(false);
            sink.follow_capture(true);
            sink.follow_capture(true);
            sink.observe(keys, 0, &pedal(0));
            sink.follow_capture(false);
            sink.follow_capture(true);
        });
        assert!(heap.is_zero(), "{heap:?}");
        capture.poll();
        let got: Vec<Message> = capture.snapshot().iter().map(|e| e.message).collect();
        assert_eq!(got, vec![pedal(100), Message::Control { cc: 1, value: 30 }], "once, in sending order");
        sink.follow_capture(false);
        sink.follow_capture(true);
        capture.begin_pass(&[7]);
        capture.poll();
        assert!(capture.snapshot().is_empty(), "a new pass forgets a snapshot pushed before it");
        sink.follow_capture(false);
        sink.follow_capture(true);
        capture.poll();
        let got: Vec<Message> = capture.snapshot().iter().map(|e| e.message).collect();
        assert_eq!(got, vec![Message::Control { cc: 1, value: 30 }, pedal(0)], "the next pass's own snapshot");
    }

    /// Every stream slot with every entry written: the sink of the reviewed worst case.
    fn full_sink() -> (Capture, Sink) {
        use crate::live_controllers::{STREAMS, cc_slot};
        let (capture, mut sink) = pair(64);
        for slot in 0..STREAMS {
            let stream = Stream { slot: u16::try_from(slot).unwrap(), id: 100 + slot as u64 };
            for channel in 0..16u8 {
                for c in (0..=127u8).filter(|c| cc_slot(*c).is_some()) {
                    sink.observe(stream, channel, &Message::Control { cc: c, value: 127 });
                }
                sink.observe(stream, channel, &Message::PitchBend { value: 9_000 });
                sink.observe(stream, channel, &Message::ChannelPressure { value: 3 });
                sink.observe(stream, channel, &Message::Program { program: 4 });
            }
        }
        (capture, sink)
    }

    /// The snapshot at the queue's bound (the maintainer's invariant): every stream slot with every
    /// entry written and every stream wanted, the capture starts: every entry reaches the control
    /// side and none is lost, and the take's track reads its stream's whole state. Control:
    /// [`SNAPSHOT_CAPACITY`] back to two rows (the push fails and the debug assertion fires).
    #[test]
    fn the_snapshot_at_the_queues_bound_keeps_every_entry() {
        use crate::live_controllers::{ENTRIES, STREAMS};
        let (mut capture, mut sink) = full_sink();
        let all: Vec<u64> = (0..STREAMS as u64).map(|slot| 100 + slot).collect();
        capture.begin_pass(&all);
        let ((), heap) = measure(|| sink.follow_capture(true));
        assert!(heap.is_zero(), "{heap:?}");
        capture.poll();
        assert_eq!((capture.snapshot().len(), capture.held_lost()), (STREAMS * ENTRIES, 0));
        let armed = Route { track: TrackId(9), stream: 100 + 63, channels: u16::MAX };
        let held = capture.take_snapshot(&[armed]);
        assert_eq!(held.len(), ENTRIES, "the armed track's stream, whole");
        assert!(held.iter().any(|e| e.channel == 15 && e.message == Message::Control { cc: 64, value: 127 }));
    }

    /// The copy at a capture start is bounded by what is in use: with every stream full, a pass
    /// whose tracks take 1, 4 or 64 streams pushes exactly those streams' written entries; a
    /// stream with three written values pushes three. Control: the wanted list ignored in
    /// `follow_capture` (every row copied).
    #[test]
    fn the_snapshot_copies_only_the_streams_the_pass_takes_and_their_written_values() {
        use crate::live_controllers::ENTRIES;
        for routed in [1u64, 4, 64] {
            let (mut capture, mut sink) = full_sink();
            let wanted: Vec<u64> = (0..routed).map(|slot| 100 + slot).collect();
            capture.begin_pass(&wanted);
            sink.follow_capture(true);
            capture.poll();
            assert_eq!(capture.snapshot().len(), usize::try_from(routed).unwrap() * ENTRIES, "{routed} routed streams");
        }
        let (mut capture, mut sink) = pair(64);
        let keys = Stream { slot: 5, id: 3 };
        for (cc, value) in [(64, 127), (1, 20), (7, 90)] {
            sink.observe(keys, 0, &Message::Control { cc, value });
        }
        sink.observe(Stream { slot: 6, id: 4 }, 0, &Message::Control { cc: 64, value: 127 });
        capture.begin_pass(&[3]);
        sink.follow_capture(true);
        capture.poll();
        assert_eq!(capture.snapshot().len(), 3, "the kinds that hold a value, of the routed stream only");
    }

    /// The snapshot queue's memory is touched when the pair is made, before any capture start
    /// (the latch): the whole queue was written and read once there. Control: the touch loop
    /// removed from `pair`.
    #[test]
    fn the_snapshot_queue_is_touched_before_any_capture_start() {
        let (capture, _sink) = pair(64);
        assert_eq!(capture.pretouched(), SNAPSHOT_CAPACITY);
        assert!(capture.snapshot().is_empty(), "the touch leaves nothing in the queue");
    }

    /// A table carried across an audio device reopen: the pedal held before the reopen is in the
    /// replacement's snapshot (its input was carried, same identity); a row of an input that did
    /// not survive is dropped. The empty table the carried one replaced goes back to the control
    /// side. Control: no seed (the replacement's empty table).
    #[test]
    fn a_table_carried_across_a_reopen_keeps_the_held_pedal_of_a_carried_input() {
        let keys = Stream { slot: 0, id: 11 };
        let gone = Stream { slot: 1, id: 12 };
        let (_old_capture, mut old) = pair(64);
        old.observe(keys, 0, &Message::Control { cc: 64, value: 127 });
        old.observe(gone, 0, &Message::Control { cc: 64, value: 127 });
        let mut table = Box::new(old.into_table());
        table.retain_streams(&[11]);
        let (mut capture, mut sink) = pair(64);
        assert!(capture.seed(table));
        let ((), heap) = measure(|| sink.take_seed());
        assert!(heap.is_zero(), "{heap:?}");
        capture.begin_pass(&[11, 12]);
        sink.follow_capture(true);
        capture.poll();
        let got: Vec<(u64, Message)> = capture.snapshot().iter().map(|e| (e.stream, e.message)).collect();
        assert_eq!(got, vec![(11, Message::Control { cc: 64, value: 127 })]);
    }

    #[test]
    fn clear_discards_what_came_before_the_pass() {
        let (mut capture, mut sink) = pair(16);
        sink.push(on(1));
        capture.poll();
        sink.push(on(2));
        capture.clear();
        assert!(capture.events().is_empty());
        capture.poll();
        assert!(capture.events().is_empty());
    }

    #[test]
    fn draining_for_the_journal_leaves_the_audio_side_push_allocation_free() {
        // The control side polls and reads `events()` every frame to append them to the MIDI
        // journal; the audio side's `push` stays bounded and allocation free around it.
        let (mut capture, mut sink) = pair(64);
        for round in 0..4 {
            let (pushed, heap) = measure(|| (0..8).filter(|i| sink.push(on(round * 100 + *i))).count());
            assert!(heap.is_zero(), "{heap:?}");
            assert_eq!(pushed, 8);
            capture.poll();
            assert_eq!(capture.events().len(), usize::try_from((round + 1) * 8).unwrap());
        }
    }
}
