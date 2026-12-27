//! How far the records of a pass count (#940). The callback writes records while it fills a buffer, and a fill
//! that fails is silence: nothing it wrote happened. So a reader may take records out at any time and acts on
//! none that is not published here, once for each fill, when it is over.
//!
//! - A successful fill publishes everything written so far, as numbers of records and events, and whether
//!   the pass is closed.
//! - A failed fill publishes none of its own, and in its place that the pass ended at the fill's first
//!   frame ([`FaultEnd`]). Nothing is published after it.
//!
//! **The count of received input goes first.** The callback stores it, sampled as the fill began, before the
//! word; a reader loads it before the word. So whoever sees a fill's count sees at least what the fill before it
//! published: a boundary the count has passed is never unknown to who reads the count.
//!
//! Stores only on the audio thread: no allocation, no lock, no wait.

use super::pass_boundary::{Boundary, Captured, Losses};
use super::*;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64};

const NONE: u64 = u64::MAX;

/// The published word.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Word {
    /// How many records count, since the pass latched.
    pub(super) records: u16,
    /// How many captured events do.
    pub(super) events: u32,
    /// The pass takes no further part.
    pub(super) closed: bool,
    /// A fill failed: the fault result says where the pass ended.
    pub(super) fault: bool,
    /// The pass latched.
    pub(super) latched: bool,
}

impl Word {
    fn bits(self) -> u64 {
        u64::from(self.events)
            | u64::from(self.records) << 32
            | u64::from(self.closed) << 48
            | u64::from(self.fault) << 49
            | u64::from(self.latched) << 50
    }

    fn of(bits: u64) -> Word {
        let flag = |n: u32| bits >> n & 1 == 1;
        Word { events: bits as u32, records: (bits >> 32) as u16, closed: flag(48), fault: flag(49), latched: flag(50) }
    }
}

/// Where a failed fill ended the pass: its first output frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FaultEnd {
    pub(super) output_frame: u64,
    pub(super) host_ns: Option<u64>,
    pub(super) input_seen: Option<u64>,
    /// The last part, and where it ends if it was still open.
    pub(super) part: u16,
    pub(super) ended: Option<Samples>,
    /// The notes captured since the last publication, which are given up.
    pub(super) attacks: u32,
}

/// Shared by the callback and the readers of one pass.
pub(super) struct Publication {
    input: AtomicU64,
    word: AtomicU64,
    /// Some record of the pass was lost. Raised before the word that counts what came after it.
    incomplete: AtomicBool,
    /// Main no longer wants a pass that has not latched.
    withdrawn: AtomicBool,
    fault: [AtomicU64; 5],
    ended: AtomicI64,
    /// [`Losses`], each number only growing, the frame only going back.
    losses: [AtomicU64; 3],
}

impl Publication {
    pub(super) fn new() -> Self {
        Self {
            input: AtomicU64::new(NONE),
            word: AtomicU64::new(0),
            incomplete: AtomicBool::new(false),
            withdrawn: AtomicBool::new(false),
            fault: std::array::from_fn(|_| AtomicU64::new(NONE)),
            ended: AtomicI64::new(0),
            losses: [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(NONE)],
        }
    }

    /// The callback, at the end of a successful fill.
    pub(super) fn publish(&self, input: Option<u64>, word: Word) {
        if let Some(input) = input {
            self.input.store(input, Ordering::Release);
        }
        self.word.store(word.bits(), Ordering::Release);
    }

    /// The callback, at the end of a failed one. `end`: none, a pass nothing was heard of.
    pub(super) fn fail(&self, end: Option<FaultEnd>) {
        if let Some(end) = end {
            let part = u64::from(end.part) | u64::from(end.ended.is_some()) << 16;
            for (slot, value) in
                self.fault.iter().zip([end.output_frame, end.host_ns.unwrap_or(NONE), end.input_seen.unwrap_or(NONE), part, u64::from(end.attacks)])
            {
                slot.store(value, Ordering::Relaxed);
            }
            self.ended.store(end.ended.unwrap_or(0), Ordering::Relaxed);
        }
        let word = Word { closed: true, fault: true, latched: end.is_some(), ..self.word() };
        self.word.store(word.bits(), Ordering::Release);
    }

    pub(super) fn word(&self) -> Word {
        Word::of(self.word.load(Ordering::Acquire))
    }

    fn fault_end(&self) -> Option<FaultEnd> {
        let [frame, host, input, part, attacks] = self.fault.each_ref().map(|slot| slot.load(Ordering::Relaxed));
        let some = |value: u64| (value != NONE).then_some(value);
        Some(FaultEnd {
            output_frame: some(frame)?,
            host_ns: some(host),
            input_seen: some(input),
            part: part as u16,
            ended: (part >> 16 & 1 == 1).then(|| self.ended.load(Ordering::Relaxed)),
            attacks: u32::try_from(attacks).unwrap_or(u32::MAX),
        })
    }

    /// The callback, before the word that counts what came before.
    pub(super) fn count(&self, losses: Losses) {
        let of = [u64::from(losses.paused_notes), u64::from(losses.unplaced_notes), losses.lost_from.unwrap_or(NONE)];
        for (slot, value) in self.losses.iter().zip(of) {
            slot.store(value, Ordering::Relaxed);
        }
    }

    fn losses(&self) -> Losses {
        let [paused, unplaced, lost] = self.losses.each_ref().map(|slot| slot.load(Ordering::Relaxed));
        let notes = |n| u32::try_from(n).unwrap_or(u32::MAX);
        Losses { paused_notes: notes(paused), unplaced_notes: notes(unplaced), lost_from: (lost != NONE).then_some(lost) }
    }

    pub(super) fn lose(&self) {
        self.incomplete.store(true, Ordering::Release);
    }

    pub(super) fn withdraw(&self) {
        self.withdrawn.store(true, Ordering::Release);
    }

    pub(super) fn withdrawn(&self) -> bool {
        self.withdrawn.load(Ordering::Acquire)
    }
}

/// What a reader knows of the pass after a [`Reader::read`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Known {
    /// Input frames received: every boundary not given out by now lies at or after it. None: no count yet.
    pub(crate) input: Option<u64>,
    pub(crate) events: u32,
    pub(crate) latched: bool,
    /// The pass takes no further part, and all of its records were given out.
    pub(crate) closed: bool,
    /// Some change of what the pass was recorded over has no record: it cannot be placed by them.
    pub(crate) incomplete: bool,
}

/// One reader's side of one pass: the thread that writes the take, and Main, have one each.
pub(crate) struct Reader {
    ring: rtrb::Consumer<Boundary>,
    publication: Arc<Publication>,
    ticket: u64,
    taken: u16,
    fault_told: bool,
}

impl Known {
    /// The pass goes on, whether its master plays or stands: Record stays engaged while it waits.
    pub(crate) fn engaged(&self) -> bool {
        self.latched && !self.closed
    }
}

impl Reader {
    pub(super) fn new(ticket: u64, ring: rtrb::Consumer<Boundary>, publication: Arc<Publication>) -> Self {
        Self { ring, publication, ticket, taken: 0, fault_told: false }
    }

    /// Gives `take` the records published since the last call, in order, and says what is known by them. After a
    /// fault the last two are the end of the part that played and the close, where the failed fill began.
    pub(crate) fn read(&mut self, mut take: impl FnMut(Boundary)) -> Known {
        let input = self.publication.input.load(Ordering::Acquire);
        let word = self.publication.word();
        let incomplete = self.publication.incomplete.load(Ordering::Acquire);
        while self.taken < word.records
            && let Ok(boundary) = self.ring.pop()
        {
            self.taken += 1;
            take(boundary);
        }
        if word.fault
            && !std::mem::replace(&mut self.fault_told, true)
            && let Some(end) = self.publication.fault_end()
        {
            end.records(self.ticket).into_iter().flatten().for_each(&mut take);
        }
        Known { input: (input != NONE).then_some(input), events: word.events, latched: word.latched, closed: word.closed, incomplete }
    }

    /// The pass latched. Nothing is taken out.
    pub(crate) fn latched(&self) -> bool {
        self.publication.word().latched
    }

    /// The pass latched over a followed clock and takes further parts, whether its master plays or stands: Record
    /// stays engaged while it waits. Nothing is taken out.
    pub(crate) fn engaged(&self) -> bool {
        let Word { latched, closed, .. } = self.publication.word();
        Known { latched, closed, ..Known::default() }.engaged()
    }

    /// Main: the pass will not latch, or need not.
    pub(crate) fn withdraw(&self) {
        self.publication.withdraw();
    }
}

/// The captured events of one pass, for Main.
pub(crate) struct Events {
    ring: rtrb::Consumer<Captured>,
    publication: Arc<Publication>,
    taken: u32,
}

impl Events {
    pub(super) fn new(ring: rtrb::Consumer<Captured>, publication: Arc<Publication>) -> Self {
        Self { ring, publication, taken: 0 }
    }

    /// Gives `take` the events published since the last call. Then what the pass lost so far; of a pass a fault
    /// ended also the notes of the fill that failed.
    pub(crate) fn read(&mut self, mut take: impl FnMut(Captured)) -> Losses {
        let word = self.publication.word();
        while self.taken < word.events
            && let Ok(captured) = self.ring.pop()
        {
            self.taken += 1;
            take(captured);
        }
        let mut losses = self.publication.losses();
        if word.fault
            && let Some(end) = self.publication.fault_end()
        {
            losses.unplaced_notes = losses.unplaced_notes.saturating_add(end.attacks);
        }
        losses
    }
}

/// The callback's side for the tests of who reads it elsewhere: records written and published by hand.
#[cfg(test)]
pub(crate) struct Publisher {
    ring: rtrb::Producer<Boundary>,
    publication: Arc<Publication>,
    records: u16,
}

#[cfg(test)]
impl Publisher {
    pub(crate) fn new(ticket: u64) -> (Self, Reader) {
        let publication = Arc::new(Publication::new());
        let (ring, read) = rtrb::RingBuffer::new(super::pass_boundary::RECORDS);
        let reader = Reader::new(ticket, read, Arc::clone(&publication));
        (Self { ring, publication, records: 0 }, reader)
    }

    /// A pass latched where no clock is followed: closed, with no record.
    pub(crate) fn publish_closed(&mut self, seen: u64) {
        self.publication.publish(Some(seen), Word { closed: true, latched: true, ..Word::default() });
    }

    /// A fill that wrote `records` is over, with `seen` input frames received as it began.
    #[allow(clippy::unwrap_used)]
    pub(crate) fn fill(&mut self, records: &[Boundary], seen: u64) {
        for record in records {
            self.ring.push(*record).unwrap();
            self.records += 1;
        }
        let closed = records.last().is_some_and(|r| matches!(r.what, super::pass_boundary::What::Close { .. }));
        self.publication.publish(Some(seen), Word { records: self.records, closed, latched: true, ..Word::default() });
    }
}
