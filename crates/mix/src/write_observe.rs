//! Observation for confirmed writes across every path (#614 design, sections a.6, a.8, d.3 and e;
//! commit 3 of its plan). What each edge, line and strip of a path EXECUTED, recorded by the render
//! itself into storage made with the strip on the control thread, so a later take of the strip's
//! heard observation (`observe_raw`) cannot erase it. Nothing here changes a sample, and nothing
//! reads it to decide anything yet: the pivot (commit 4) will.
//!
//! - **Edge term** ([`EdgeObs`]): the [`Read`] `EdgeTap::step` returned, captured inside the step
//!   before the final crossfade block resets the tap, with the step before it.
//! - **Line term** ([`LineObs`]): each line's own `live`, `fresh` and `gap` as its write left them.
//! - **Participation**: `routed_at` ([`RouteObs`]) and `processed_at` ([`ProcObs`]), the sub-block
//!   each last ran in; a strip skipped by recovery, the pool or the tail rule keeps stale stamps.
//! - **Processing term** ([`ProcObs::epoch`]): a continuity epoch that advances when any processing
//!   term differs from the block before (an instance, a counted latency, a hardware insert's
//!   identity or count, a key-alignment line not at its delay); totals are never compared. A first
//!   observation is not a change.
//! - **Witness** ([`EdgeLog`]): each send's OWN factor (level times send gate, never the strip
//!   factor) at sample precision: its closed spans, the spans it was not observed, `observed_to` and
//!   `valid_from`.
//! - **Executed samples** ([`RouteObs::executed`]): the samples of sub-blocks in which the strip both
//!   processed and routed, the count the drainage pin (design e, revision 5) needs.
//!
//! The aggregated `StripHeard.changed` and `gap` (ADR 0072) are neither read nor written here.

// Read by the tests until the pivot reads it (commit 4).
#![cfg_attr(not(test), allow(dead_code))]

use crate::delay_line::{DelayLine, Read, XFADE};
use transit_model::{INSERT_SLOTS, SEND_SLOTS};

/// Closed or unobserved spans an edge log keeps (provisional, design g: fixed by measurement).
pub(crate) const SPANS: usize = 32;

/// One edge's last executed read (design a.6, the edge term).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct EdgeObs {
    /// The sub-block it last stepped in (0: never).
    pub(crate) sub: u64,
    /// What that step returned.
    pub(crate) read: Read,
    /// The step before it: its sub-block and the delay it read (`to`).
    pub(crate) before: Option<(u64, usize)>,
}

impl EdgeObs {
    pub(crate) fn note(&mut self, sub: u64, read: Read) {
        self.before = (self.sub != 0).then_some((self.sub, self.read.to));
        self.sub = sub;
        self.read = read;
    }

    /// A plain read at the delay asked for: `(d, d, XFADE)`, unclamped.
    pub(crate) fn plain(&self) -> bool {
        let r = self.read;
        r.from == r.to && r.done >= XFADE && r.to == r.want && !r.clamped
    }

    /// Steady in sub-block `sub` (design a.6): it stepped in `sub`, a plain read at the delay the step
    /// in the sub-block before read, with no first step, resume, restart or line switch.
    pub(crate) fn steady(&self, sub: u64) -> bool {
        let r = self.read;
        self.sub == sub && self.plain() && !(r.first || r.resumed || r.restarted || r.switched) && self.before == Some((sub.wrapping_sub(1), r.to))
    }
}

/// One line's own term as its last write left it (design a.6, the line term).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct LineObs {
    /// The sub-block the routing last observed it in (0: never).
    pub(crate) sub: u64,
    pub(crate) live: bool,
    /// It started this sub-block from silence (it was idle).
    pub(crate) fresh: bool,
    /// It resumed this sub-block after sub-blocks in which it was neither written nor idled.
    pub(crate) gap: bool,
}

impl LineObs {
    fn note(&mut self, line: &DelayLine, sub: u64) {
        let wrote = line.live && line.sub == sub;
        *self = LineObs { sub, live: line.live, fresh: wrote && line.fresh, gap: wrote && line.gap };
    }
}

/// One span of an edge log, in render ordinals `[from, to)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) from: i64,
    pub(crate) to: i64,
    /// Not observed (the send was not evaluated: its strip skipped, its target or delay missing);
    /// else the send's own factor was exactly 0 throughout.
    pub(crate) absent: bool,
}

/// What an edge log says of one render ordinal (design a.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Seen {
    Open,
    Closed,
    /// Not observed yet.
    Pending,
    /// Not known: before the log's validity, or in a span it was not observed.
    Unknown,
}

/// A send's witness log (design d.3): its own factor's closed spans at sample precision.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EdgeLog {
    /// The send's exact destination and line the log observes (`None`: never started).
    key: Option<(bool, u64, bool)>,
    spans: [Span; SPANS],
    first: usize,
    n: usize,
    /// A closed run in progress since this ordinal.
    closed_from: Option<i64>,
    pub(crate) observed_to: i64,
    pub(crate) valid_from: i64,
    /// Capacity events: spans dropped for room (each raised `valid_from` past it).
    pub(crate) evicted: u32,
}

impl Default for EdgeLog {
    fn default() -> Self {
        EdgeLog { key: None, spans: [Span::default(); SPANS], first: 0, n: 0, closed_from: None, observed_to: 0, valid_from: 0, evicted: 0 }
    }
}

impl EdgeLog {
    /// Begins a block at render ordinal `at` for a send to `key` (a hardware sink or a bus id, and
    /// whether it reads the pre-fader line). A new destination starts the log again; a hole since
    /// the last observation is an unobserved span.
    pub(crate) fn begin(&mut self, key: (bool, u64, bool), at: i64) {
        if self.key != Some(key) || at < self.observed_to {
            *self = EdgeLog { key: Some(key), observed_to: at, valid_from: at, evicted: self.evicted, ..EdgeLog::default() };
        } else if at > self.observed_to {
            let from = self.observed_to;
            self.end_run(from);
            self.push(Span { from, to: at, absent: true });
            self.observed_to = at;
        }
    }

    /// The next `n` samples, the send's own factor closed (exactly 0) or open throughout.
    pub(crate) fn run(&mut self, n: usize, closed: bool) {
        let at = self.observed_to;
        if closed {
            self.closed_from.get_or_insert(at);
        } else {
            self.end_run(at);
        }
        self.observed_to = at.saturating_add(i64::try_from(n).unwrap_or(i64::MAX));
    }

    fn end_run(&mut self, at: i64) {
        if let Some(from) = self.closed_from.take()
            && from < at
        {
            self.push(Span { from, to: at, absent: false });
        }
    }

    fn push(&mut self, s: Span) {
        if self.n == SPANS {
            let old = self.spans[self.first];
            self.first = (self.first + 1) % SPANS;
            self.n -= 1;
            self.valid_from = self.valid_from.max(old.to);
            self.evicted = self.evicted.saturating_add(1);
        }
        self.spans[(self.first + self.n) % SPANS] = s;
        self.n += 1;
    }

    /// The send's own factor at render ordinal `t`.
    pub(crate) fn at(&self, t: i64) -> Seen {
        if self.key.is_none() || t < self.valid_from {
            return Seen::Unknown;
        }
        if t >= self.observed_to {
            return Seen::Pending;
        }
        if self.closed_from.is_some_and(|f| t >= f) {
            return Seen::Closed;
        }
        for k in 0..self.n {
            let s = self.spans[(self.first + k) % SPANS];
            if s.from <= t && t < s.to {
                return if s.absent { Seen::Unknown } else { Seen::Closed };
            }
        }
        Seen::Open
    }
}

/// What the routing of a strip observed (stays in the strip table with the routing state).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RouteObs {
    /// The sub-block it was last routed in (0: never) and that sub-block's first render ordinal.
    pub(crate) routed_at: u64,
    pub(crate) routed_ord: i64,
    /// Samples of the sub-blocks in which it processed and routed (design e, revision 5).
    pub(crate) executed: u64,
    /// Edge 0 the output, 1 + i send i.
    pub(crate) edges: [EdgeObs; SEND_SLOTS + 1],
    /// The post-fader line and the pre-fader line.
    pub(crate) lines: [LineObs; 2],
    /// Send i's witness.
    pub(crate) logs: [EdgeLog; SEND_SLOTS],
}

/// One processing term of a strip (design a.6): what an insert slot (or the instrument head) is
/// and what it counted. Compared exactly, block to block.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SlotTerm {
    pub(crate) kind: SlotKind,
    /// The processing instance (a plug-in slot's generation; a hardware insert's sink).
    pub(crate) instance: u64,
    /// A hardware insert's measured figures (plain, aligned).
    pub(crate) measured: [u32; 2],
    /// The latency the strip's sum counted for it (`None`: never counted).
    pub(crate) latency: Option<usize>,
    /// The delay asked of the key-alignment line before it.
    pub(crate) key_want: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum SlotKind {
    #[default]
    Empty,
    /// Not processed: inactive or bypassed.
    Dry,
    Running,
    /// Failed at run time (its output contained).
    Failed,
    Hardware,
}

/// What the processing of a strip observed (moves with the strip's processing).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ProcObs {
    /// The sub-block it last processed in (0: never) and that sub-block's first render ordinal.
    pub(crate) processed_at: u64,
    pub(crate) processed_ord: i64,
    /// The continuity epoch: advances at each block whose processing terms differ from the block
    /// before, or in which a key-alignment line is not reading plainly at its delay.
    pub(crate) epoch: u64,
    /// The instrument head (index 0) and the inserts (1 + slot), as last observed.
    pub(crate) terms: [SlotTerm; INSERT_SLOTS + 1],
    /// Each insert's key-alignment line as it last executed (`None`: it did not step).
    pub(crate) keys: [Option<Read>; INSERT_SLOTS],
}

/// The bytes the observation adds to each strip (charged with it, `compile::strip_bytes`).
pub(crate) const BYTES: usize = size_of::<RouteObs>() + size_of::<ProcObs>();

/// Records the processing of `strip` (track `t`) in sub-block `sub` at render ordinal `ordinal`:
/// its stamp, its terms and its epoch. Allocation-free; one pass over the insert slots.
pub(crate) fn processed(t: &transit_model::Track, strip: &mut crate::Strip, sub: u64, ordinal: i64) {
    let mut terms = [SlotTerm::default(); INSERT_SLOTS + 1];
    let mut keys = [None; INSERT_SLOTS];
    if let Some(head) = &strip.instrument {
        terms[0] = SlotTerm { kind: SlotKind::Running, instance: head.generation.0, measured: [0; 2], latency: Some(strip.head), key_want: 0 };
    }
    for (i, ins) in t.mixer.inserts.iter().enumerate().take(INSERT_SLOTS) {
        let Some(ins) = ins else { continue };
        let term = &mut terms[i + 1];
        if ins.hardware.is_some() {
            if let Some(h) = strip.hw.iter().find(|h| usize::from(h.spec.slot) == i) {
                let (sink, measured, latency) = h.term();
                *term = SlotTerm { kind: SlotKind::Hardware, instance: sink, measured, latency, key_want: 0 };
            }
            continue;
        }
        let Some(Some(slot)) = strip.plugins.get(i) else { continue };
        let dry = !ins.active || ins.bypass || strip.mode_bypass.get(i).copied().unwrap_or(false);
        let kind = if slot.failed {
            SlotKind::Failed
        } else if dry {
            SlotKind::Dry
        } else {
            SlotKind::Running
        };
        let key = strip.key_in.iter().find(|k| usize::from(k.slot) == i);
        *term = SlotTerm { kind, instance: slot.generation.0, measured: [0; 2], latency: slot.counted.last(), key_want: key.map_or(0, |k| k.want) };
        keys[i] = key.filter(|k| k.ran).and_then(|k| k.line.executed());
    }
    let obs = &mut *strip.obs_proc;
    // A key-alignment line reading anything but its delay plainly (crossfading, waiting for history,
    // clamped, restarted) is movement whatever the totals say (strip.rs counts the requested delay).
    let key_moving = keys.iter().zip(terms.iter().skip(1)).any(|(k, term)| {
        k.is_some_and(|r| !(r.from == r.to && r.done >= XFADE && r.to == term.key_want && !r.clamped && !r.resumed && !r.restarted))
    });
    if obs.processed_at != 0 && (obs.terms != terms || key_moving) {
        obs.epoch = obs.epoch.wrapping_add(1);
    }
    obs.terms = terms;
    obs.keys = keys;
    obs.processed_at = sub;
    obs.processed_ord = ordinal;
}

/// Records the lines' terms and the routing stamp of a strip routed in sub-block `sub` (first render
/// ordinal `ordinal`, `frames` long), after its lines were written or idled.
pub(crate) fn routed(obs: &mut RouteObs, proc_at: u64, lines: [&DelayLine; 2], sub: u64, ordinal: i64, frames: usize) {
    for (o, l) in obs.lines.iter_mut().zip(lines) {
        o.note(l, sub);
    }
    obs.routed_at = sub;
    obs.routed_ord = ordinal;
    if proc_at == sub {
        obs.executed = obs.executed.saturating_add(frames as u64);
    }
}

/// A send's exact destination for its log: a resolved hardware sink or a bus, and its line.
pub(crate) fn send_key(target: &transit_model::Route, sink: Option<usize>, pre: bool) -> (bool, u64, bool) {
    match target {
        transit_model::Route::Bus(b) => (false, b.0, pre),
        _ => (true, sink.map_or(u64::MAX, |k| k as u64), pre),
    }
}
