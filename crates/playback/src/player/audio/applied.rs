//! Applied transport evidence (ADR 0043 section 5, "Slice-1 output evidence"; installment 1c).
//!
//! The callback publishes one Copy record for every transport change it applies: a start, a Stop,
//! a running Locate, a count-in park, a loop change, a cycle wrap, a natural end and a speed change.
//! Each record carries the runtime that published it, a publication id ordered within that runtime,
//! the transport epoch the application produced, and an anchor of the applied progression: at the
//! output frame `output_frame` the transport presents `position`, advancing at
//! `sample_rate * speed / (device_rate * 1000)` session samples per output frame while `playing`,
//! wrapping inside `looped`. The host time of that frame is included when the device clock is valid
//! (the presentation mapping). A command-caused record carries the action sequence of the command
//! that caused it; a wrap, a natural end and a speed change are autonomous and carry none.
//!
//! The ring is preallocated on Main with [`CAPACITY`] records per runtime. Publishing never blocks,
//! allocates or locks: a full ring drops the record and sets a sticky loss indication, which stays
//! set for this runtime; publication ids keep advancing, so a dropped record also leaves a gap. A
//! discontinuity is therefore never lost silently.
//!
//! Before ADR 0043's activation nothing in production installs a publisher, so the callback
//! publishes nothing (both effective sync accessors are forced Off). Every record of a command is
//! published before the command's receipt, so a consumer that drains this ring after reading a
//! receipt has that command's evidence.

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

/// The callback's end. Every operation is bounded and allocation free.
pub struct Publisher {
    queue: rtrb::Producer<AppliedEvent>,
    loss: Arc<Loss>,
    runtime: u64,
    next: u64,
    plan: PlanGeneration,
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
    (Publisher { queue, loss: Arc::clone(&loss), runtime, next: 0, plan: PlanGeneration::default() }, Consumer { queue: receive, loss, runtime })
}

impl Publisher {
    /// The active plan generation the next records carry.
    pub(super) fn set_plan(&mut self, plan: PlanGeneration) {
        self.plan = plan;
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
        };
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
}

#[cfg(test)]
#[path = "applied_tests.rs"]
mod tests;
