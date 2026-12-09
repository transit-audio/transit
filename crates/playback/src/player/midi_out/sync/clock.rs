//! MIDI clock for the transport sender (ADR 0043 section 5; slice 2): 24 pulses per quarter note
//! (F8) to every output port whose Clock is on, while transit plays and, with Idle clock, while it
//! is stopped.
//!
//! **Running clock.** Each applied record is an anchor of the applied progression. While transit
//! plays, a port's ticks are the crossings `q_k = k / 24` (model tick `40 k` from bar 1) of the
//! anchor's own tempo map, at their exact fractional session positions, each rounded once to the
//! first device frame at or after it and then to host time through the record's presentation
//! mapping (its host time and the fitted device clock map's host time per frame, so a deadline
//! follows the device clock, not host time), plus Main's compensation A and the port's output delay
//! ([`super::timing`]). Every deadline is computed from its anchor, never by adding rounded
//! intervals, so nothing accumulates. The callback republishes the running progression as a span
//! every 100 ms of output frames; the newest span of a run's progression times every crossing of
//! that run not yet sent, before its own position as well as after it (the same linear progression
//! through a newer fit of the device clock), so each span corrects the very next tick whatever the
//! lag between its arrival and the crossings it times (review round 2, must-fix 1). A running tick
//! more than four span intervals past the newest record (a required span missing) faults the port.
//!
//! A port keeps its runs in order (the crossings of one anchor each, ended at the session position
//! where a later record takes over): the current one and those of later records behind it, at most
//! [`RUNS`]. A record trims every run at its own output frame: a Stop, a natural end or a count-in
//! park end them there, and a running locate or cycle wrap at the jump; each of those also caps the
//! runs' deadlines at its own boundary (where its Stop is due), so no tick of an old run follows that
//! Stop. The transport sender's start sequence names the crossing the new run begins at: Start then
//! the first Clock at q=0, or Song Position, Continue then the first Clock at the chosen sixteenth's
//! crossing, each a preparation lead after the transport message (a Pattern restart: Start at the
//! jump's boundary, as with Clock off, then the first crossing at or after the new position); a
//! transport port's run sends no tick before its Start or Continue went out, its first tick never
//! less than the minimum preparation lead (5 ms) after that message's actual send, and a record that
//! cancels that unsent start cancels the run. A late start is sent in order and reported late, with
//! the same transport bytes as with Clock off: its run's ticks follow from its first crossing, none
//! skipped, each held half a period after the one before by send time, until they are back on their
//! deadlines (no whole-period-late fault while they catch up), with at most [`CATCH_UP`] compressed
//! ticks: lateness of the first tick beyond what they absorb stays with the run as a constant
//! lateness, every tick sent that long after its deadline. A Basis, speed or loop record continues the clock under its own anchor by
//! the next-tick rule: the next crossing keeps its session position (and so its deadline) and the
//! record's tempo map applies from it ([`Shift`]), so an ordinary tempo edit never faults; a record
//! with no presentation mapping continues through the last valid mapping, approximately. A Clock-only
//! port sends no transport byte: its run begins at the first crossing at or after the record's
//! position that keeps the spacing bound after its last tick and after the last tick the runs it
//! follows still have to send (a skipped crossing is a preparation gap).
//!
//! **Idle clock.** While transit is stopped a port with Clock and Idle clock on sends tempo-only
//! ticks on one grid shared by every port ([`super::grid`]), each port adding its own delay: exact
//! fractional crossings in fixed point, each deadline rounded up once. With the bound runtime's
//! device clock observed (its stopped spans while stopped, any record with a presentation mapping)
//! the grid is in that runtime's device frames, so it follows the device clock; before that, and
//! after the runtime's clock is retired, in host nanoseconds. The grid is seeded at its first use at
//! the worker's readout, its first tick one period later; a port joins at the grid's next future
//! crossing without moving it, and rejoins it so when its output delay changes. The tempo is the
//! host's idle tempo ([`Sender::set_idle_tempo`]: the session tempo at the stopped position); a new
//! tempo takes effect at the next tick: that tick keeps its deadline and the new period applies from
//! it. At a Stop the grid is seeded again from the last running crossing's exact compensated
//! instant, so the next idle tick follows one idle period after it. An output worker's end hands the
//! grid's next crossing, in host time, to its successor with each port's lease ([`IdleCarry`]): an
//! audio device reopen keeps the grid. Only a fresh start from a stopped receiver lets idle ticks go
//! on during its preparation: a start the Player prepared on the grid ([`Sender::grid_start`]) leaves
//! idle the crossings before its own, its Start or Continue right after the last of them; any other
//! start ends idle before its preparation boundary (the Start or Continue's deadline; for a
//! Clock-only port one running period before its first tick), so no idle tick falls between Start
//! and the first running tick; a run that follows a running receiver (a locate, a wrap, a Resync
//! while playing) has no such boundary, so no idle tick falls inside its ordered sequence. While
//! transit plays, a port whose receiver is held stopped sends nothing. An idle tick in device frames
//! past the reach of the newest observation (an expired fit) faults the port.
//!
//! **Faults.** A tick whose deadline is closer than half the smaller of the two local periods to
//! the previous admitted tick, a tick a whole period late (after its run's constant lateness; except
//! while a late start catches up), a running tick past the spans' reach (which also bounds a stretch timed through a borrowed
//! mapping), or a failed send fault the port as every sync fault does: its unsent ticks are canceled
//! and it stays silent (idle included) until a fresh applied start or an explicit Resync. A tick
//! that would go less than half that period after the previous tick's actual send (the previous one
//! went late) is held until then instead, so two ticks never go closer than that and minor lateness
//! never faults; a transport message due after a held tick waits for it. A Clock-only port's fault
//! sends no transport byte.
//!
//! Nothing here allocates: the runs live in a preallocated queue and hold the record and a shared
//! reference to its tempo map.

use super::grid::Observation;
use super::timing::{FX, MIN_LEAD_NS, Progression, Shift};
use super::{Message, Outcome, Plan, Sender, Wire};
use crate::player::applied::{AppliedEvent, AppliedKind};
use std::sync::Arc;
use transit_time::{Samples, TempoMap};

/// A required running span is missing when a running tick's device frame lies more than this many
/// span intervals past the newest record (plus the frames a negative output delay sends ahead): the
/// publisher republishes at least every interval plus one block, so a tick that far ahead means the
/// spans stopped (ADR 0043 section 5, "a missing required running span also faults").
const SPAN_REACH: u64 = 4;

/// The most runs a port keeps: the current one and the records behind it whose crossings are still
/// to come (records arrive up to one output latency plus compensation plus output delay before
/// their frame). A record that would exceed it drops the newest run queued before it, a reported
/// preparation gap ([`PortClock::queue`]).
const RUNS: usize = 8;

/// The most compressed ticks a run sends to catch up after a late start: one sixteenth (ADR 0043
/// section 5: "A late backlog never bursts an unbounded train of catch-up ticks"; review round 3,
/// ruling 2). Lateness of its first tick beyond what they absorb stays with the run as a constant
/// lateness ([`Run::offset`]).
const CATCH_UP: u32 = 6;

/// One crossing of a run: deadline, local period, device frame.
type RunTick = (u64, f64, u64);

/// The crossings of one applied record.
pub(super) struct Run {
    /// The record the crossings are timed from: the run's own record, or the newest running span
    /// of its progression, which times every crossing not yet sent (before or after its own
    /// position: the same linear progression through a newer fit of the device clock).
    anchor: AppliedEvent,
    map: Arc<TempoMap>,
    /// The crossings' numbering under `map` (the next-tick rule of a continuation across a tempo
    /// edit; zero otherwise).
    shift: Shift,
    /// The anchor had no presentation mapping of its own: it is timed through the last valid
    /// mapping of the run before it (ADR 0043 section 5: loss of a valid presentation map is
    /// approximate), until a record with a mapping takes over or the spans' reach faults the port.
    approximate: bool,
    /// The next crossing to send.
    k: i64,
    /// Crossings at or after this session position belong to a later record.
    end: f64,
    /// No deadline after this one: the boundary of the record that ended the run (a Stop, a natural
    /// end, a count-in park or a jump, where that record's Stop is due), so no tick of the run
    /// follows its Stop, whatever the rounding of the two.
    cap: Option<i64>,
    /// It continues the run before it: it never sends a crossing that run reached.
    continuous: bool,
    /// A tick of it was sent.
    started: bool,
    /// Its transport start (Start or Continue) is not sent yet: none of its ticks goes before it.
    awaits: bool,
    /// An initial transport start's run whose ticks have not yet caught up with their deadlines:
    /// after a late start each tick goes in order, held half a period after the one before by send
    /// time, and a tick a whole period late does not fault (review round 2, must-fix 3).
    catch_up: bool,
    /// The constant lateness of every tick of the run, nanoseconds: what [`CATCH_UP`] compressed
    /// ticks could not absorb of its first tick's lateness after a start (set when that tick is
    /// sent; carried into a continuation; a later span re-anchors the deadlines, never this). Each
    /// tick is sent this long after its deadline, reported late (review round 3, ruling 2).
    offset: u64,
}

impl Run {
    fn new(anchor: AppliedEvent, map: Arc<TempoMap>, k: i64, continuous: bool) -> Self {
        let end = match anchor.looped {
            Some(range) if anchor.position.sample < range.end => range.end as f64,
            _ => f64::INFINITY,
        };
        Self {
            anchor,
            map,
            shift: Shift::default(),
            approximate: false,
            k,
            end,
            cap: None,
            continuous,
            started: false,
            awaits: false,
            catch_up: false,
            offset: 0,
        }
    }

    /// The run's progression (its anchor, map and shift) with output delay `delay_ns`.
    fn prog(&self, delay_ns: i64) -> Option<Progression<'_>> {
        Progression::new(&self.anchor, &self.map, delay_ns).map(|prog| prog.shifted(self.shift))
    }

    /// Crossing `k`'s deadline, local period and device frame, while it belongs to this run and can
    /// be timed.
    fn tick(&self, k: i64, delay_ns: i64) -> Option<RunTick> {
        let prog = self.prog(delay_ns)?;
        let s = prog.crossing(k);
        if s >= self.end {
            return None;
        }
        let deadline = prog.deadline_f(s)?;
        let deadline = self.cap.map_or(deadline, |cap| deadline.min(cap));
        Some((u64::try_from(deadline).unwrap_or(0), prog.period_at_crossing(k), prog.frame_f(s)))
    }

    /// Crossing `k` and every later one belong to a later record (or none can be timed: no
    /// progression).
    fn exhausted_at(&self, k: i64) -> bool {
        self.prog(0).is_none_or(|prog| prog.crossing(k) >= self.end)
    }

    /// Every crossing of this run has been sent.
    fn exhausted(&self) -> bool {
        self.exhausted_at(self.k)
    }

    /// A running span: when it republishes this run's progression (the same transport epoch, rates,
    /// speed, loop, plan and compensation, with a presentation mapping, at or after the anchor in
    /// the same lap), it times every crossing not yet sent.
    fn respan(&mut self, span: &AppliedEvent) {
        let a = &self.anchor;
        let origin = |e: &AppliedEvent| Progression::new(e, &self.map, 0).map(|prog| prog.origin());
        let same = span.host_ns.is_some()
            && (span.epoch, span.speed, span.looped, span.sample_rate, span.device_rate, span.plan, span.compensation)
                == (a.epoch, a.speed, a.looped, a.sample_rate, a.device_rate, a.plan, a.compensation)
            && span.output_frame >= a.output_frame
            && origin(span).zip(origin(a)).is_some_and(|(s, a)| s >= a);
        if same {
            self.anchor = *span;
            self.approximate = false;
        }
    }

    /// The deadline and period of the last tick this run still has to send before its end (its end
    /// set by a record), if any.
    fn last_tick(&self, delay_ns: i64) -> Option<(u64, f64)> {
        if !self.end.is_finite() {
            return None;
        }
        let last = self.prog(0)?.first_crossing_at_or_after(self.end).saturating_sub(1);
        if last < self.k {
            return None;
        }
        self.tick(last, delay_ns).map(|(deadline, period, _)| (deadline, period))
    }

    /// `event` (a record with no presentation mapping) with an approximate one: its frame mapped
    /// through this run's mapping, the same device clock fit extrapolated. `None` when this run has
    /// no mapping to lend or a different device rate.
    fn lend(&self, event: &AppliedEvent) -> Option<AppliedEvent> {
        let a = &self.anchor;
        if a.device_rate != event.device_rate {
            return None;
        }
        let host = Progression::new(a, &self.map, 0)?.presented_at(event.output_frame)?;
        Some(AppliedEvent { host_ns: Some(host), frame_fs: a.frame_fs, ..*event })
    }
}

/// A port's runs in order: the current one first, then those of later records behind it.
/// Preallocated, so queuing a run on the worker never allocates.
#[derive(Default)]
struct Runs {
    slots: [Option<Run>; RUNS],
    head: usize,
    len: usize,
}

impl Runs {
    fn get(&self, i: usize) -> Option<&Run> {
        if i < self.len { self.slots[(self.head + i) % RUNS].as_ref() } else { None }
    }

    fn front(&self) -> Option<&Run> {
        self.get(0)
    }

    fn front_mut(&mut self) -> Option<&mut Run> {
        if self.len > 0 { self.slots[self.head].as_mut() } else { None }
    }

    fn back(&self) -> Option<&Run> {
        self.len.checked_sub(1).and_then(|i| self.get(i))
    }

    fn iter(&self) -> impl Iterator<Item = &Run> {
        (0..self.len).filter_map(|i| self.get(i))
    }

    fn for_each(&mut self, mut f: impl FnMut(&mut Run)) {
        for i in 0..self.len {
            if let Some(run) = self.slots[(self.head + i) % RUNS].as_mut() {
                f(run);
            }
        }
    }

    fn pop_front(&mut self) -> Option<Run> {
        if self.len == 0 {
            return None;
        }
        let run = self.slots[self.head].take();
        self.head = (self.head + 1) % RUNS;
        self.len -= 1;
        run
    }

    fn pop_back(&mut self) -> Option<Run> {
        let i = self.len.checked_sub(1)?;
        self.len = i;
        self.slots[(self.head + i) % RUNS].take()
    }

    /// Queue `run` behind the others (the caller makes room first).
    fn push_back(&mut self, run: Run) {
        if self.len < RUNS {
            self.slots[(self.head + self.len) % RUNS] = Some(run);
            self.len += 1;
        }
    }

    fn clear(&mut self) {
        while self.pop_front().is_some() {}
        self.head = 0;
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Which idle crossings may still go while a fresh start from a stopped receiver is scheduled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IdleLimit {
    /// Those due before this deadline (the start's preparation boundary: its Start or Continue's
    /// deadline, or for a Clock-only port one running period before its first tick).
    Before(u64),
    /// Those up to this grid ordinal: the start was prepared on the grid (ADR 0043 section 5, "From
    /// idle, choose a future crossing on the existing grid"), so idle owns the crossings before its
    /// first running one and its start messages go right after the last of them.
    Through(i64),
}

impl IdleLimit {
    fn admits(self, j: i64, deadline: u64) -> bool {
        match self {
            Self::Before(until) => deadline < until,
            Self::Through(last) => j <= last,
        }
    }
}

/// What an output worker hands its successor with a port's lease at its end (ADR 0043 section 5,
/// "Audio-device handover"): the idle grid's crossing the port sends next (or, after a running
/// tick, that tick as the grid's origin), in host time, with the port's spacing history and its
/// reconnection hold.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct IdleCarry {
    /// The grid: ordinal `j` at the exact host instant `fx` (FX units of a nanosecond), at `bpm`.
    grid: Option<(i64, i128, f64)>,
    /// The last tick sent: its deadline and local period.
    last: Option<(u64, f64)>,
    /// The readout it was sent at.
    sent_at: Option<u64>,
    hold: bool,
}

/// The idle grid as an output worker publishes it for a local start ([`Sender::grid_hint`]): a
/// crossing at output frame `frame_fx / FX` of `runtime` (exact, fractional) and the period in the
/// same units, with the rates the runtime's records carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridHint {
    pub runtime: u64,
    pub frame_fx: i128,
    pub period_fx: i128,
    pub sample_rate: u32,
    pub device_rate: u32,
}

/// One port's clock state.
#[derive(Default)]
pub(super) struct PortClock {
    runs: Runs,
    /// The next idle grid index this port sends, once it joined the grid.
    idle: Option<i64>,
    /// While a fresh start from a stopped receiver is scheduled, the idle crossings that may still
    /// go ([`IdleLimit`]).
    idle_until: Option<IdleLimit>,
    /// The next idle join is a newly prepared crossing (a preparation lead ahead: after a Resync).
    prepare: bool,
    /// Idle stays silent until a fresh start or a Resync (ADR 0043 section 6: a reconnected output).
    pub(super) hold: bool,
    /// The port was open before (a later open is a reconnection).
    pub(super) opened: bool,
    /// The last tick sent: its deadline and local period, for the spacing bound.
    last: Option<(u64, f64)>,
    /// The worker's readout when the last tick was sent.
    sent_at: Option<u64>,
    /// The exact compensated instant of the last running tick sent (its run's constant lateness
    /// included), for the running-to-idle handoff.
    last_cross: Option<i128>,
    /// When the last Start or Continue went out, while no running tick has followed it: the next
    /// running tick goes at least the minimum preparation lead (5 ms) after it (ADR 0043 section 5,
    /// "Reserve a preparation lead of max(one tick period, 5 ms) before that tick"; review round 3,
    /// must-fix 1), and its lateness sets its run's constant lateness.
    start_gap: Option<u64>,
}

impl PortClock {
    /// Cancel every unsent tick: the runs, the idle position and limit. The spacing history stays,
    /// so whatever follows keeps the bound after the last tick sent.
    pub(super) fn cancel(&mut self) {
        self.runs.clear();
        self.idle = None;
        self.idle_until = None;
        self.last_cross = None;
        self.start_gap = None;
    }

    /// A running tick is in progress (the current run sent a tick, or one waits behind it).
    pub(super) fn running(&self) -> bool {
        self.runs.front().is_some_and(|r| r.started) || self.runs.len > 1
    }

    /// The port's output delay changed (only while stopped): its idle position is dropped, so it
    /// rejoins the shared grid at the next crossing that keeps the spacing bound after its last tick
    /// under the new delay (review must-fix 3), never a deadline moved closer to that tick.
    pub(super) fn rejoin(&mut self) {
        self.idle = None;
    }

    /// A Start or Continue was sent at `now_ns`: the run it starts may tick, its first tick at least
    /// the minimum preparation lead after this send.
    pub(super) fn start_sent(&mut self, now_ns: u64) {
        let mut started = false;
        self.runs.for_each(|run| {
            started |= run.awaits;
            run.awaits = false;
        });
        if started {
            self.start_gap = Some(now_ns);
        }
    }

    /// The run behind an exhausted one takes over (a continuous one from the crossing after the last
    /// the exhausted one reached, still catching up if it was, with its constant lateness); there are
    /// no idle ticks before it: a run waiting behind another follows a running receiver.
    fn promote(&mut self) {
        let done = self.runs.pop_front();
        if let (Some(done), Some(next)) = (done, self.runs.front_mut())
            && next.continuous
        {
            next.k = next.k.max(done.k);
            next.catch_up |= done.catch_up;
            next.offset = next.offset.max(done.offset);
        }
        self.idle_until = None;
    }

    /// The current run (the first one with a crossing left), the crossing it sends next, and what a
    /// continuous run takes over from the runs before it ([`Self::promote`]): whether it catches up,
    /// and its constant lateness.
    fn current(&self) -> Option<(&Run, i64, bool, u64)> {
        let (mut reached, mut catch_up, mut offset) = (i64::MIN, false, 0);
        for run in self.runs.iter() {
            let (k, c, o) = if run.continuous {
                (run.k.max(reached), run.catch_up || catch_up, run.offset.max(offset))
            } else {
                (run.k, run.catch_up, run.offset)
            };
            if !run.exhausted_at(k) {
                return Some((run, k, c, o));
            }
            (reached, catch_up, offset) = (k, c, o);
        }
        None
    }

    /// Queue `run` behind the others. With the queue full the newest run queued is dropped first:
    /// its crossings are a preparation gap (returns true), never a bunched or reordered tick.
    fn queue(&mut self, run: Run) -> bool {
        let full = self.runs.len == RUNS;
        if full {
            self.runs.pop_back();
        }
        self.runs.push_back(run);
        full
    }

    /// The spacing floor of a new run's first tick: half a period after the last tick sent, and
    /// after the last tick a queued run still has to send before its end (the replaced run's unsent
    /// ticks at a jump: review must-fix 4).
    fn floor(&self, delay_ns: i64) -> Option<f64> {
        let sent = self.last.map(|(d, per)| d as f64 + per / 2.0);
        let owed = self.runs.iter().filter_map(|r| r.last_tick(delay_ns)).map(|(d, per)| d as f64 + per / 2.0);
        sent.into_iter().chain(owed).reduce(f64::max)
    }
}

/// A tick due on a port.
#[derive(Clone, Copy, Debug)]
pub(super) struct Tick {
    pub(super) deadline: u64,
    /// When it may be sent: its deadline, or later while it is held until half a period after the
    /// last tick's actual send (minor lateness never bunches two ticks: review item 5).
    pub(super) due: u64,
    period: f64,
    idle: Option<i64>,
    /// A running tick's device frame.
    frame: Option<u64>,
    /// Its run is catching up after a late start.
    catch_up: bool,
    /// Its run's constant lateness ([`Run::offset`]): it is due this long after its deadline.
    offset: u64,
    /// Its run is timed through a mapping lent by an earlier record.
    approximate: bool,
}

impl Sender {
    /// Transit is playing, as the latest trustworthy record says.
    fn playing(&self) -> bool {
        self.anchor.is_some_and(|a| a.playing)
    }

    /// The idle tempo: the session tempo map's tempo at the stopped position, which the host hands
    /// over whenever it changes (ADR 0043 section 5, "Idle grid"). A new tempo takes effect at the
    /// next tick: that tick keeps its deadline (the furthest any port has admitted, at least the
    /// grid's next crossing after `now_ns`) and the new period applies from it, so no train of
    /// old-tempo ticks is queued. Not a finite positive tempo: ignored.
    pub fn set_idle_tempo(&mut self, bpm: f64, now_ns: u64) {
        if self.grid.period_of(bpm).is_none() || self.grid.bpm == Some(bpm) {
            return;
        }
        let Some(seg) = self.grid.seg else {
            self.grid.bpm = Some(bpm);
            return;
        };
        let first = self.grid.first_after_host(i128::from(now_ns) * FX).unwrap_or(seg.j);
        let latch = self.ports.iter().filter_map(|p| p.clock.idle).fold(first, i64::max);
        self.grid.retempo(bpm, latch);
    }

    /// The grid's next crossing for a handover (the earliest any port is still to send, else the
    /// first after `now_ns`).
    fn grid_latch(&self, now_ns: u64) -> i64 {
        let first = self.grid.first_after_host(i128::from(now_ns) * FX).or(self.grid.seg.map(|s| s.j)).unwrap_or(0);
        self.ports.iter().filter_map(|p| p.clock.idle).min().unwrap_or(first)
    }

    /// A device clock observation (the fitted map at a record's output frame): the idle grid is
    /// anchored in that runtime's device frames from now on (its next crossing converted from host
    /// time at the runtime's first observation: ADR 0043 section 5, "At open keep H until the new
    /// D-to-H fit is valid, then convert that same next crossing into the new D domain").
    pub(super) fn clock_observation(&mut self, event: &AppliedEvent, now_ns: u64) {
        let Some(host_ns) = event.host_ns else { return };
        if event.device_rate == 0 {
            return;
        }
        let obs = Observation {
            runtime: event.runtime,
            frame: event.output_frame,
            host_ns,
            frame_fs: event.frame_fs,
            device_rate: event.device_rate,
            sample_rate: event.sample_rate,
            span_frames: event.span_frames,
        };
        let latch = self.grid_latch(now_ns);
        self.grid.observe(obs, latch);
    }

    /// The device clock of the bound runtime is retired (another runtime, or the worker's end): the
    /// idle grid's next crossing is converted into host time through the last observation (ADR 0043
    /// section 5, "At an orderly close convert the exact next D crossing through the last valid fit
    /// into H").
    pub fn clock_retired(&mut self, now_ns: u64) {
        let latch = self.grid_latch(now_ns);
        self.grid.retire_device(latch);
    }

    /// The port may send idle ticks now (before any start's boundary, which [`Self::next_tick`]
    /// applies): Clock and Idle clock on, active and open, not faulted, owing no Stop, not held
    /// after a reconnection, an idle tempo known, and either transit stopped or a fresh start from a
    /// stopped receiver scheduled whose first tick is still to come (its boundary set by
    /// [`Self::clock_begin`]). A run that follows a running receiver (a locate, a wrap, a Resync
    /// while playing) sets no boundary, so no idle tick ever falls inside its ordered sequence.
    fn idle_eligible(&self, i: usize) -> bool {
        let Some(p) = self.ports.get(i) else { return false };
        let started = p.clock.running();
        p.hosted
            && p.active
            && p.open
            && p.config.clock
            && p.config.idle_clock
            && !p.clock.hold
            && !p.sticky_stop
            && !matches!(p.plan, Plan::Fault { .. })
            && self.grid.bpm.is_some()
            && !started
            && (!self.playing() || p.clock.idle_until.is_some())
    }

    /// Bring port `i`'s clock up to date at `now_ns`: an exhausted run gives way to the run behind
    /// it (a continuous one from the crossing after the last reached); at a Stop the grid is seeded
    /// from the last running crossing and the port takes the next idle crossing after its Stop; an
    /// eligible port joins the grid (seeding it at first use), an ineligible one leaves it.
    pub(super) fn prepare_clock(&mut self, i: usize, now_ns: u64) {
        let playing = self.playing();
        let queued_stop = self.queued_stop(i);
        let Some(p) = self.ports.get_mut(i) else { return };
        if !p.config.clock {
            p.clock.cancel();
            return;
        }
        while p.clock.runs.front().is_some_and(Run::exhausted) {
            p.clock.promote();
        }
        if p.clock.runs.front().is_some_and(|r| r.anchor.host_ns.is_none()) {
            // A run that can never time a tick (none is ever made: a record without a mapping
            // borrows one or faults the port) would hold every later run back silently: fault the
            // port instead (review round 2, must-fix 2).
            return self.fault_port(i);
        }
        if p.clock.runs.is_empty() {
            p.clock.idle_until = None;
        }
        let delay = p.config.delay_ns();
        if p.clock.runs.is_empty()
            && !playing
            && let Some(seed) = p.clock.last_cross.take()
        {
            // The running-to-idle handoff: the next idle tick one idle period after the last running
            // crossing, never at or before the port's Stop or its last tick. Another port already
            // on the grid rejoins the moved grid at its next future crossing.
            let floor = [queued_stop, p.clock.last.map(|(d, _)| d)].into_iter().flatten().max().unwrap_or(0);
            if let Some(moved) = self.grid.seed(seed) {
                let target = (i128::from(floor) - i128::from(delay)) * FX;
                p.clock.idle = self.grid.first_after_host(target).map(|j| j.max(1));
                if moved {
                    for (other, q) in self.ports.iter_mut().enumerate() {
                        if other != i {
                            q.clock.idle = None;
                        }
                    }
                }
            }
        }
        let eligible = self.idle_eligible(i);
        let Some(p) = self.ports.get_mut(i) else { return };
        if !eligible {
            p.clock.idle = None;
            return;
        }
        if self.grid.seg.is_none() {
            // First use: seeded at the readout, its first tick one period later.
            self.grid.seed(i128::from(now_ns) * FX);
        }
        let Some(p) = self.ports.get_mut(i) else { return };
        if p.clock.idle.is_some_and(|j| self.grid.instant(j).is_none()) {
            // Behind two tempo changes: rejoin at the next future crossing.
            p.clock.idle = None;
        }
        if p.clock.idle.is_none() {
            let lead = if p.clock.prepare { (self.grid.period_ns(self.grid.seg.map_or(0, |s| s.j)).ceil() as i64).max(5_000_000) } else { 0 };
            let floor = p.clock.last.map_or(0, |(d, per)| d.saturating_add((per / 2.0).ceil() as u64));
            let at = now_ns.saturating_add_signed(lead).max(floor);
            // Index 0 is the seed instant, never a tick: the first tick is one period later.
            p.clock.idle = self.grid.first_after_host((i128::from(at) - i128::from(delay)) * FX).map(|j| j.max(1));
            p.clock.prepare = false;
        }
    }

    /// Port `i`'s next tick, if any: its running crossing (not before its run's start messages went
    /// out), or its idle crossing before any start's boundary, whichever is earlier; held, if need
    /// be, until half a period after the last tick's actual send.
    pub(super) fn next_tick(&self, i: usize) -> Option<Tick> {
        let p = self.ports.get(i)?;
        if !(p.hosted && p.active && p.open && p.config.clock) || p.sticky_stop || matches!(p.plan, Plan::Fault { .. }) {
            return None;
        }
        let delay = p.config.delay_ns();
        // The current run (one behind exhausted runs is promoted at the next preparation).
        let run = p.clock.current().filter(|(r, ..)| !r.awaits).and_then(|(r, k, catch_up, offset)| {
            r.tick(k, delay).map(|(deadline, period, frame)| Tick {
                deadline,
                due: deadline,
                period,
                idle: None,
                frame: Some(frame),
                catch_up,
                offset,
                approximate: r.approximate,
            })
        });
        let idle = p.clock.idle.filter(|_| self.idle_eligible(i)).and_then(|j| {
            let deadline = self.grid.deadline(j, delay)?;
            p.clock.idle_until.is_none_or(|limit| limit.admits(j, deadline)).then(|| Tick {
                deadline,
                due: deadline,
                period: self.grid.period_ns(j),
                idle: Some(j),
                frame: None,
                catch_up: false,
                offset: 0,
                approximate: false,
            })
        });
        let tick = match (run, idle) {
            (Some(r), Some(i)) => Some(if i.deadline < r.deadline { i } else { r }),
            (r, i) => r.or(i),
        }?;
        // Minor lateness of the last tick holds this one rather than bunching the two (ADR 0043
        // section 5: "minor lateness must not bunch otherwise ordered deadlines"). A deadline itself
        // too close to the last one is not held: it faults at once ([`Self::send_tick`]); a tick
        // catching up after a late start is always held.
        let hold = p.clock.sent_at.zip(p.clock.last).map_or(0, |(at, (last, per))| {
            let half = per.min(tick.period) / 2.0;
            if tick.catch_up || tick.deadline as f64 >= last as f64 + half { at.saturating_add(half.ceil() as u64) } else { 0 }
        });
        // The first running tick after a Start or Continue goes at least the minimum preparation
        // lead after that message's actual send (review round 3, must-fix 1); a catching-up run
        // absorbs the extra lateness.
        let gap = match (tick.idle, p.clock.start_gap) {
            (None, Some(sent)) => sent.saturating_add(MIN_LEAD_NS.unsigned_abs()),
            _ => 0,
        };
        Some(Tick { due: tick.deadline.saturating_add(tick.offset).max(hold).max(gap), ..tick })
    }

    /// The earliest tick due at `now_ns` on a port owing no Stop, with its port.
    pub(super) fn due_tick(&self, now_ns: u64) -> Option<(usize, Tick)> {
        (0..self.ports.len()).filter_map(|i| self.next_tick(i).map(|t| (i, t))).filter(|(_, t)| t.due <= now_ns).min_by_key(|(i, t)| (t.due, *i))
    }

    /// The earliest time a tick of any port may be sent (`Some(0)` when a port is to join the idle
    /// grid now).
    pub(super) fn next_tick_deadline(&self) -> Option<u64> {
        let joining = (0..self.ports.len()).any(|i| self.idle_eligible(i) && self.ports.get(i).is_some_and(|p| p.clock.idle.is_none()));
        if joining {
            return Some(0);
        }
        (0..self.ports.len()).filter_map(|i| self.next_tick(i)).map(|t| t.due).min()
    }

    /// A running tick at device frame `frame` on a port with output delay `delay_ns` lies past the
    /// reach of the newest record, whose publisher promised a running span every `span_frames`
    /// frames: a required running span is missing (ADR 0043 section 5).
    fn beyond_reach(&self, frame: u64, delay_ns: i64) -> bool {
        let Some(a) = self.anchor.filter(|a| a.span_frames > 0) else { return false };
        // A negative delay sends a tick that much before its frame is presented.
        let ahead = u64::try_from(delay_ns.saturating_neg().max(0)).unwrap_or(0).saturating_mul(u64::from(a.device_rate)) / 1_000_000_000 + 1;
        frame > a.output_frame.saturating_add(u64::from(a.span_frames).saturating_mul(SPAN_REACH)).saturating_add(ahead)
    }

    /// Send port `i`'s due tick `tick` at `now_ns` through `send`, after the spacing, lateness and
    /// span checks (any of them faults the port instead). Returns whether the port's state changed
    /// beyond an ordinary successful tick (a fault or a failed send).
    pub(super) fn send_tick(&mut self, i: usize, tick: Tick, now_ns: u64, send: &mut dyn FnMut(&Wire) -> Outcome) -> bool {
        let delay = self.ports.get(i).map_or(0, |p| p.config.delay_ns());
        let beyond = tick.frame.is_some_and(|frame| self.beyond_reach(frame, delay));
        // An idle tick in device frames past the reach of the newest device clock observation: the
        // fit expired (ADR 0043 section 5: "Stopped idle generation requires clock observations";
        // an expired fit takes the fault rule).
        let ahead = u64::try_from(delay.saturating_neg().max(0)).unwrap_or(0);
        let expired = tick.idle.and_then(|j| self.grid.frame(j)).is_some_and(|frame| {
            let rate = self.grid.observation().map_or(0, |o| u64::from(o.device_rate));
            self.grid.expired(frame, SPAN_REACH, ahead.saturating_mul(rate) / 1_000_000_000 + 1)
        });
        let Some(p) = self.ports.get_mut(i) else { return false };
        // The first tick of a catching-up run after its start: what [`CATCH_UP`] compressed ticks
        // (each held half a period, rounded up, after the one before) cannot absorb of its lateness
        // becomes the run's constant lateness (review round 3, ruling 2).
        let first = tick.idle.is_none() && p.clock.start_gap.is_some() && tick.catch_up;
        let offset = if first {
            let absorbed = f64::from(CATCH_UP) * (tick.period - (tick.period / 2.0).ceil());
            (now_ns.saturating_sub(tick.deadline) as f64 - absorbed).max(0.0).ceil() as u64
        } else {
            tick.offset
        };
        // Lateness counts from the deadline plus the run's constant lateness.
        let late_by = now_ns.saturating_sub(tick.deadline.saturating_add(offset)) as f64;
        // A run catching up after a late start: its ticks are held apart by send time (above), and
        // neither its deadlines' spacing to the last tick before it (an idle tick sent while the
        // start was late) nor its lateness faults it (review round 2, must-fix 3).
        let spaced = tick.catch_up || p.clock.last.is_none_or(|(d, per)| tick.deadline as f64 >= d as f64 + per.min(tick.period) / 2.0);
        let apart = p.clock.sent_at.zip(p.clock.last).is_none_or(|(at, (_, per))| (now_ns.saturating_sub(at)) as f64 >= per.min(tick.period) / 2.0);
        let too_late = !tick.catch_up && late_by >= tick.period;
        if !spaced || !apart || too_late || beyond || expired {
            if too_late && tick.period > 0.0 {
                p.counts.missed += (late_by / tick.period).floor() as u64;
            }
            self.fault_port(i);
            return true;
        }
        let late = now_ns > tick.deadline;
        let wire = Wire { port: i, generation: p.generation, message: Message::Clock, deadline_ns: tick.deadline, late };
        let outcome = send(&wire);
        let Some(p) = self.ports.get_mut(i) else { return false };
        if outcome == Outcome::Failed {
            p.counts.failed += 1;
            self.fault_port(i);
            return true;
        }
        p.counts.ticks += 1;
        p.counts.ticks_late += u64::from(late);
        p.counts.ticks_approximate += u64::from(tick.approximate);
        if first && offset > 0 {
            p.counts.late_runs += 1;
            p.counts.late_run_ns = offset;
        }
        p.clock.last = Some((tick.deadline, tick.period));
        p.clock.sent_at = Some(now_ns);
        if let Some(j) = tick.idle {
            p.clock.idle = Some(j + 1);
            p.clock.last_cross = None;
        } else {
            while p.clock.runs.len > 1 && p.clock.runs.front().is_some_and(Run::exhausted) {
                p.clock.promote();
            }
            if let Some(run) = p.clock.runs.front_mut() {
                let lateness = i128::from(offset) * FX;
                p.clock.last_cross = run.prog(0).and_then(|prog| prog.instant_fx(prog.crossing(run.k))).map(|at| at + lateness);
                run.k += 1;
                run.started = true;
                run.offset = offset;
                // Caught up: this tick went less than half a period late, so the next is on its
                // deadline again.
                run.catch_up = tick.catch_up && late_by >= tick.period / 2.0;
            }
            p.clock.idle = None;
            p.clock.start_gap = None;
        }
        self.prepare_clock(i, now_ns);
        false
    }

    /// A record arrives for port `i` (with the map of its plan): every run ends at the record's output
    /// frame, its deadlines capped at the boundary of a record that stops or jumps (where that
    /// record's Stop is due). A current run that sent nothing yet is superseded whole by a start,
    /// locate or wrap; a run whose start messages are still unsent is canceled whole (every record
    /// but a span cancels an unsent start: review item 7). Runs of earlier records behind the current
    /// one keep their crossings up to this record (review round 2: two records closer together than
    /// the record lead each keep theirs).
    pub(super) fn clock_record(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>) {
        let Some(p) = self.ports.get_mut(i) else { return };
        if !p.config.clock {
            return;
        }
        let delay = p.config.delay_ns();
        let jump = matches!(event.kind, AppliedKind::Start | AppliedKind::Locate | AppliedKind::Wrap);
        let cap = (jump || !event.playing)
            .then(|| Progression::new(event, map, delay).filter(|_| event.settled).and_then(|prog| prog.boundary()))
            .flatten();
        let front = p.clock.runs.front();
        if front.is_some_and(|r| r.awaits) || (jump && !front.is_some_and(|r| r.started)) {
            p.clock.runs.clear();
            p.clock.idle_until = None;
            return;
        }
        while p.clock.runs.back().is_some_and(|r| r.awaits) {
            p.clock.runs.pop_back();
        }
        p.clock.runs.for_each(|run| {
            if let Some(at) = run.prog(delay).map(|prog| prog.position_at_frame(event.output_frame)) {
                run.end = run.end.min(at);
            }
            if let Some(cap) = cap {
                run.cap = Some(run.cap.map_or(cap, |c| c.min(cap)));
            }
        });
    }

    /// A running span for port `i`: the runs of its progression are timed from it (it ends no run and
    /// plans nothing).
    pub(super) fn clock_span(&mut self, i: usize, span: &AppliedEvent) {
        if let Some(p) = self.ports.get_mut(i) {
            p.clock.runs.for_each(|run| run.respan(span));
        }
    }

    /// A start sequence was scheduled at `boundary` for crossing `k` of `event`: the run that follows
    /// it (behind the runs still sending, else at once). `awaits`: a transport port's run, whose ticks
    /// wait for its Start or Continue to go out and catch up if they go late (an initial start, a
    /// restart or a recovery alike, within [`CATCH_UP`]). `initial`: a fresh start with the receiver
    /// stopped; only such a start, with no running clock and no Stop owed, lets idle ticks go on
    /// before the boundary.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn clock_begin(
        &mut self,
        i: usize,
        event: &AppliedEvent,
        map: &Arc<TempoMap>,
        k: i64,
        boundary: i64,
        awaits: bool,
        initial: bool,
        idle_last: Option<i64>,
    ) {
        let stop_owed = self.queued_stop(i).is_some();
        let Some(p) = self.ports.get_mut(i) else { return };
        if !p.config.clock {
            return;
        }
        let mut run = Run::new(*event, Arc::clone(map), k, false);
        run.awaits = awaits;
        run.catch_up = awaits;
        p.clock.hold = false;
        let from_stopped = initial && !stop_owed && !p.running && !p.clock.running() && p.clock.last_cross.is_none();
        if !p.clock.runs.front().is_some_and(|r| r.started) {
            p.clock.runs.clear();
        }
        if p.clock.queue(run) {
            p.counts.gaps += 1;
        }
        p.clock.idle_until = from_stopped.then(|| match idle_last {
            Some(last) => IdleLimit::Through(last),
            None => IdleLimit::Before(u64::try_from(boundary).unwrap_or(0)),
        });
    }

    /// A Basis, speed or loop record while port `i`'s clock runs: the clock continues under the
    /// record's anchor by the next-tick rule (ADR 0043 section 5: "ordinary tempo edits use the
    /// next-tick rule"; review round 2, must-fix 4): the first crossing of the runs so far at or after
    /// the record's position keeps its session position, so its deadline, and the record's tempo map
    /// applies from it, numbered on from there ([`Shift`]): a tempo edit before the playhead never
    /// faults and never leaves a gap; one after it changes nothing before the edit. The spacing bound
    /// still applies to every deadline. A record with no presentation mapping continues through the
    /// mapping of the run before it, approximately; with none to borrow the port faults (never a run
    /// that cannot time a tick: review round 2, must-fix 2).
    pub(super) fn clock_continue(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>) {
        let Some(p) = self.ports.get(i) else { return };
        if !p.config.clock {
            return;
        }
        let Some(latest) = p.clock.runs.back() else { return };
        let (anchor, approximate) = match event.host_ns {
            Some(_) => (*event, false),
            None => match latest.lend(event) {
                Some(lent) => (lent, true),
                None => return self.fault_port(i),
            },
        };
        let Some(prog) = Progression::new(&anchor, map, 0) else { return };
        let (origin, rate) = (prog.origin(), prog.rate());
        let Some(before) = latest.prog(0) else { return };
        let k = before.first_crossing_at_or_after(origin);
        let shift = Shift::keeping(map, rate, k, before.crossing(k));
        let mut run = Run::new(anchor, Arc::clone(map), k, true);
        run.shift = shift;
        run.approximate = approximate;
        if let Some(p) = self.ports.get_mut(i)
            && p.clock.queue(run)
        {
            p.counts.gaps += 1;
        }
    }

    /// A Clock-only port's start for `event` (no transport byte): its first crossing at or after
    /// the record's position whose deadline is at or after `earliest` (a preparation lead later when
    /// `prepared`: a Resync's newly prepared crossing) and keeps the spacing bound after the port's
    /// last tick and after the last tick the run it replaces still sends; a skipped crossing is a
    /// preparation gap. Idle ticks end one running period before it (on a fresh start, `initial`).
    /// No crossing before the lap ends: nothing until the next record.
    pub(super) fn clock_only_start(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, earliest: i64, prepared: bool, initial: bool) {
        let Some(p) = self.ports.get(i) else { return };
        let delay = p.config.delay_ns();
        let floor = p.clock.floor(delay);
        let Some(prog) = Progression::new(event, map, delay) else { return self.set_plan(i, Plan::NoPresentation) };
        let lap_end = prog.lap_end();
        let natural = prog.first_crossing_at_or_after(prog.origin());
        self.set_plan(i, Plan::Running);
        for k in (natural..).take(64) {
            let s = prog.crossing(k);
            if lap_end != Samples::MAX && s >= lap_end as f64 {
                return;
            }
            let Some(deadline) = prog.deadline_f(s) else { return self.set_plan(i, Plan::NoPresentation) };
            let period = prog.period_at_crossing(k);
            let need = if prepared { earliest.saturating_add(prog.lead_at_crossing(k)) } else { earliest };
            if deadline >= need && floor.is_none_or(|f| deadline as f64 >= f) {
                if k > natural
                    && let Some(p) = self.ports.get_mut(i)
                {
                    p.counts.gaps += 1;
                }
                // A fresh start the Player prepared on the idle grid: idle owns the crossings before
                // its first running one (no gap at all).
                let last = if initial { self.on_grid(i, event, map, k).map(|j| j - 1) } else { None };
                return self.clock_begin(i, event, map, k, deadline - period.ceil() as i64, false, initial, last);
            }
        }
    }

    /// The grid crossing a fresh start from idle begins on (ADR 0043 section 5, "From idle, choose a
    /// future crossing on the existing grid ... send FA, then the next emitted F8 at that crossing as
    /// q=0"): when port `i` is on the idle grid (joined, idle clock on, its receiver stopped) and
    /// crossing `k` of `event` (the start's first running crossing) presents at a grid crossing,
    /// within the start's own rounding (one device frame, plus a session sample's frames at a
    /// converted rate), that crossing's ordinal. `None` otherwise: the Player did not prepare the
    /// start on the grid (no grid, a start the callback could not place there, or a port that sent
    /// no idle clock).
    pub(super) fn on_grid(&self, i: usize, event: &AppliedEvent, map: &TempoMap, k: i64) -> Option<i64> {
        let p = self.ports.get(i)?;
        if !(p.config.clock && p.config.idle_clock && p.clock.idle.is_some() && !p.clock.hold && !p.running && !p.clock.running()) {
            return None;
        }
        let prog = Progression::new(event, map, 0)?;
        let host = prog.instant_fx(prog.crossing(k))?;
        let x = self.grid.domain_fx(host)?;
        let seg = self.grid.seg?;
        let j = self.grid.first_after(x - seg.period / 2)?;
        let diff = (x - self.grid.instant(j)?).abs();
        // The start's rounding: one device frame, plus the device frames of one session sample (a
        // converted rate's start lands on the first output frame at or after its target), in the
        // grid's unit.
        let frames = 2 + i128::from(event.device_rate) * 1000 / (i128::from(event.sample_rate) * i128::from(event.speed)).max(1);
        let tolerance = match self.grid.domain {
            super::grid::Domain::Host => frames * 1_000_000_000 * FX / i128::from(event.device_rate.max(1)),
            super::grid::Domain::Device { .. } => frames * FX,
        };
        (diff <= tolerance).then_some(j)
    }

    /// A fresh start from idle prepared on the grid at crossing `k` of `event`, with the preparation
    /// lead `lead_ns`: its start messages go at the deadline of grid crossing `j - m`, right after
    /// that idle tick, where `j` is the start's crossing and `m` the fewest periods covering the lead
    /// (1 unless the 5 ms minimum exceeds a period: the slots between are suppressed, a counted
    /// preparation gap, and the grid keeps its phase). Returns that deadline and `j - m`, the last
    /// crossing idle owns; `None` when the start is not on the grid.
    pub(super) fn grid_start(&mut self, i: usize, event: &AppliedEvent, map: &TempoMap, k: i64, lead_ns: i64) -> Option<(i64, i64)> {
        let j = self.on_grid(i, event, map, k)?;
        let delay = self.ports.get(i)?.config.delay_ns();
        let period = self.grid.period_ns(j - 1);
        if !(period.is_finite() && period > 0.0) {
            return None;
        }
        let m = (((lead_ns as f64 - 1.0) / period).ceil() as i64).max(1);
        let at = i64::try_from(self.grid.deadline(j - m, delay)?).ok()?;
        if let Some(p) = self.ports.get_mut(i) {
            p.counts.gaps += u64::try_from(m - 1).unwrap_or(0);
        }
        Some((at, j - m))
    }

    /// What port `i` hands the next output worker at this worker's end, at `now_ns`
    /// ([`IdleCarry`]): `None` for a port whose clock is off or faulted (the successor starts it
    /// afresh). The grid's crossing is converted into host time through the last observation.
    pub(crate) fn carry_out(&self, i: usize, now_ns: u64) -> Option<IdleCarry> {
        let p = self.ports.get(i).filter(|p| p.hosted && p.config.clock && !matches!(p.plan, Plan::Fault { .. }))?;
        let grid = match (p.clock.last_cross, self.grid.bpm) {
            // The last tick was a running one: it is the grid's origin, as at a Stop.
            (Some(at), Some(bpm)) => Some((0, at, bpm)),
            (None, Some(bpm)) => {
                let j = p.clock.idle.or_else(|| self.grid.first_after_host(i128::from(now_ns) * FX));
                j.and_then(|j| self.grid.host_instant(j).map(|at| (j, at, bpm)))
            }
            _ => None,
        };
        Some(IdleCarry { grid, last: p.clock.last, sent_at: p.clock.sent_at, hold: p.clock.hold })
    }

    /// The previous output worker's [`IdleCarry`] for port `i`, taken with its lease: the port keeps
    /// its spacing history and hold, and an unseeded grid continues the carried one (its crossing at
    /// the same host instant, the same ordinal and tempo; in host time until this worker's runtime
    /// is observed). The port joins at its next crossing that keeps the spacing bound after the last
    /// tick sent, so crossings that passed while no worker held the port are skipped, never caught
    /// up: the receiver sees one longer interval at most.
    pub(crate) fn carry_in(&mut self, i: usize, carry: IdleCarry) {
        if let Some((j, at, bpm)) = carry.grid {
            self.grid.adopt(j, at, bpm);
        }
        if let Some(p) = self.ports.get_mut(i) {
            p.clock.last = p.clock.last.or(carry.last);
            p.clock.sent_at = p.clock.sent_at.or(carry.sent_at);
            p.clock.hold |= carry.hold;
            p.clock.idle = None;
        }
    }

    /// The idle grid a Player may prepare a local start on (ADR 0043 section 5, "Prepare local
    /// playback so its compensated Main q=0 reference is that crossing"): while transit is stopped,
    /// the grid is anchored in the bound runtime's device frames, and some port sends idle clock on
    /// it. `None` otherwise (a start is then placed as ever).
    #[must_use]
    pub fn grid_hint(&self) -> Option<GridHint> {
        if self.playing() {
            return None;
        }
        let obs = self.grid.observation()?;
        let seg = self.grid.seg?;
        let sending = (0..self.ports.len())
            .any(|i| self.idle_eligible(i) && self.ports.get(i).is_some_and(|p| p.clock.idle.is_some() && p.clock.idle_until.is_none()));
        sending.then_some(GridHint {
            runtime: obs.runtime,
            frame_fx: seg.fx,
            period_fx: seg.period,
            sample_rate: obs.sample_rate,
            device_rate: obs.device_rate,
        })
    }

    /// After a Resync while stopped, the port's idle ticks resume at a newly prepared crossing.
    pub(super) fn clock_prepare_idle(&mut self, i: usize) {
        if let Some(p) = self.ports.get_mut(i) {
            p.clock.idle = None;
            p.clock.prepare = true;
            p.clock.hold = false;
        }
    }
}
