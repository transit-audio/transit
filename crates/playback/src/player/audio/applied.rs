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
//! tempo edit, a new A, the new plan's A becoming measured, or the presentation mapping becoming
//! valid or invalid) is published as a [`AppliedKind::Basis`] record, so a sender never keeps
//! scheduling against a stale basis.
//!
//! Running spans (ADR 0043 section 5, slice 2: "applied transport spans to output worker"): the
//! presentation mapping is the fitted device clock map, whose host time per output frame differs
//! from the nominal `1 / device_rate` by the device's rate error, and whose fit moves over time.
//! Each record carries the map's host time per frame at its anchor ([`AppliedEvent::frame_fs`]),
//! and while playing with a valid mapping the callback republishes the progression as a
//! [`AppliedKind::Span`] record whenever [`AppliedEvent::span_frames`] output frames have gone by
//! since its last record (checked at every block boundary, so consecutive records are at most that
//! plus one block apart). A sender maps every crossing through the newest span of its progression,
//! so a clock deadline follows the device clock, not host time, over any length of playback. Spans
//! go to the sender lanes only ([`fan_out`]): the ledger has no use for them, and a host that
//! drains its lane slowly must not lose evidence to them. Their publication ids come from the same
//! counter, so the ledger sees those ids skipped (it orders records and never reads a gap as loss).
//!
//! Stopped clock observations (installment 2b: "Stopped idle generation requires clock observations,
//! not transport render spans"): while stopped with a valid presentation mapping, the callback
//! publishes a span with `playing` false at its first such block boundary in the runtime and then
//! whenever [`AppliedEvent::span_frames`] output frames went by since its last record. It describes
//! no transport change: a sender takes only its device clock map (output frame, host time, time per
//! frame), to anchor the idle clock in device frames.
//!
//! Settlement (installment 1d, review finding 4): A is measured by rendering, so from a plan's
//! adoption until a block rendered under it (and before a runtime's first render) the value at hand
//! describes an earlier plan or nothing. Records published in that window name the adopted plan
//! but are marked unsettled ([`AppliedEvent::settled`]); a sender derives no audible deadline from
//! them and holds everything but Stops until a settled record arrives, which follows at the next
//! block boundary.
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
//! Fan-out ([`fan_out`], installment 1d): one ring cannot feed two consumers, so the publisher
//! pushes every record into one ring per consumer (the host's ledger intake and the output worker's
//! sender), each preallocated with [`CAPACITY`] records and its own sticky loss and dropped count.
//! There is no forwarding hop: each consumer sees the same publication ids, and a record dropped
//! from one lane is counted in that lane's loss only and leaves a gap in that lane only. A record
//! that could not be formed and a runtime fault are counted in every lane.
//!
//! Every runtime opened in production installs a publisher fanning out to the host's ledger lane and
//! the output worker's sender lane (installment 1d): the records are observational until the record's
//! activation (no output sends while every effective sync output is forced Off).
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

/// Running spans per second of output frames: a span is due once `device_rate / SPANS_PER_SECOND`
/// output frames went by since the last record (100 ms; at most ten records a second, so a sender
/// lane fills only after more than three minutes without a drain).
pub const SPANS_PER_SECOND: u32 = 10;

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
    /// While playing, the callback adopted a plan with another tempo map and re-anchored the
    /// transport at its boundary (ADR 0066 rule 1.7), in place of the Basis record that adoption
    /// publishes otherwise: the musical position is continuous at this frame, the session sample is
    /// not. It names the new plan; the anchor is the re-anchored position.
    Tempo,
    /// While playing, the scheduling basis changed with no transport change: the plan generation,
    /// Main's delay compensation A, or whether the presentation mapping is valid.
    Basis,
    /// While playing with a valid presentation mapping, the same progression republished with the
    /// device clock map as it is fitted now (nothing else changed): see the module documentation.
    /// While stopped (`playing` false), a device clock observation for the idle clock. Sender lanes
    /// only.
    Span,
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
    /// The fitted device clock map's host time per output frame at `output_frame`, in femtoseconds
    /// (10^-15 s), with `host_ns`; 0 when unknown (no presentation mapping, or a publisher that does
    /// not report it), when a sender takes the nominal `1 / device_rate`.
    pub frame_fs: u64,
    /// The publisher republishes the progression as a [`AppliedKind::Span`] at least every this
    /// many output frames (plus one block) while playing with a valid mapping; 0: it publishes no
    /// spans.
    pub span_frames: u32,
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
    /// `compensation` was measured under `plan`: a block rendered under that plan. False from a
    /// plan's adoption until its first rendered block (and before a runtime's first render), when
    /// the value at hand still describes an earlier plan, or nothing: such a record states the
    /// adopted plan truthfully but no audible deadline may be derived from it.
    pub settled: bool,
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
    pub frame_fs: u64,
    pub span_frames: u32,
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

/// The basis a record carried: plan generation, compensation, whether that compensation was
/// measured under the plan, and whether it was presented.
type Basis = (PlanGeneration, u64, bool, bool);

impl Loss {
    fn lose(&self) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
        self.lost.store(true, Ordering::Release);
    }
}

/// One consumer's ring, as the publisher holds it.
struct Lane {
    queue: rtrb::Producer<AppliedEvent>,
    loss: Arc<Loss>,
    /// It takes running spans (a sender's lane).
    spans: bool,
}

/// The callback's end. Every operation is bounded and allocation free.
pub struct Publisher {
    /// One ring per consumer, allocated on Main.
    lanes: Vec<Lane>,
    runtime: u64,
    next: u64,
    plan: PlanGeneration,
    compensation: u64,
    /// `compensation` was measured under `plan`.
    settled: bool,
    /// The basis of the last record published (`None` before the first).
    published: Option<Basis>,
    /// A runtime fault was already converted into the loss.
    fault_marked: bool,
    /// The plan generation the last render ran under (`None` before the first render): Main's
    /// delay compensation is measured by rendering, so a newly adopted plan's A is known only once
    /// a block rendered under it.
    rendered: Option<PlanGeneration>,
    /// The output frame of the last record published (`None` before the first).
    last_frame: Option<u64>,
}

/// Main's end.
pub struct Consumer {
    queue: rtrb::Consumer<AppliedEvent>,
    loss: Arc<Loss>,
    runtime: u64,
}

fn lane(runtime: u64, spans: bool) -> (Lane, Consumer) {
    let (queue, receive) = rtrb::RingBuffer::new(CAPACITY);
    let loss = Arc::new(Loss::default());
    (Lane { queue, loss: Arc::clone(&loss), spans }, Consumer { queue: receive, loss, runtime })
}

fn publisher(runtime: u64, lanes: Vec<Lane>) -> Publisher {
    Publisher {
        lanes,
        runtime,
        next: 0,
        plan: PlanGeneration::default(),
        compensation: 0,
        settled: false,
        published: None,
        fault_marked: false,
        rendered: None,
        last_frame: None,
    }
}

/// A preallocated ring for the runtime `runtime`, on Main (it takes running spans).
#[must_use]
pub fn channel(runtime: u64) -> (Publisher, Consumer) {
    let (only, consumer) = lane(runtime, true);
    (publisher(runtime, vec![only]), consumer)
}

/// The two consumers' rings of one runtime ([`fan_out`]).
pub struct Lanes {
    /// The host's: application evidence for the ledger.
    pub ledger: Consumer,
    /// The output worker's: the transport sender.
    pub sender: Consumer,
}

/// A publisher for the runtime `runtime` feeding two independent preallocated rings, on Main: every
/// record goes to both (a running span to the sender's only), and each ring keeps its own sticky
/// loss and dropped count.
#[must_use]
pub fn fan_out(runtime: u64) -> (Publisher, Lanes) {
    let (ledger_lane, ledger) = lane(runtime, false);
    let (sender_lane, sender) = lane(runtime, true);
    (publisher(runtime, vec![ledger_lane, sender_lane]), Lanes { ledger, sender })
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
        self.loss.lose();
    }
}

impl Publisher {
    /// The active plan generation and Main's delay compensation (as last measured) the next records
    /// carry. The callback calls it at every point a plan can be adopted (after each plan service)
    /// and at every block boundary, so a record always names the plan actually active when it was
    /// applied. A plan adopted but not yet rendered has no measured compensation of its own (the
    /// measurement still describes the previous plan, or nothing before a runtime's first render):
    /// its records are unsettled ([`AppliedEvent::settled`] false) until a block rendered under it
    /// ([`Self::rendered`]); the next boundary then settles it, in one Basis record while playing.
    pub(super) fn set_basis(&mut self, plan: PlanGeneration, compensation: u64) {
        self.plan = plan;
        self.compensation = compensation;
        self.settled = self.rendered == Some(plan);
    }

    /// A block rendered under the plan `plan`, measuring `compensation`: the compensation measured
    /// from now on is its own, and the records that follow are settled.
    pub(super) fn rendered(&mut self, plan: PlanGeneration, compensation: u64) {
        self.rendered = Some(plan);
        self.set_basis(plan, compensation);
    }

    /// Whether the basis now (with `presented` saying whether the presentation mapping is valid)
    /// differs from the one the last record carried.
    pub(super) fn basis_changed(&self, presented: bool) -> bool {
        self.published != Some((self.plan, self.compensation, self.settled, presented))
    }

    /// A running span is due at output frame `next`: `span_frames` (nonzero) output frames went by
    /// since the last record published.
    pub(super) fn span_due(&self, next: u64, span_frames: u32) -> bool {
        span_frames > 0 && self.last_frame.is_some_and(|last| next >= last.saturating_add(u64::from(span_frames)))
    }

    /// A stopped clock observation is due at output frame `next`: none was published yet in this
    /// runtime, or `span_frames` (nonzero) output frames went by since the last record.
    pub(super) fn observation_due(&self, next: u64, span_frames: u32) -> bool {
        span_frames > 0 && self.last_frame.is_none_or(|last| next >= last.saturating_add(u64::from(span_frames)))
    }

    /// The runtime faulted: convert it into the sticky loss, once.
    pub(super) fn runtime_fault(&mut self) {
        if !self.fault_marked {
            self.fault_marked = true;
            self.lost();
        }
    }

    /// Publish one record into every lane (a running span into the sender lanes only); a full lane
    /// drops it and sets that lane's sticky loss.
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
            frame_fs: draft.frame_fs,
            span_frames: draft.span_frames,
            sample_rate: draft.sample_rate,
            device_rate: draft.device_rate,
            speed: draft.speed,
            looped: draft.looped,
            plan: self.plan,
            compensation: self.compensation,
            settled: self.settled,
        };
        self.published = Some((self.plan, self.compensation, self.settled, draft.host_ns.is_some()));
        self.last_frame = Some(draft.output_frame);
        let span = draft.kind == AppliedKind::Span;
        for lane in self.lanes.iter_mut().filter(|lane| lane.spans || !span) {
            if lane.queue.push(event).is_err() {
                lane.loss.lose();
            }
        }
    }

    /// A change was applied but its record could not be formed: the loss is sticky in every lane,
    /// as on overflow.
    pub(super) fn lost(&mut self) {
        for lane in &self.lanes {
            lane.loss.lose();
        }
    }
}

#[cfg(test)]
impl Publisher {
    /// Tests outside the callback: publish a record presenting `position` at output frame `frame`
    /// and host time `host_ns`, at 48 kHz, unit speed, no loop, no cause, of a settled basis.
    pub(crate) fn publish_test(&mut self, kind: AppliedKind, position: i64, playing: bool, frame: u64, host_ns: u64) {
        self.settle_test();
        let position = Position { sample: position, fraction: 0, denominator: 1 };
        let draft = Draft {
            action: None,
            kind,
            epoch: frame,
            position,
            playing,
            output_frame: frame,
            host_ns: Some(host_ns),
            frame_fs: 0,
            span_frames: 0,
            sample_rate: 48_000,
            device_rate: 48_000,
            speed: 1000,
            looped: None,
        };
        self.publish(draft);
    }

    /// Tests outside the callback: the runtime faulted.
    pub(crate) fn fault_test(&mut self) {
        self.runtime_fault();
    }

    /// Tests outside the callback: the following records name the plan `plan`.
    pub(crate) fn set_plan_test(&mut self, plan: PlanGeneration) {
        self.plan = plan;
    }

    /// Tests outside the callback: a block rendered under the current plan, so the following
    /// records are settled (as a callback's would be after its first render).
    pub(crate) fn settle_test(&mut self) {
        self.rendered = Some(self.plan);
        self.settled = true;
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

#[cfg(test)]
#[path = "applied_fanout_tests.rs"]
mod fanout_tests;

#[cfg(test)]
#[path = "applied_settle_tests.rs"]
mod settle_tests;

#[cfg(test)]
#[path = "applied_sender_tests.rs"]
mod sender_tests;

#[cfg(test)]
#[path = "applied_hold_tests.rs"]
mod hold_tests;

#[cfg(test)]
#[path = "applied_render_tests.rs"]
mod render_tests;

#[cfg(test)]
#[path = "applied_span_tests.rs"]
mod span_tests;

#[cfg(test)]
#[path = "applied_loop_trace_tests.rs"]
mod loop_trace_tests;

#[cfg(test)]
#[path = "applied_click_matrix_tests.rs"]
mod click_matrix_tests;

#[cfg(test)]
#[path = "applied_transport_seen_tests.rs"]
mod transport_seen_tests;

#[cfg(test)]
#[path = "applied_804_tests.rs"]
mod tests_804;

#[cfg(test)]
#[path = "applied_804_wrap_tests.rs"]
mod tests_804_wrap;

#[cfg(test)]
#[path = "applied_804_ports_tests.rs"]
mod tests_804_ports;

#[cfg(test)]
#[path = "applied_pattern_trace_tests.rs"]
mod pattern_trace_tests;

#[cfg(test)]
#[path = "applied_pattern_bar_tests.rs"]
mod pattern_bar_tests;

#[cfg(test)]
#[path = "applied_observation_tests.rs"]
mod observation_tests;

#[cfg(test)]
#[path = "applied_idle_start_tests.rs"]
mod idle_start_tests;

#[cfg(test)]
#[path = "applied_tempo_clock_tests.rs"]
mod tempo_clock_tests;

#[cfg(test)]
#[path = "applied_click_clock_tests.rs"]
mod click_clock_tests;
