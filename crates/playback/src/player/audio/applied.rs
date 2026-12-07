//! Applied transport evidence (ADR 0043 section 5, "Slice-1 output evidence"; installment 1c).
//!
//! The callback publishes one Copy record for every transport change it applies: a start, a Stop,
//! a running Locate, a count-in park, a loop change, a cycle wrap, a natural end and a speed change.
//! Each record carries the runtime that published it, a publication id ordered within that runtime,
//! the transport epoch the application produced, and an anchor of the applied progression: at the
//! output frame `output_frame` the transport presents `position`, advancing at
//! `sample_rate * speed / (device_rate * 1000)` session samples per output frame while `playing`,
//! wrapping inside `looped`. The host time of that frame is included when the device clock is valid
//! (the presentation mapping), and so are the active plan generation (the map revision) and Main's
//! delay compensation A, which a sender adds to the presentation time (ADR 0043 section 5,
//! `H = P(R(S)) + A/Fs + output delay`). A command-caused record carries the action sequence of the
//! command that caused it; a wrap, a natural end, a speed change and a basis change are autonomous
//! and carry none.
//!
//! While playing, a change of the scheduling basis without any transport change (a new plan from a
//! tempo edit, a new A, or the presentation mapping becoming valid or invalid) is published as a
//! [`AppliedKind::Basis`] record, so a sender never keeps scheduling against a stale basis.
//!
//! The ring is preallocated on Main with [`CAPACITY`] records per runtime. Publishing never blocks,
//! allocates or locks: a full ring drops the record and sets a sticky loss indication, which stays
//! set for this runtime; publication ids keep advancing, so a dropped record also leaves a gap. A
//! discontinuity is therefore never lost silently. A runtime fault (a render-path or handler error,
//! a panic, or a fault Main imposes) is converted once into the same sticky loss: a faulted runtime
//! publishes nothing more, so no consumer may go on trusting its earlier records. A consumer checks
//! the loss where it acts (a sender at its dispatch boundary, through a [`LossWatch`]), never only
//! through an earlier drain's result.
//!
//! Before ADR 0043's activation nothing in production installs a publisher, so the callback
//! publishes nothing (both effective sync accessors are forced Off).
//!
//! Ordering against receipts holds for a Locate and an urgent Stop only: their records are pushed by
//! the handler, before the action lane publishes the receipt, so a consumer that drains this ring
//! after reading such a receipt has that command's evidence. It does not hold for every command: a
//! Record with a count-in returns its receipt and publishes its Start only when the count-in ends,
//! and a Record waiting for the device clock publishes its Start at a later retry. A consumer must
//! therefore accept a command-caused record after its originating request retired.

use crate::action_lane::Sequence;
use crate::timeline_map::Position;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use transit_mix::PlanGeneration;
use transit_time::Range;

/// Records one runtime's ring holds (ADR 0043 section 5).
pub const CAPACITY: usize = 2048;

/// What the callback applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppliedKind {
    /// Playback started (Play, a Record start, the end of a count-in or of a clock wait).
    Start,
    /// A Stop.
    Stop,
    /// A Locate (running or not).
    Locate,
    /// A record count-in parked the transport at its start.
    CountIn,
    /// The loop was retargeted or cleared without a seek.
    Loop,
    /// A cycle wrap: the anchor is the first position after it, under the wrap's new epoch.
    Wrap,
    /// Playback reached its end position and stopped.
    End,
    /// The transport's speed changed.
    Rate,
    /// While playing, the scheduling basis changed with no transport change: the plan generation,
    /// Main's delay compensation A, or whether the presentation mapping is valid.
    Basis,
}

/// One applied transport change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppliedEvent {
    /// The runtime whose callback published it.
    pub runtime: u64,
    /// Ordered within the runtime, from 0, advancing for every record (dropped ones included).
    pub publication: u64,
    /// The command that caused it; `None` for an autonomous wrap, end or speed change.
    pub action: Option<Sequence>,
    pub kind: AppliedKind,
    /// The transport epoch the application produced.
    pub epoch: u64,
    /// The position presented at `output_frame`.
    pub position: Position,
    pub playing: bool,
    /// The output (device) frame presenting `position`.
    pub output_frame: u64,
    /// The host time of `output_frame` when the device clock was valid.
    pub host_ns: Option<u64>,
    pub sample_rate: u32,
    pub device_rate: u32,
    /// Thousandths.
    pub speed: u32,
    pub looped: Option<Range>,
    /// The active plan generation (the map revision) at the application.
    pub plan: PlanGeneration,
    /// Main's delay compensation A in session samples (the active plan's latency): a sample
    /// presented at host time P is heard at `P + A / r`.
    pub compensation: u64,
}

/// What the callback supplies; the publisher adds the runtime and the publication id.
#[derive(Debug, Clone, Copy)]
pub(super) struct Draft {
    pub action: Option<Sequence>,
    pub kind: AppliedKind,
    pub epoch: u64,
    pub position: Position,
    pub playing: bool,
    pub output_frame: u64,
    pub host_ns: Option<u64>,
    pub sample_rate: u32,
    pub device_rate: u32,
    pub speed: u32,
    pub looped: Option<Range>,
}

#[derive(Default)]
struct Loss {
    lost: AtomicBool,
    dropped: AtomicU64,
}

/// The basis a record carried: plan generation, compensation, and whether it was presented.
type Basis = (PlanGeneration, u64, bool);

/// The callback's end. Every operation is bounded and allocation free.
pub struct Publisher {
    queue: rtrb::Producer<AppliedEvent>,
    loss: Arc<Loss>,
    runtime: u64,
    next: u64,
    plan: PlanGeneration,
    compensation: u64,
    /// The basis of the last record published (`None` before the first).
    published: Option<Basis>,
    /// A runtime fault was already converted into the loss.
    fault_marked: bool,
}

/// Main's end.
pub struct Consumer {
    queue: rtrb::Consumer<AppliedEvent>,
    loss: Arc<Loss>,
    runtime: u64,
}

/// A preallocated ring for the runtime `runtime`, on Main.
#[must_use]
pub fn channel(runtime: u64) -> (Publisher, Consumer) {
    let (queue, receive) = rtrb::RingBuffer::new(CAPACITY);
    let loss = Arc::new(Loss::default());
    let publisher = Publisher {
        queue,
        loss: Arc::clone(&loss),
        runtime,
        next: 0,
        plan: PlanGeneration::default(),
        compensation: 0,
        published: None,
        fault_marked: false,
    };
    (publisher, Consumer { queue: receive, loss, runtime })
}

/// A cloneable view of one runtime's sticky loss, for a consumer that acts somewhere other than
/// where the ring is drained (a sender checks it at its dispatch boundary).
#[derive(Clone)]
pub struct LossWatch {
    loss: Arc<Loss>,
    runtime: u64,
}

impl LossWatch {
    /// The sticky loss indication.
    #[must_use]
    pub fn lost(&self) -> bool {
        self.loss.lost.load(Ordering::Acquire)
    }

    /// Records dropped (and runtime faults converted) so far; read after [`Self::lost`] is true it
    /// counts at least the loss that set it.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.loss.dropped.load(Ordering::Relaxed)
    }

    /// The runtime it watches.
    #[must_use]
    pub fn runtime(&self) -> u64 {
        self.runtime
    }

    /// Tests: a watch of a ring with no publisher, whose loss [`Self::lose`] sets.
    #[cfg(test)]
    pub(crate) fn detached(runtime: u64) -> Self {
        Self { loss: Arc::new(Loss::default()), runtime }
    }

    /// Tests: one record lost, as an overflow or a runtime fault would report it.
    #[cfg(test)]
    pub(crate) fn lose(&self) {
        self.loss.dropped.fetch_add(1, Ordering::Relaxed);
        self.loss.lost.store(true, Ordering::Release);
    }
}

impl Publisher {
    /// The active plan generation and Main's delay compensation the next records carry.
    pub(super) fn set_basis(&mut self, plan: PlanGeneration, compensation: u64) {
        self.plan = plan;
        self.compensation = compensation;
    }

    /// Whether the basis now (with `presented` saying whether the presentation mapping is valid)
    /// differs from the one the last record carried.
    pub(super) fn basis_changed(&self, presented: bool) -> bool {
        self.published != Some((self.plan, self.compensation, presented))
    }

    /// The runtime faulted: convert it into the sticky loss, once.
    pub(super) fn runtime_fault(&mut self) {
        if !self.fault_marked {
            self.fault_marked = true;
            self.lost();
        }
    }

    /// Publish one record; a full ring drops it and sets the sticky loss.
    pub(super) fn publish(&mut self, draft: Draft) {
        let publication = self.next;
        self.next = self.next.wrapping_add(1);
        let event = AppliedEvent {
            runtime: self.runtime,
            publication,
            action: draft.action,
            kind: draft.kind,
            epoch: draft.epoch,
            position: draft.position,
            playing: draft.playing,
            output_frame: draft.output_frame,
            host_ns: draft.host_ns,
            sample_rate: draft.sample_rate,
            device_rate: draft.device_rate,
            speed: draft.speed,
            looped: draft.looped,
            plan: self.plan,
            compensation: self.compensation,
        };
        self.published = Some((self.plan, self.compensation, draft.host_ns.is_some()));
        if self.queue.push(event).is_err() {
            self.lost();
        }
    }

    /// A change was applied but its record could not be formed: the loss is sticky, as on overflow.
    pub(super) fn lost(&mut self) {
        self.loss.dropped.fetch_add(1, Ordering::Relaxed);
        self.loss.lost.store(true, Ordering::Release);
    }
}

impl Consumer {
    /// Move every published record into `out`, oldest first. Records of another runtime are refused.
    /// Returns the sticky loss: true once any record of this runtime was dropped, from then on.
    pub fn drain(&mut self, out: &mut Vec<AppliedEvent>) -> bool {
        while let Ok(event) = self.queue.pop() {
            if event.runtime == self.runtime {
                out.push(event);
            }
        }
        self.lost()
    }

    /// The sticky loss indication.
    #[must_use]
    pub fn lost(&self) -> bool {
        self.loss.lost.load(Ordering::Acquire)
    }

    /// Records dropped so far.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.loss.dropped.load(Ordering::Relaxed)
    }

    /// The runtime this ring belongs to.
    #[must_use]
    pub fn runtime(&self) -> u64 {
        self.runtime
    }

    /// A watch of this runtime's sticky loss.
    #[must_use]
    pub fn watch(&self) -> LossWatch {
        LossWatch { loss: Arc::clone(&self.loss), runtime: self.runtime }
    }
}

#[cfg(test)]
#[path = "applied_tests.rs"]
mod tests;
