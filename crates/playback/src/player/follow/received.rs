//! Received-pulse following: the pure unit of event F0 (coordination
//! `design-733-received-pulse-following.md` revision 2, cited D; the plan's event F0). It is built
//! beside the reconstruction core and reads nothing of it: no ledger, no feasibility search, no
//! grouping, no fit or lock of `estimator.rs`.
//!
//! What it keeps, from explicit inputs in arrival (`seq`) order:
//!
//! - the **received-pulse reference** (D (a) 1, B1): one tick per running Clock received, plus
//!   exactly accounted local omissions, from its established origin. The first running Clock after
//!   an origin is offset zero; after `n` running Clocks a Stop retains offset `n`.
//! - the **retained source position**: transit's next reference position for Continue.
//! - the **running anchor**: whether a usable running reference exists (its identity changes at each
//!   origin), for a later join.
//! - the descriptive **mark** "resumed after a discontinuity" (B4) on every position it keeps.
//! - the **tempo estimate** (D (e)) and the held period.
//!
//! It does NOT keep the rendered position (what transit actually plays; the consumer's, with the
//! correction, a local Locate and Freewheel), and nothing here states the master's position: every
//! position is transit's own count of what it received, from an instruction it received.
//!
//! Layering: the unit is the observation of the source's transport (ADR 0043 item 5.8's separate
//! observation of running transport). Whether an instruction is applicable to transit's own phase
//! (the selected-source matrix: NoEffect while recording, the take-safe Resume, Rendering refusals)
//! is decided by the consumer; a consumer that ignores an instruction keeps its own position's
//! provenance and never takes the reference's cleared mark for it.
//!
//! Bounded work: every input does constant work (the only loop runs over the fixed window of
//! [`WINDOW_POINTS`] points). No allocation after construction. No input panics.
//!
//! Position exhaustion: a reference whose next tick (origin plus running Clocks) would not fit in
//! a `u64` is never published or retained as a saturated tick. The count that would exceed the
//! representation is a known discontinuity of unknown size (D (b): "an omission count past its
//! representation"): the anchor ends, every kept position is marked, and the reference is
//! withdrawn (no tick is published while the source runs on; a Stop retains nothing new) until an
//! instruction establishes a new origin.
//!
//! Receipt expiry (gap 3; B5, Q2): freshness is host time since the newest callback-entry receipt,
//! evaluated on [`Input::Poll`] and on each Clock, never from an event stamp. Expiry while the
//! source runs opens a stall: the reference and any pending running Song Position are kept, the
//! anchor is held aside (unusable). The first Clock after it is classified: a qualifying return
//! restores the same anchor unmarked; any other is a known break (anchor ended, marked). A stopped
//! or pending source never expires (both silent and clocking masters are ordinary).

/// The tempo window length in Clock intervals. PROVISIONAL: to be set from the hardware session
/// (D (e) and (i), plan event F3).
pub const WINDOW_INTERVALS: usize = 12;
/// The window's points: the newest Clocks with a usable stamp.
pub const WINDOW_POINTS: usize = WINDOW_INTERVALS + 1;
/// MIDI Clock: ticks per quarter note.
pub const TICKS_PER_QUARTER: u64 = 24;
/// Song Position counts sixteenths: ticks per sixteenth.
pub const TICKS_PER_SIXTEENTH: u64 = 6;
/// The supported tempo range (item 2.3's range), inclusive at both ends.
pub const MIN_BPM: f64 = 5.0;
pub const MAX_BPM: f64 = 1000.0;
/// The shortest and longest valid Clock period, in nanoseconds per tick (1000 and 5 BPM).
pub const MIN_PERIOD_NS: f64 = 60e9 / (TICKS_PER_QUARTER as f64 * MAX_BPM);
pub const MAX_PERIOD_NS: f64 = 60e9 / (TICKS_PER_QUARTER as f64 * MIN_BPM);
/// Receipt expiry: strictly more than this many expiry periods with no Clock received (one beat;
/// item 1.8 with R5.3). PROVISIONAL: the expiry multiple is set by the hardware session (D (i)).
pub const EXPIRY_TICKS: u64 = 24;
/// The expiry period before this opening has a valid estimate: one tick at 5 BPM, so the cold
/// expiry is [`EXPIRY_TICKS`] of it, one beat at 5 BPM (12 s), the supported slowest Clock
/// interval (B5's last sentence; D (d)3 PROPOSED). PROVISIONAL with the expiry multiple. The
/// provisional (remembered or saved-map) period never enters expiry.
pub const COLD_EXPIRY_PERIOD_NS: f64 = MAX_PERIOD_NS;

/// Whole beats per minute of a period in nanoseconds per tick.
pub fn bpm_of_period(ns_per_tick: f64) -> f64 {
    60e9 / (TICKS_PER_QUARTER as f64 * ns_per_tick)
}

/// A known input discontinuity (D (b), B3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Omission {
    /// Exactly `n` Clocks were offered and not processed, attributable in sequence order to the
    /// interval in which this input arrives (B3: the intake places it there, before the transport
    /// boundary that follows it).
    Known(u32),
    /// Pulses may be missing; how many is unknown (an actual loss report, invalidated identity, an
    /// unrepresentable count, or an omission whose interval cannot be attributed).
    Unknown,
}

/// Whether the caller established that no transport instruction was lost in a discontinuity
/// (the maintainer's Q4 qualification, 2026-12-15 night: "Known-count overflow must also establish
/// that no transport instructions were lost before continuing without a Stop"). The unit never
/// guesses it; the intake states it.
///
/// The evidence (for F4's intake): transport travels on the port's own transport lane
/// (`midi_io` `TransportEnvelope`: FA, FB, FC and F2, in shared `seq` order), separate from the
/// Clock's sync lane. That lane's own loss state is read with `InputHandle::take_transport_loss()`
/// (the sticky `transport_lost` flag, set when an envelope fails to push; while it is set every
/// later envelope is refused), and sequence exhaustion (`InputCounters::exhausted_dropped`)
/// refuses every message. `Intact` may be stated only when neither shows a loss over the interval
/// the omission belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    /// No transport instruction was lost, and the omission is placed in arrival order between the
    /// transport inputs around it (B3).
    Intact,
    /// A Start, Stop, Continue or Song Position may have been lost (a transport-lane loss, or an
    /// omission that cannot be placed relative to the instructions): never a Known count for the
    /// reference, and the safe Stop is requested.
    MaybeLost,
}

/// Why the unit requests the safe Stop (an output: the unit stops nothing itself; the consumer
/// applies section 6's overflow policy: safe Stop, cancellation, take finalized, reported).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafeStop {
    /// A discontinuity in which a transport instruction may have been lost.
    TransportMaybeLost,
}

/// How a receipt stall ended (B5; Q2 as ruled).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StallEnd {
    /// A qualifying return: delayed delivery of a continuous received sequence. The existing
    /// received progression resumes with its anchor (same identity), unmarked; a pending join is
    /// serviced at the first applicable boundary.
    Restored,
    /// Any other return: the known-break rule (the anchor ended, every kept position marked, the
    /// window restarted); the received count goes on.
    Broken,
    /// A Start, Stop or reopen arrived before any Clock returned: the running context the stall
    /// preserved is gone by instruction, not by a return.
    Instruction,
}

/// What one input asks of the consumer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The safe Stop the consumer must apply, with its cause.
    pub safe_stop: Option<SafeStop>,
    /// Receipt expiry began at this input (B5: Freewheel; the stalled-input indication).
    pub expired: bool,
    /// A receipt stall ended at this input, and how.
    pub stall_end: Option<StallEnd>,
}

/// One input, in arrival order. Song Position is in MIDI beats (sixteenths), `p` of `F2 lo hi`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// A Clock (F8): its event stamp (host nanoseconds, from the event clock) and its receipt (host
    /// nanoseconds at callback entry).
    Clock {
        stamp_ns: u64,
        receipt_ns: u64,
    },
    Start,
    Stop,
    Continue,
    SongPosition(u16),
    /// A known input discontinuity, in arrival order, with what the intake established about the
    /// transport lane over it.
    Discontinuity {
        omission: Omission,
        transport: Transport,
    },
    /// A new opening of the source. `provisional_ns_per_tick` is item 1.4's provisional period (the
    /// identified device's remembered tempo, else the saved map's tempo), used only while no
    /// estimate of this opening exists.
    Reopen {
        provisional_ns_per_tick: Option<u64>,
    },
    /// A freshness evaluation with no Clock (D (d)3: every worker poll and the callback, against a
    /// current host-time readout on the receipts' clock): expiry fires without a further Clock.
    Poll {
        now_receipt_ns: u64,
    },
}

/// A receipt stall: expiry fired while the source runs. The ordered running context (reference,
/// a pending running Song Position) is kept; the anchor is held aside, unusable, until the return
/// is classified (B5).
#[derive(Clone, Copy, Debug)]
struct Stall {
    /// The anchor identity before the stall (restored on a qualifying return).
    anchor: Option<u64>,
    /// The expiry limit latched at the stall (nanoseconds), also the event-time tolerance across it.
    limit_ns: u64,
    /// The newest usable event stamp before the stall.
    stamp_ns: Option<u64>,
    /// An omission, an Unknown or a possible transport loss arrived during the stall.
    interrupted: bool,
}

/// What a position counts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// Ticks from the source's song zero, as an instruction (Start, Song Position) established it.
    Source,
    /// Ticks after transit's own retained position (Q1: a Continue on a newly opened source with no
    /// retained source position). Claimed as "Position resumed from transit".
    Transit,
}

/// A position transit keeps: ticks from its base, and the descriptive mark (B4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub base: Base,
    pub tick: u64,
    /// "Resumed after a discontinuity": a known discontinuity of unknown size occurred after the
    /// instruction this position counts from. Descriptive only: it changes what transit says,
    /// never what the musician can do.
    pub marked: bool,
}

/// The received-pulse reference while the source runs: its origin and the running Clocks counted
/// from it (known omissions included).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reference {
    pub origin: Position,
    /// Running Clocks counted since the origin, known omissions included (at least one).
    pub clocks: u64,
}

impl Reference {
    /// The tick of the newest running Clock (the first Clock after the origin is offset zero).
    /// The unit keeps `origin.tick + clocks` representable (position exhaustion withdraws the
    /// reference first), so this never saturates on a published reference.
    pub fn newest(&self) -> u64 {
        self.origin.tick.saturating_add(self.clocks.saturating_sub(1))
    }

    /// The tick the next running Clock will carry, which a Stop retains (offset `n` after `n`).
    /// Representable on every published reference (see [`Reference::newest`]).
    pub fn next(&self) -> u64 {
        self.origin.tick.saturating_add(self.clocks)
    }
}

/// The source's transport as observed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observed {
    Stopped,
    /// A Start was received; its origin is taken at its first sequence-later Clock.
    StartPending,
    /// A Continue was received while stopped; it resumes at its first sequence-later Clock.
    ContinuePending,
    Running,
}

/// Which instruction a pending origin waits to begin (gap 1: a Start's target and a Song Position's
/// address can both be source tick 0; the consumer must not confuse them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingKind {
    /// An admitted Start: the origin is the Start's target, taken at its first sequence-later Clock.
    /// A Song Position before that Clock never moves it (build condition 1).
    Start,
    /// A Continue while stopped: the retained source position (or transit's own, Q1).
    Continue,
    /// A Song Position while running: the anchor is replaced at its Clock (a tracked Locate).
    Locate,
}

/// An origin waiting for its first Clock: a Start's or a Continue's target (while stopped), or a
/// Song Position's address while running (the anchor is replaced at that Clock).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pending {
    pub kind: PendingKind,
    pub origin: Position,
}

/// Where the running reference is in time (Round 11 of the F1 note: the read a renderer lacks):
/// the newest running Clock that carried a stamp is at `tick` (the reference's own count) and
/// arrived at `stamp_ns`. With a period `p` the reference is at `tick + (t - stamp_ns) / p` at host
/// time `t`. Known omissions after that Clock move the reference on without moving this point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Phase {
    pub tick: u64,
    pub stamp_ns: u64,
}

/// One consistent read of what the unit keeps, for a consumer to publish (gap 1): the observed
/// transport; the running reference with its anchor (what a join uses: the anchor is `None` while
/// none is usable, during a receipt stall included); the pending origin with its kind; and the
/// retained source position (where a Continue resumes), each with its own mark. The rendered
/// position and where playback actually stopped (parked) are the consumer's and are not here.
///
/// The renderer's read (clock follow slice 1): `phase`, the newest stamped running Clock while a
/// reference exists, and `period_ns`, the period a consumer uses (the estimate, else the held
/// period): "running at tick n with period p, as of time t".
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub observed: Observed,
    pub reference: Option<Reference>,
    pub anchor: Option<u64>,
    pub pending: Option<Pending>,
    pub retained: Option<Position>,
    pub stalled: bool,
    pub phase: Option<Phase>,
    pub period_ns: Option<f64>,
}

/// One window point: the Clock's ordinal (received Clocks plus known omissions), its stamp, and its
/// segment (a Stop or Continue between two Clocks begins a new segment, so the interval across it
/// is never a tempo observation: B6, "Do not interpret an interrupted stopped interval as a tempo
/// observation").
#[derive(Clone, Copy, Debug, Default)]
struct Point {
    ordinal: u64,
    stamp: u64,
    segment: u32,
}

/// Step detection (clock follow slice 5; the coordinator's ruling (C) of 2026-12-17: a step of the
/// master's tempo is adopted within two or three Clock intervals, while jitter at a steady tempo
/// never is). A new Clock's residual is its stamp minus the window's line extrapolated to its
/// ordinal. A step makes the residuals grow by the step every interval; arrival jitter does not
/// accumulate. Two consecutive residuals beyond the threshold on the same side (the second against
/// the line without the first) adopt a step: the window restarts from the point before the first.
/// One residual earlier than [`STEP_EARLY_FRACTION`] of a period adopts at once: lateness can be a
/// delivery hiccup, an early arrival that large cannot.
///
/// The threshold, the larger of a fraction of the period and a floor: the floor is set from the
/// rig's arrival spread (rig run 2, the Digitakt at 180 BPM: phase error from -0.7 to +2.9 ms; the
/// residual of the wide tail against a line through it reaches about 2.5 ms).
pub const STEP_FRACTION: f64 = 0.25;
pub const STEP_FLOOR_NS: f64 = 3_000_000.0;
pub const STEP_EARLY_FRACTION: f64 = 0.5;
/// Points the newest segment needs before a residual is judged.
const STEP_MIN_POINTS: usize = 4;

/// The tempo window: the newest [`WINDOW_POINTS`] points, oldest first.
#[derive(Clone, Copy, Debug)]
struct Window {
    points: [Point; WINDOW_POINTS],
    len: usize,
    segment: u32,
    /// A Stop or Continue arrived since the newest point.
    broken: bool,
    /// A point whose residual was beyond the threshold, held out of the fit until the next Clock
    /// confirms a step or clears it; `true`: late.
    suspect: Option<(Point, bool)>,
}

impl Window {
    const fn new() -> Self {
        Self { points: [Point { ordinal: 0, stamp: 0, segment: 0 }; WINDOW_POINTS], len: 0, segment: 0, broken: false, suspect: None }
    }

    fn newest_stamp(&self) -> Option<u64> {
        self.suspect.map(|(p, _)| p.stamp).or_else(|| self.len.checked_sub(1).and_then(|i| self.points.get(i)).map(|p| p.stamp))
    }

    /// The residual (nanoseconds) of a Clock at `ordinal` and `stamp` against the fitted line of the
    /// newest segment, and the line's period; none while that segment is short or broken.
    fn residual(&self, ordinal: u64, stamp: u64) -> Option<(f64, f64)> {
        let period = self.estimate()?;
        let points = self.points.get(..self.len)?;
        let segment = points.last()?.segment;
        let first = points.iter().position(|p| p.segment == segment)?;
        let run = points.get(first..)?;
        if run.len() < STEP_MIN_POINTS {
            return None;
        }
        let origin = run.first()?;
        let n = run.len() as f64;
        let x = |o: u64| o.wrapping_sub(origin.ordinal) as f64;
        let y = |s: u64| s.wrapping_sub(origin.stamp) as f64;
        let (mx, my) = run.iter().fold((0.0, 0.0), |(a, b), p| (a + x(p.ordinal), b + y(p.stamp)));
        let predicted = my / n + period * (x(ordinal) - mx / n);
        let r = y(stamp) - predicted;
        r.is_finite().then_some((r, period))
    }

    /// Adds a point; a stamp earlier than the newest is a rollback: the Clock is counted by the
    /// caller, its stamp is excluded here. Returns whether a tempo step was adopted at it.
    fn push(&mut self, ordinal: u64, stamp: u64) -> bool {
        if self.newest_stamp().is_some_and(|newest| stamp < newest) {
            return false;
        }
        if self.broken {
            self.clear_suspect();
            self.segment = self.segment.wrapping_add(1);
            self.broken = false;
            self.insert(Point { ordinal, stamp, segment: self.segment });
            return false;
        }
        let point = Point { ordinal, stamp, segment: self.segment };
        let Some((r, period)) = self.residual(ordinal, stamp) else {
            self.clear_suspect();
            self.insert(point);
            return false;
        };
        let threshold = (STEP_FRACTION * period).max(STEP_FLOOR_NS);
        match self.suspect.take() {
            Some((first, late)) if (late && r > threshold) || (!late && r < -threshold) => {
                self.restart_from(&[first, point]);
                true
            }
            Some((first, _)) => {
                self.insert(first);
                self.insert(point);
                false
            }
            None if r < -(STEP_EARLY_FRACTION * period).max(threshold) => {
                self.restart_from(&[point]);
                true
            }
            None if r.abs() > threshold => {
                self.suspect = Some((point, r > 0.0));
                false
            }
            None => {
                self.insert(point);
                false
            }
        }
    }

    /// A held suspect point joins the fit as an ordinary point.
    fn clear_suspect(&mut self) {
        if let Some((p, _)) = self.suspect.take() {
            self.insert(p);
        }
    }

    /// A step: the window keeps its newest point (the one before the step) and `new`.
    fn restart_from(&mut self, new: &[Point]) {
        let before = self.len.checked_sub(1).and_then(|i| self.points.get(i)).copied();
        self.len = 0;
        for p in before.iter().chain(new) {
            self.insert(*p);
        }
    }

    fn insert(&mut self, point: Point) {
        if self.len < WINDOW_POINTS {
            if let Some(slot) = self.points.get_mut(self.len) {
                *slot = point;
            }
            self.len += 1;
        } else {
            self.points.rotate_left(1);
            if let Some(slot) = self.points.last_mut() {
                *slot = point;
            }
        }
    }

    /// The least-squares period (nanoseconds per tick) of stamp against ordinal, pooled within
    /// segments (each segment its own intercept). Integer origins are subtracted on both axes
    /// before any floating-point conversion. Absent unless one segment holds two distinct stamps
    /// and the period is finite, positive and within [`MIN_BPM`] to [`MAX_BPM`] (gap 2).
    fn estimate(&self) -> Option<f64> {
        let points = self.points.get(..self.len)?;
        let (mut sxx, mut sxy) = (0.0_f64, 0.0_f64);
        let mut distinct = false;
        let mut start = 0;
        while start < points.len() {
            let segment = points.get(start)?.segment;
            let mut end = start;
            while points.get(end).is_some_and(|p| p.segment == segment) {
                end += 1;
            }
            let run = points.get(start..end)?;
            let n = run.len() as f64;
            // Each segment's own integer origin, subtracted before any floating-point conversion
            // (one intercept per segment, so the slope is unchanged by the choice of origin).
            let origin = run.first()?;
            let x = |p: &Point| p.ordinal.wrapping_sub(origin.ordinal) as f64;
            let y = |p: &Point| p.stamp.wrapping_sub(origin.stamp) as f64;
            let (mx, my) = run.iter().fold((0.0, 0.0), |(a, b), p| (a + x(p), b + y(p)));
            let (mx, my) = (mx / n, my / n);
            for p in run {
                sxx += (x(p) - mx) * (x(p) - mx);
                sxy += (x(p) - mx) * (y(p) - my);
            }
            if run.first().zip(run.last()).is_some_and(|(a, b)| a.stamp != b.stamp) {
                distinct = true;
            }
            start = end;
        }
        // No division without two distinct stamps and a positive spread of ordinals (review C2's
        // note on D:233: the period is never computed as 0/0, not only rejected after).
        if !distinct || sxx <= 0.0 {
            return None;
        }
        let period = sxy / sxx;
        (distinct && period.is_finite() && (MIN_PERIOD_NS..=MAX_PERIOD_NS).contains(&period)).then_some(period)
    }
}

/// The received-pulse follower of one source opening.
#[derive(Clone, Debug)]
pub struct Received {
    observed: Observed,
    pending: Option<Pending>,
    reference: Option<Reference>,
    retained: Option<Position>,
    /// The running anchor's identity, while one is usable.
    anchor: Option<u64>,
    anchors: u64,
    /// Clocks received plus known omissions, in every phase: the window's ordinal axis.
    ordinal: u64,
    window: Window,
    estimate: Option<f64>,
    last_valid: Option<f64>,
    provisional: Option<f64>,
    newest_receipt: Option<u64>,
    stall: Option<Stall>,
    /// The newest stamped running Clock of the current reference ([`Phase`]).
    phase: Option<Phase>,
    /// Tempo steps adopted by the window (slice 5; diagnostics and tests).
    steps: u64,
}

fn valid_period(ns_per_tick: f64) -> Option<f64> {
    (ns_per_tick.is_finite() && (MIN_PERIOD_NS..=MAX_PERIOD_NS).contains(&ns_per_tick)).then_some(ns_per_tick)
}

impl Received {
    /// A newly opened source (no retained source position), with item 1.4's provisional period.
    pub fn open(provisional_ns_per_tick: Option<u64>) -> Self {
        Self {
            observed: Observed::Stopped,
            pending: None,
            reference: None,
            retained: None,
            anchor: None,
            anchors: 0,
            ordinal: 0,
            window: Window::new(),
            estimate: None,
            last_valid: None,
            provisional: provisional_ns_per_tick.and_then(|p| valid_period(p as f64)),
            newest_receipt: None,
            stall: None,
            phase: None,
            steps: 0,
        }
    }

    /// Tempo steps the window adopted on this opening (slice 5).
    pub fn steps(&self) -> u64 {
        self.steps
    }

    pub fn apply(&mut self, input: Input) -> Outcome {
        let mut outcome = Outcome::default();
        match input {
            Input::Clock { stamp_ns, receipt_ns } => self.clock(stamp_ns, receipt_ns, &mut outcome),
            Input::Start => {
                self.end_stall(&mut outcome);
                self.start();
            }
            Input::Stop => {
                self.end_stall(&mut outcome);
                self.stop();
            }
            Input::Continue => self.resume(),
            Input::SongPosition(p) => self.song_position(p),
            Input::Discontinuity { omission: Omission::Known(n), transport: Transport::Intact } => {
                if n > 0 {
                    self.interrupt_stall();
                }
                self.known(n);
            }
            Input::Discontinuity { omission: Omission::Unknown, transport: Transport::Intact } => {
                self.interrupt_stall();
                self.unknown();
            }
            Input::Discontinuity { transport: Transport::MaybeLost, .. } => {
                self.interrupt_stall();
                outcome.safe_stop = Some(self.transport_maybe_lost());
            }
            Input::Reopen { provisional_ns_per_tick } => {
                self.end_stall(&mut outcome);
                // A new opening: nothing of the old one is kept but the anchor identities, which
                // stay distinct across openings.
                let anchors = self.anchors;
                *self = Self::open(provisional_ns_per_tick);
                self.anchors = anchors;
            }
            Input::Poll { now_receipt_ns } => outcome.expired = self.expire(now_receipt_ns),
        }
        outcome
    }

    /// Takes a pending origin with `clocks` running Clocks counted from it: a new reference and a
    /// new running anchor (held aside, unusable, while a receipt stall lasts).
    fn establish(&mut self, origin: Position, clocks: u64) {
        self.reference = Some(Reference { origin, clocks });
        self.anchors = self.anchors.wrapping_add(1);
        match self.stall.as_mut() {
            Some(stall) => stall.anchor = Some(self.anchors),
            None => self.anchor = Some(self.anchors),
        }
        self.observed = Observed::Running;
    }

    /// The expiry period (nanoseconds per tick): the estimate, else this opening's last valid
    /// estimate, else [`COLD_EXPIRY_PERIOD_NS`]. Never the provisional period (D (d)3 PROPOSED).
    pub fn expiry_period(&self) -> f64 {
        self.estimate.or(self.last_valid).unwrap_or(COLD_EXPIRY_PERIOD_NS)
    }

    /// Receipt expiry (D (d)3, B5): while the source runs and no stall is open, strictly more than
    /// [`EXPIRY_TICKS`] expiry periods from the newest callback-entry receipt to `now` (receipts
    /// only, never an event stamp; a `now` before the newest receipt is age zero). The running
    /// context is kept; the anchor is held aside until the return is classified.
    fn expire(&mut self, now: u64) -> bool {
        if self.observed != Observed::Running || self.stall.is_some() {
            return false;
        }
        let Some(newest) = self.newest_receipt else {
            return false;
        };
        let limit_ns = (EXPIRY_TICKS as f64 * self.expiry_period()).round() as u64;
        if now.saturating_sub(newest) <= limit_ns {
            return false;
        }
        self.stall = Some(Stall { anchor: self.anchor.take(), limit_ns, stamp_ns: self.window.newest_stamp(), interrupted: false });
        true
    }

    /// The first Clock after expiry classifies the return (B5, Q2): Restored only when nothing
    /// interrupted the stall (no omission, Unknown or possible transport loss: "contiguous
    /// ordinals", READ LITERALLY) and the Clock's event stamp continues the stamps before the stall
    /// without an event-time break (READING: not earlier than the newest usable stamp before the
    /// stall and at most one expiry limit after it). Otherwise the known-break rule.
    fn classify_return(&mut self, stamp: u64, outcome: &mut Outcome) {
        let Some(stall) = self.stall.take() else {
            return;
        };
        let continuous = stall.stamp_ns.is_some_and(|before| stamp >= before && stamp - before <= stall.limit_ns);
        if continuous && !stall.interrupted {
            self.anchor = stall.anchor;
            outcome.stall_end = Some(StallEnd::Restored);
        } else {
            self.unknown();
            outcome.stall_end = Some(StallEnd::Broken);
        }
    }

    fn end_stall(&mut self, outcome: &mut Outcome) {
        if self.stall.take().is_some() {
            outcome.stall_end = Some(StallEnd::Instruction);
        }
    }

    fn interrupt_stall(&mut self) {
        if let Some(stall) = self.stall.as_mut() {
            stall.interrupted = true;
        }
    }

    /// Advances the running count by `n` Clocks (received or known omitted), taking a pending
    /// origin first.
    fn count(&mut self, n: u64) {
        if let Some(pending) = self.pending.take() {
            if pending.origin.tick.checked_add(n).is_some() {
                self.establish(pending.origin, n);
            } else {
                self.establish(pending.origin, 0);
                self.exhaust();
            }
        } else if let Some(r) = self.reference.as_mut() {
            match r.clocks.checked_add(n).filter(|c| r.origin.tick.checked_add(*c).is_some()) {
                Some(clocks) => r.clocks = clocks,
                None => self.exhaust(),
            }
        }
    }

    /// Position exhaustion: the next tick would not be representable. A known discontinuity of
    /// unknown size (the mark, the anchor ended), and the reference is withdrawn rather than
    /// published or retained saturated.
    fn exhaust(&mut self) {
        self.unknown();
        self.reference = None;
        self.phase = None;
    }

    /// A Clock: expiry is evaluated against its own receipt before the receipt updates the newest
    /// (a late Clock can both expire and return), the return is classified, then the Clock counts.
    fn clock(&mut self, stamp: u64, receipt: u64, outcome: &mut Outcome) {
        outcome.expired = self.expire(receipt);
        self.classify_return(stamp, outcome);
        self.ordinal = self.ordinal.wrapping_add(1);
        self.newest_receipt = Some(self.newest_receipt.map_or(receipt, |r| r.max(receipt)));
        if self.window.push(self.ordinal, stamp) {
            self.steps = self.steps.wrapping_add(1);
        }
        self.estimate = self.window.estimate();
        if self.estimate.is_some() {
            self.last_valid = self.estimate;
        }
        if self.observed != Observed::Stopped {
            self.count(1);
            self.phase = self.reference.map(|r| Phase { tick: r.newest(), stamp_ns: stamp });
        }
    }

    fn known(&mut self, n: u32) {
        if n == 0 {
            return;
        }
        self.ordinal = self.ordinal.wrapping_add(u64::from(n));
        if self.observed != Observed::Stopped {
            self.count(u64::from(n));
        }
    }

    fn unknown(&mut self) {
        self.restart_window();
        self.anchor = None;
        if let Some(r) = self.reference.as_mut() {
            r.origin.marked = true;
        }
        if let Some(p) = self.pending.as_mut() {
            p.origin.marked = true;
        }
        if let Some(r) = self.retained.as_mut() {
            r.marked = true;
        }
    }

    /// A discontinuity in which a transport instruction may have been lost (Q4 as qualified;
    /// section 6's overflow policy): whatever its count, it is not Known for the reference (B3: it
    /// cannot be placed relative to the instruction that may be missing), so it is a discontinuity
    /// of unknown size (the anchor ends, every kept position is marked, the count goes on by
    /// received Clocks only); a queued Start or Continue is invalidated; the safe Stop is requested.
    fn transport_maybe_lost(&mut self) -> SafeStop {
        self.unknown();
        if matches!(self.observed, Observed::StartPending | Observed::ContinuePending) {
            self.pending = None;
            self.observed = Observed::Stopped;
        }
        SafeStop::TransportMaybeLost
    }

    fn restart_window(&mut self) {
        self.window = Window::new();
        self.estimate = None;
    }

    fn start(&mut self) {
        self.restart_window();
        self.reference = None;
        self.phase = None;
        self.anchor = None;
        self.pending = Some(Pending { kind: PendingKind::Start, origin: Position { base: Base::Source, tick: 0, marked: false } });
        self.observed = Observed::StartPending;
    }

    fn stop(&mut self) {
        self.window.broken = true;
        match self.observed {
            Observed::Stopped => {}
            // A canceled Start or Continue supplies no counted position.
            Observed::StartPending | Observed::ContinuePending => self.pending = None,
            Observed::Running => {
                if let Some(pending) = self.pending.take() {
                    // A Song Position while running, with no Clock since: its address.
                    self.retained = Some(pending.origin);
                } else if let Some(r) = self.reference {
                    self.retained = Some(Position { tick: r.next(), ..r.origin });
                }
            }
        }
        self.reference = None;
        self.phase = None;
        self.anchor = None;
        self.observed = Observed::Stopped;
    }

    fn resume(&mut self) {
        self.window.broken = true;
        if self.observed != Observed::Stopped {
            return;
        }
        let origin = self.retained.unwrap_or(Position { base: Base::Transit, tick: 0, marked: false });
        self.pending = Some(Pending { kind: PendingKind::Continue, origin });
        self.observed = Observed::ContinuePending;
    }

    fn song_position(&mut self, p: u16) {
        let address = Position { base: Base::Source, tick: u64::from(p) * TICKS_PER_SIXTEENTH, marked: false };
        match self.observed {
            Observed::Stopped | Observed::StartPending | Observed::ContinuePending => self.retained = Some(address),
            Observed::Running => self.pending = Some(Pending { kind: PendingKind::Locate, origin: address }),
        }
    }

    pub fn observed(&self) -> Observed {
        self.observed
    }

    /// The received-pulse reference while the source runs.
    pub fn reference(&self) -> Option<Reference> {
        self.reference
    }

    /// The origin a pending Start, Continue or running Song Position will take at its first Clock.
    pub fn pending_origin(&self) -> Option<Position> {
        self.pending.map(|p| p.origin)
    }

    /// The pending origin with the instruction it waits to begin.
    pub fn pending(&self) -> Option<Pending> {
        self.pending
    }

    /// Everything a consumer publishes, read at once (gap 1).
    pub fn view(&self) -> View {
        View {
            observed: self.observed,
            reference: self.reference,
            anchor: self.anchor,
            pending: self.pending,
            retained: self.retained,
            stalled: self.stall.is_some(),
            phase: self.phase(),
            period_ns: self.period(),
        }
    }

    /// The newest stamped running Clock of the current reference: its tick and stamp.
    pub fn phase(&self) -> Option<Phase> {
        self.phase.filter(|_| self.reference.is_some())
    }

    /// The period a consumer uses (nanoseconds per tick): the estimate, else the held period.
    pub fn period(&self) -> Option<f64> {
        self.estimate.or(self.held_period())
    }

    /// The retained source position: transit's next reference position for Continue.
    pub fn retained(&self) -> Option<Position> {
        self.retained
    }

    /// The running anchor's identity while a usable one exists (a join may use it).
    pub fn anchor(&self) -> Option<u64> {
        self.anchor
    }

    /// The tempo estimate (nanoseconds per tick), when the window supports one.
    pub fn estimate(&self) -> Option<f64> {
        self.estimate
    }

    /// The held period: this opening's last valid estimate, else the provisional period.
    pub fn held_period(&self) -> Option<f64> {
        self.last_valid.or(self.provisional)
    }

    /// The newest callback-entry receipt of this opening.
    pub fn newest_receipt(&self) -> Option<u64> {
        self.newest_receipt
    }

    /// A receipt stall is open: expiry fired while the source runs and no Clock has returned (the
    /// consumer Freewheels; the anchor is unusable; a requested action is preserved visibly).
    pub fn stalled(&self) -> bool {
        self.stall.is_some()
    }

    /// Test support: a running reference near the representation limit (feeding 2^64 inputs is not
    /// possible in a test).
    #[cfg(test)]
    pub(super) fn running_for_test(origin: Position, clocks: u64) -> Self {
        let mut f = Self::open(None);
        f.establish(origin, clocks);
        f
    }
}
