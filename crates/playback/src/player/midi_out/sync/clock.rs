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
//! on before its preparation boundary (the Start or Continue's deadline; for a Clock-only port one
//! running period before its first tick), so no idle tick falls between Start and the first running
//! tick, and the switch from idle to running has one interval of at least half a period and at most
//! max(lead, latency) plus one period, latency being the output latency plus plug-in delay
//! compensation plus the output's Delay (ADR 0043 amendment 2026-12-09, item 9: transit does not
//! place starts on the idle grid, amendment 2026-12-09 (3), item 4). With latency below one lead
//! (most low-latency rigs at 500 BPM and below) every Play is a late start and the interval falls
//! anywhere in that range, shorter than a period on part of the presses (120 BPM, 10 ms latency: 10.4
//! to 30.8 ms); a Clock-only port can be short without a late start, and a negative Delay adds a
//! few further short intervals (the catch-up). A run that follows a running receiver (a locate, a wrap, a Resync
//! while playing) has no such boundary, so no idle tick falls inside its ordered sequence. While
//! transit plays, a port whose receiver is held stopped sends nothing. An idle tick in device frames
//! past the reach of the newest observation (the observations lapsed: the stream paused or stalled,
//! or its presentation mapping went stale) does not fault the port: the grid falls back to host time
//! from that crossing (converted through the last observation, so its instant is kept) and returns
//! to the device's frames at the next observation (coordinator ruling C).
//!
//! **Faults.** A tick whose deadline is closer than half the smaller of the two local periods to
//! the previous admitted tick, a tick a whole period late (after its run's constant lateness; except
//! while a late start catches up), a running tick past the spans' reach (which also bounds a stretch timed through a borrowed
//! mapping), or a failed send fault the port as every sync fault does: its unsent ticks are canceled
//! and it stays silent (idle included) until a fresh applied start or an explicit Resync. A tick
//! that would go less than half that period after the previous tick's actual send (the previous one
//! went late) is held until then instead, so two ticks never go closer than that and minor lateness
//! never faults; a transport message due after a held tick waits for it. A recovery or a late
//! start's catch-up, whose lateness counts from the actual sends, faults instead when its lag
//! behind its grid has grown at [`LAG_GROWTH`] consecutive crossings, or has risen more than one
//! period above the lowest it reached since the recovery began: a worker that cannot keep the grid
//! never leaves the device silently off the beat. A Clock-only port's fault sends no
//! transport byte.
//!
//! Nothing here allocates: the runs live in a preallocated queue and hold the record and a shared
//! reference to its tempo map.

use super::grid::Observation;
use super::timing::{CLOCK_TICKS, FX, HALF_SAMPLE, MIN_LEAD_NS, Progression, Shift, on_or_after};
use super::{Message, Outcome, Plan, Sender, Wire};
use crate::player::applied::{AppliedEvent, AppliedKind};
use std::sync::Arc;
use transit_time::{Samples, TempoMap};

mod bridge;
mod starts;

use bridge::Bridge;

#[cfg(test)]
mod bridge_only_tests;
#[cfg(test)]
mod bridge_tolerance_tests;

/// A required running span is missing when a running tick's device frame lies more than this many
/// span intervals past the newest record (plus the frames a negative output delay sends ahead): the
/// publisher republishes at least every interval plus one block, so a tick that far ahead means the
/// spans stopped (ADR 0043 section 5, "a missing required running span also faults").
const SPAN_REACH: u64 = 4;

/// The most runs a port keeps: the current one and the records behind it whose crossings are still
/// to come (records arrive up to one output latency plus compensation plus output delay before
/// their frame). A record that would exceed it drops the newest run queued before it, whose clocks
/// it then sends as a bridge (ADR 0066 section 6, [`PortClock::queue`]).
const RUNS: usize = 8;

/// A crossing of the running clock a waiting Pattern device receives may lie this far after the
/// queued Start (the two are rounded to device frames independently); it is sent just before that
/// Start, at the Start's deadline. Well under half a period at any tempo the map allows.
const BAR_START_SLACK_NS: u64 = 1_000_000;

/// The most compressed ticks a run sends to catch up after a late start: one sixteenth (ADR 0043
/// section 5: "A late backlog never bursts an unbounded train of catch-up ticks"; review round 3,
/// ruling 2). Lateness of its first tick beyond what they absorb stays with the run as a constant
/// lateness ([`Run::offset`]).
const CATCH_UP: u32 = 6;

/// The most consecutive crossings a recovery or a late start's catch-up may fall further behind its
/// grid (#784, the late-worker finding). Both measure lateness from the actual sends, so a worker
/// late at every send by more than half a period never trips the lateness check there, yet sends a
/// tick only every half period plus its lateness, slower than the grid: the device would drift off
/// the beat without end. A recovery or catch-up that keeps up shrinks its lag at every crossing (by
/// half a period less the worker's lateness), so one late wake makes it grow once; six in a row is
/// the worker more than half a period late for a whole sixteenth, the span [`CATCH_UP`] allows. A
/// slower drift between short streaks is caught on balance: the lag may never rise more than the
/// tick's lateness tolerance (one local clock period; a bridge clock's is that of the crossing it
/// stands for, not its spacing) above the lowest it reached since the recovery or catch-up began,
/// the smallest drift a musician hears as a flam against the grid; a recovery that converges only
/// falls.
const LAG_GROWTH: u32 = CATCH_UP;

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
    /// A continuous run whose numbering continued a run dropped at the run limit that had begun at
    /// a discontinuity (a carried, start, locate or wrap run, or one renumbered so itself): it
    /// continues that run's numbering, carried by its bridge, not the runs still before it in the
    /// queue (ADR 0066 section 6).
    renumbered: bool,
    /// It continues the clock across a discontinuity that sends no transport byte (a Pattern wrap or
    /// playing locate, ADR 0043 amendment 2026-12-09 (2), item 3, "At a discontinuity with no
    /// transport byte"): its crossings are its own record's from the first at or after the new
    /// position, it keeps the constant lateness of the run before it, sends no compressed tick, and
    /// its first tick's deadline spacing to the previous tick is not checked (only the send-time
    /// hold of half a period applies).
    carried: bool,
    /// A carried run whose first crossing's deadline plus the constant lateness had passed when its
    /// record was observed: the constant lateness grows at its first tick to what puts that tick at
    /// least half a period after the previous one and not before the present.
    grow: bool,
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
    /// The worker's readout when the record that began the run was read (ADR 0066 section 6: no
    /// crossing of a recovery is due before the record that put the run behind was read).
    read_ns: u64,
    /// The clocks of a dropped run's span it sends before its own crossings ([`Bridge`]).
    bridge: Bridge,
}

impl Run {
    fn new(anchor: AppliedEvent, map: Arc<TempoMap>, k: i64, continuous: bool) -> Self {
        // A crossing on the loop end (within half a sample before it: the end is a whole sample)
        // is the next lap's first, never this lap's last ([`super::timing::on_or_after`]).
        let end = match anchor.looped {
            Some(range) if anchor.position.sample < range.end => range.end as f64 - HALF_SAMPLE,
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
            renumbered: false,
            carried: false,
            grow: false,
            started: false,
            awaits: false,
            catch_up: false,
            offset: 0,
            read_ns: 0,
            bridge: Bridge::default(),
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

    /// Every crossing of this run, and every clock of its bridge, has been sent.
    fn exhausted(&self) -> bool {
        self.bridge.left() <= 0 && (self.bridge_only() || self.exhausted_at(self.k))
    }

    /// It ran out at its loop end (its end is still its loop end: no record trimmed it), with nothing
    /// ending it (no Stop or jump capped it, and no bridge clock is left), having sent a tick or continuing a run that did (a continuation whose first
    /// crossing was already the loop end's, such as a tempo record read after the lap's last Clock):
    /// the clock runs on and waits for the record that takes over.
    fn waits_for_wrap(&self) -> bool {
        (self.started || self.continuous) && self.ends_at_loop_end()
    }

    /// Its end is still its loop end (no record trimmed it, no Stop or jump capped it, and no bridge
    /// clock is left): whether or not its last crossings are sent yet, the next crossing after them
    /// belongs to the next lap.
    fn ends_at_loop_end(&self) -> bool {
        self.cap.is_none() && self.anchor.looped.is_some_and(|r| self.end == r.end as f64 - HALF_SAMPLE) && self.bridge.left() <= 0
    }

    /// A continuing record (a Loop, Basis, speed or Tempo record) read while this run still ends at
    /// its loop end ([`Self::ends_at_loop_end`]: its last crossings sent or not) whose position lies
    /// a clock crossing or more behind this
    /// run's progression at the record's frame, compared in model ticks (a tempo adoption keeps the
    /// beat, not the sample): the transport wrapped in the record's block and the record reports the
    /// new lap (Cycle turned off at the wrap, a tempo adopted in the wrap's block), so the clock
    /// continues as at a wrap, not from this run's numbering.
    fn wrapped_into(&self, event: &AppliedEvent, map: &TempoMap) -> bool {
        let (Some(before), Some(after)) = (self.prog(0), Progression::new(event, map, 0)) else { return false };
        let ticks = |m: &TempoMap, s: f64| m.samples_to_ticks_f(s.floor() as Samples, before.rate());
        self.ends_at_loop_end() && ticks(map, after.origin()) + CLOCK_TICKS as f64 <= ticks(&self.map, before.position_at_frame(event.output_frame))
    }

    /// Whether `event` takes the wrap path for a port configured `config` ([`Self::wrapped_into`]):
    /// always for a Pattern or Clock-only port; for a Song Position port only once this run's
    /// crossings are all sent, where the record continues nothing for it (as on main). Read before
    /// them, the record continues the run as an ordinary continuation does, which faults the port
    /// visibly (a Stop to its device), as on main: never a silent stop (review of the #804
    /// correction, B1).
    fn reports_wrap(&self, event: &AppliedEvent, map: &TempoMap, config: super::PortConfig) -> bool {
        self.wrapped_into(event, map) && (self.exhausted() || !(config.transport && config.song_position))
    }

    /// What is left of a canceled run: the clocks of its bridge, nothing else ([`Self::into_bridge`]).
    /// It numbers nothing: no run continues from it, and what the runs before it reached passes
    /// through it to the runs behind it ([`PortClock::current`], [`PortClock::promote`]).
    fn bridge_only(&self) -> bool {
        self.end == f64::NEG_INFINITY
    }

    /// A run whose transport start is unsent, canceled: nothing of it is kept but the clocks left of
    /// its bridge, which belong to the span before it. They stay as a run of their own, sending
    /// nothing else (no crossing, no start to wait for), capped at the bridge's end so no later
    /// record continues from it ([`PortClock::live`]). `None` when no bridge clock is left.
    fn into_bridge(mut self) -> Option<Run> {
        if self.bridge.left() <= 0 {
            return None;
        }
        self.awaits = false;
        self.catch_up = false;
        self.end = f64::NEG_INFINITY;
        // Its start's crossing is no crossing reached: the runs behind it take what the runs before
        // it reached (review r2, a Pattern start canceled with a bridge).
        self.k = i64::MIN;
        let end = self.bridge.to.ceil() as i64;
        self.cap = Some(self.cap.map_or(end, |cap| cap.min(end)));
        Some(self)
    }

    /// The next clock of its bridge, if one is left: deadline (capped as the run's crossings are)
    /// and the period it is checked with ([`Bridge`]).
    fn bridge_tick(&self) -> Option<(u64, f64)> {
        let b = &self.bridge;
        if b.left() <= 0 {
            return None;
        }
        let deadline = b.deadline(b.sent).ceil();
        let deadline = self.cap.map_or(deadline, |cap| deadline.min(cap as f64));
        Some((deadline.max(0.0) as u64, b.period))
    }

    /// ADR 0066 section 6, the run limit: this run (the newest queued) is dropped to make room for
    /// `incoming`. The crossings it would still send before `incoming`'s frame under its own
    /// progression (none for a run whose transport start is unsent: they were never to be counted),
    /// plus the clocks left of a bridge it carries, become `incoming`'s bridge: as many clocks,
    /// evenly spaced from its first unsent one to `incoming`'s boundary deadline. `None` when they
    /// cannot be counted or timed (no presentation mapping): a reported gap, as before the record.
    fn bridge_into(&self, incoming: &Run, delay_ns: i64, now_ns: u64) -> Option<Bridge> {
        let carried = self.bridge.left().max(0);
        let own = if self.awaits || self.bridge_only() {
            0
        } else {
            let prog = self.prog(delay_ns)?;
            let end = self.end.min(prog.position_at_frame(incoming.anchor.output_frame));
            (prog.first_crossing_at_or_after(end) - self.k).max(0)
        };
        let count = carried + own;
        if count == 0 {
            return Some(Bridge::default());
        }
        let (from, period, first_period) = if carried > 0 {
            (self.bridge.deadline(self.bridge.sent), self.bridge.period, self.bridge.tolerance(self.bridge.sent))
        } else {
            let (deadline, period, _) = self.tick(self.k, delay_ns)?;
            (deadline as f64, period, period)
        };
        // The last crossing it stands for: the dropped run's own last one, else the carried
        // bridge's last.
        let last_period = if own > 0 { self.prog(delay_ns)?.period_at_crossing(self.k + own - 1) } else { self.bridge.last_period };
        let to = Progression::new(&incoming.anchor, &incoming.map, delay_ns)?.boundary()? as f64;
        // The spacing sets the deadlines; the clamp and the lateness check take a real local period:
        // a lone clock owed just before the boundary has a spacing of a few microseconds, which as
        // its period would fault the port on any scheduling delay (review r2, B1), so it takes the
        // dropped run's own period. Two or more clocks take that period too, but never more than
        // twice the spacing, so the clamp (half a period after the clock before) never moves an
        // evenly spaced deadline; their spacing exceeds half the span's smallest period anyway.
        let spacing = (to - from) / count as f64;
        let period = if !(spacing.is_finite() && spacing >= 1.0) {
            period
        } else if count == 1 {
            period.max(spacing)
        } else {
            period.clamp(spacing, 2.0 * spacing)
        };
        Some(Bridge { count, sent: 0, from, to: to.max(from), period, first_period, last_period, read_ns: now_ns })
    }

    /// A running span: when it republishes this run's progression (the same transport epoch, rates,
    /// speed, loop, plan and compensation, with a presentation mapping, at or after the anchor in
    /// the same lap), it times every crossing not yet sent.
    fn respan(&mut self, span: &AppliedEvent) {
        if self.republished_by(span) {
            self.anchor = *span;
            self.approximate = false;
        }
    }

    /// `span` republishes this run's progression: the same transport epoch, rates, speed, loop, plan
    /// and compensation, with a presentation mapping, at or after the anchor in the same lap.
    fn republished_by(&self, span: &AppliedEvent) -> bool {
        let a = &self.anchor;
        let origin = |e: &AppliedEvent| Progression::new(e, &self.map, 0).map(|prog| prog.origin());
        span.host_ns.is_some()
            && (span.epoch, span.speed, span.looped, span.sample_rate, span.device_rate, span.plan, span.compensation)
                == (a.epoch, a.speed, a.looped, a.sample_rate, a.device_rate, a.plan, a.compensation)
            && span.output_frame >= a.output_frame
            && origin(span).zip(origin(a)).is_some_and(|(s, a)| s >= a)
    }

    /// The deadline and period of the last tick this run still has to send before its end (its end
    /// set by a record), if any: its own last crossing, else the last clock of its bridge.
    fn last_tick(&self, delay_ns: i64) -> Option<(u64, f64)> {
        let b = &self.bridge;
        let bridged = (b.left() > 0).then(|| (b.deadline(b.count - 1).ceil().max(0.0) as u64, b.period));
        if !self.end.is_finite() {
            return bridged;
        }
        let Some(prog) = self.prog(0) else { return bridged };
        let last = prog.first_crossing_at_or_after(self.end).saturating_sub(1);
        if last < self.k {
            return bridged;
        }
        self.tick(last, delay_ns).map(|(deadline, period, _)| (deadline, period)).or(bridged)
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

    /// The newest run a record continues from: the newest that is not only a canceled run's bridge
    /// ([`Run::bridge_only`]), else the newest.
    fn latest(&self) -> Option<&Run> {
        (0..self.len).rev().filter_map(|i| self.get(i)).find(|r| !r.bridge_only()).or_else(|| self.back())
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

    /// The first run (in order) with clocks of its bridge left: the one whose bridge clock the port
    /// sends next.
    fn bridging_mut(&mut self) -> Option<&mut Run> {
        let index = (0..self.len).find(|&i| self.get(i).is_some_and(|r| r.bridge.left() > 0))?;
        self.slots[(self.head + index) % RUNS].as_mut()
    }

    /// Keep the runs in order, each as `f` returns it (with its index), dropping those it maps to
    /// `None`. In place, so it never allocates.
    fn retain_map(&mut self, mut f: impl FnMut(usize, Run) -> Option<Run>) {
        let len = self.len;
        for i in 0..len {
            if let Some(run) = self.pop_front().and_then(|run| f(i, run)) {
                self.push_back(run);
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.len == 0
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

/// One port's clock state.
#[derive(Default)]
pub(super) struct PortClock {
    runs: Runs,
    /// The next idle grid index this port sends, once it joined the grid.
    idle: Option<i64>,
    /// Idle ticks only before this deadline: a scheduled start's preparation boundary.
    idle_until: Option<u64>,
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
    /// A recovery is under way (ADR 0066 section 6): a crossing of a continuing run could not be
    /// sent by its grid deadline; it lasts, across any later continuing record, until a crossing is
    /// sent whose mandated deadline is its grid deadline.
    recovering: bool,
    /// The lag behind its grid of the last recovery or catch-up tick sent (its send less its grid
    /// deadline plus its run's constant lateness), and at how many consecutive such ticks it grew
    /// ([`LAG_GROWTH`]).
    lag: Option<u64>,
    growing: u32,
    /// The lowest such lag since the recovery or catch-up began (the balance rule, [`LAG_GROWTH`]).
    lag_low: Option<u64>,
    /// The runs ran out at their own end (a loop end) while the transport plays, with nothing ending
    /// them (no Stop or jump): the clock runs on, only no crossing is queued until the wrap's record
    /// arrives (it often arrives after the lap's last tick went). The constant lateness of the last
    /// run, for the run that continues it ([`Sender::clock_carry`]).
    ran_out: Option<u64>,
}

impl PortClock {
    /// Cancel every unsent tick: the runs, the idle position and limit. The spacing history stays,
    /// so whatever follows keeps the bound after the last tick sent.
    pub(super) fn cancel(&mut self) {
        self.runs.clear();
        self.ran_out = None;
        self.idle = None;
        self.idle_until = None;
        self.last_cross = None;
        self.start_gap = None;
        self.recovering = false;
        self.lag = None;
        self.growing = 0;
        self.lag_low = None;
    }

    /// A running tick is in progress: the current run sent a tick, or a run waits behind one that
    /// follows a running receiver. Runs queued behind a fresh run that has sent nothing, with no
    /// running tick since the receiver stopped (a Pattern start's waiting clock with its Start's run
    /// behind it, or a continuation), are future runs: the idle tail before that fresh run's
    /// boundary goes on (ADR 0043 amendment 2026-12-10, point 1; judging round 1 of M1, finding 1).
    pub(super) fn running(&self) -> bool {
        let Some(front) = self.runs.front() else { return false };
        let fresh = !front.started && !front.continuous && !front.carried && self.last_cross.is_none();
        front.started || front.bridge.sent > 0 || (self.runs.len > 1 && !fresh)
    }

    /// The current run (the next running tick the port sends belongs to it) was ended by a record
    /// that stops or jumps (its deadlines capped at that record's boundary), or its next tick is a
    /// clock of its bridge (the span before its own record): its remaining crossings are owed before
    /// any transport message ([`Sender::owed_tick`]).
    pub(super) fn current_ended(&self) -> bool {
        self.current().is_some_and(|(run, ..)| (run.cap.is_some() && !run.awaits) || run.bridge.left() > 0)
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
        if let Some(done) = done.as_ref().filter(|d| self.runs.is_empty() && d.started && d.cap.is_none() && !d.end.is_infinite()) {
            self.ran_out = Some(done.offset);
        }
        if let (Some(done), Some(next)) = (done, self.runs.front_mut()) {
            if next.bridge_only() {
                // It numbers nothing: what the exhausted run reached passes through it.
                next.k = done.k;
                next.catch_up = done.catch_up;
                next.offset = done.offset;
            } else if next.continuous {
                if !next.renumbered {
                    next.k = next.k.max(done.k);
                }
                next.catch_up |= done.catch_up;
                next.offset = next.offset.max(done.offset);
            } else if next.carried {
                next.offset = next.offset.max(done.offset);
            }
        }
        self.idle_until = None;
    }

    /// The current run (the first one with a bridge clock or a crossing left: a bridge's clocks go
    /// first), the crossing it sends next, and what a continuous run takes over from the runs before
    /// it ([`Self::promote`]): whether it catches up, and its constant lateness.
    fn current(&self) -> Option<(&Run, i64, bool, u64)> {
        let (mut reached, mut catch_up, mut offset) = (i64::MIN, false, 0);
        for run in self.runs.iter() {
            if run.bridge_only() {
                // A canceled run's bridge clocks go in their turn. It numbers nothing: what the runs
                // before it reached passes over it to the runs behind it. (One whose last clock went
                // is never queued here: the send that took it promotes it at once.)
                if run.bridge.left() > 0 {
                    return Some((run, run.k, catch_up || run.catch_up, offset.max(run.offset)));
                }
                continue;
            }
            let (k, c, o) = if run.continuous {
                (if run.renumbered { run.k } else { run.k.max(reached) }, run.catch_up || catch_up, run.offset.max(offset))
            } else if run.carried {
                (run.k, run.catch_up, run.offset.max(offset))
            } else {
                (run.k, run.catch_up, run.offset)
            };
            if run.bridge.left() > 0 || !run.exhausted_at(k) {
                return Some((run, k, c, o));
            }
            (reached, catch_up, offset) = (k, c, o);
        }
        None
    }

    /// Queue `run` behind the others. With the queue full the newest run queued is dropped first,
    /// but not its clocks (ADR 0066 section 6, the run limit): those it would still send before
    /// `run`'s frame, with any bridge it carried, become `run`'s bridge ([`Run::bridge_into`]),
    /// never a bunched or reordered tick. A drop is counted in `counts.bridged`; one whose clocks
    /// could not be counted or timed is a reported preparation gap (`counts.gaps`).
    fn queue(&mut self, mut run: Run, delay_ns: i64, now_ns: u64, counts: &mut super::Counts) {
        self.ran_out = None;
        if self.runs.len == RUNS
            && let Some(dropped) = self.runs.pop_back()
        {
            // The incoming run was numbered against the dropped one; one that began at a
            // discontinuity started a numbering of its own, which the incoming run continues. A
            // canceled run's bridge numbers nothing: the incoming run was numbered against the run
            // before it, still queued ([`Runs::latest`]).
            run.renumbered = !dropped.bridge_only() && (!dropped.continuous || dropped.renumbered);
            counts.bridged += 1;
            match dropped.bridge_into(&run, delay_ns, now_ns) {
                Some(bridge) => run.bridge = bridge,
                None => counts.gaps += 1,
            }
        }
        self.runs.push_back(run);
    }

    /// The spacing floor of a new run's first tick: half a period after the last tick sent, and
    /// after the last tick a queued run still has to send before its end (the replaced run's unsent
    /// ticks at a jump: review must-fix 4).
    fn floor(&self, delay_ns: i64) -> Option<f64> {
        let sent = self.last.map(|(d, per)| d as f64 + per / 2.0);
        let owed = self.runs.iter().filter_map(|r| r.last_tick(delay_ns)).map(|(d, per)| d as f64 + per / 2.0);
        sent.into_iter().chain(owed).reduce(f64::max)
    }

    /// A Pattern start's Start was sent: the running clock its device waited with (the runs before
    /// the first run awaiting that Start) ends; the awaited run takes over.
    pub(super) fn end_waiting(&mut self) {
        if self.runs.iter().any(|r| r.awaits) {
            while self.runs.front().is_some_and(|r| !r.awaits) {
                self.runs.pop_front();
            }
        }
    }

    /// The constant lateness the newest run carries (a continuous or carried run takes the
    /// lateness of the runs before it).
    fn lateness(&self) -> u64 {
        self.runs
            .iter()
            .filter(|r| !r.bridge_only())
            .fold(self.ran_out.unwrap_or(0), |o, r| if r.continuous || r.carried { r.offset.max(o) } else { r.offset })
    }

    /// The clock runs on: a run that is neither ended by a Stop or jump (capped at its boundary) nor
    /// waiting for its start message.
    fn live(&self) -> bool {
        self.ran_out.is_some() || self.runs.iter().any(|r| !r.awaits && r.cap.is_none())
    }
}

impl Tick {
    /// A running crossing (not an idle grid tick).
    pub(super) fn is_running(&self) -> bool {
        self.idle.is_none()
    }
}

/// A tick due on a port.
#[derive(Clone, Copy, Debug)]
pub(super) struct Tick {
    pub(super) deadline: u64,
    /// Its grid deadline: `deadline` before the clamp of a continuing run moved it
    /// ([`Sender::clamped`]); a recovery's lag is measured from it ([`LAG_GROWTH`]).
    grid: u64,
    /// When it may be sent: its deadline, or later while it is held until half a period after the
    /// last tick's actual send (minor lateness never bunches two ticks: review item 5).
    pub(super) due: u64,
    period: f64,
    /// Its lateness tolerance: its own local period, or for a bridge clock the local period of the
    /// crossing it stands for ([`Bridge::tolerance`]).
    tolerance: f64,
    idle: Option<i64>,
    /// A running tick's device frame.
    frame: Option<u64>,
    /// Its run is catching up after a late start.
    catch_up: bool,
    /// Its run's constant lateness ([`Run::offset`]): it is due this long after its deadline.
    offset: u64,
    /// Its run is timed through a mapping lent by an earlier record.
    approximate: bool,
    /// The first tick of a carried run ([`Run::carried`]): held at least half a period after the
    /// previous tick by send time, its deadline spacing to it not checked.
    jump: bool,
    /// Its run's constant lateness grows at this tick ([`Run::grow`]).
    grow: bool,
    /// ADR 0066 section 6: the tick belongs to a recovery, with its mandated send deadline (the later
    /// of its clamped deadline and its recovery deadline), from which its lateness is measured.
    mandated: Option<u64>,
    /// Sending it ends the recovery: its mandated deadline is its grid deadline.
    ends_recovery: bool,
    /// A clock of a run's bridge ([`Bridge`]), not one of its own crossings.
    bridge: bool,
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
            // The last run, run out at its loop end with nothing ending it, stays until a record
            // takes over: the wrap's record carries the clock on from it, and a record that comes
            // first (Cycle off, a tempo adoption that leaves the playhead past the loop end, so no
            // wrap follows) continues it as any continuing record does, from the crossing it
            // reached. Dropping it left such a record nothing to continue, and the running clock
            // stopped for good with no fault (#804).
            if playing && p.clock.runs.len == 1 && p.clock.runs.front().is_some_and(Run::waits_for_wrap) {
                break;
            }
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
        // The current run (one behind exhausted runs is promoted at the next preparation): a clock of
        // its bridge first (never held by its own unsent start: it belongs to the span before), then
        // its own crossings.
        let run = p.clock.current().filter(|(r, ..)| !r.awaits || r.bridge.left() > 0).and_then(|(r, k, catch_up, offset)| {
            let bridge = r.bridge_tick();
            let (deadline, period, frame) = match bridge {
                Some((deadline, period)) => (deadline, period, None),
                None => r.tick(k, delay).map(|(deadline, period, frame)| (deadline, period, Some(frame)))?,
            };
            let tolerance = if bridge.is_some() { r.bridge.tolerance(r.bridge.sent) } else { period };
            // While a Pattern start's Start is unsent, the running clock its device waits with sends
            // no crossing after that Start (a crossing within a frame's rounding of it goes just
            // before it); its later crossings end with that Start ([`PortClock::end_waiting`]).
            let deadline = match p.bar_start {
                Some(start) if deadline > start.saturating_add(BAR_START_SLACK_NS) => return None,
                Some(start) => deadline.min(start),
                None => deadline,
            };
            let own = bridge.is_none();
            let tick = Tick {
                deadline,
                grid: deadline,
                due: deadline,
                period,
                tolerance,
                idle: None,
                frame,
                catch_up: catch_up && own,
                offset,
                approximate: r.approximate,
                jump: own && r.carried && !r.started,
                grow: own && r.grow && !r.started,
                mandated: None,
                ends_recovery: false,
                bridge: !own,
            };
            // The grid deadline before this tick's, under the same progression: the bridge's previous
            // clock (one spacing before its first), or the run's own previous crossing.
            Some(if own {
                let g_prev = r.tick(k.saturating_sub(1), delay).map(|(d, ..)| d as f64);
                Self::clamped(p, tick, g_prev, r.read_ns, !r.continuous && !r.started)
            } else {
                let b = &r.bridge;
                let g_prev = b.deadline(b.sent) - (b.to - b.from) / b.count as f64;
                Self::clamped(p, tick, Some(g_prev), b.read_ns, false)
            })
        });
        let idle = p.clock.idle.filter(|_| self.idle_eligible(i)).and_then(|j| {
            let deadline = self.grid.deadline(j, delay)?;
            p.clock.idle_until.is_none_or(|until| deadline < until).then(|| Tick {
                deadline,
                grid: deadline,
                due: deadline,
                period: self.grid.period_ns(j),
                tolerance: self.grid.period_ns(j),
                idle: Some(j),
                frame: None,
                catch_up: false,
                offset: 0,
                approximate: false,
                jump: false,
                grow: false,
                mandated: None,
                ends_recovery: false,
                bridge: false,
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
            // Held half this tick's own period after the last send (the clamp's spacing).
            if tick.catch_up || tick.jump || tick.deadline as f64 >= last as f64 + half {
                at.saturating_add((tick.period / 2.0).ceil() as u64)
            } else {
                0
            }
        });
        // The first running tick after a Start or Continue goes at least the minimum preparation
        // lead after that message's actual send (review round 3, must-fix 1); a catching-up run
        // absorbs the extra lateness.
        let gap = match (tick.idle, p.clock.start_gap) {
            (None, Some(sent)) => sent.saturating_add(MIN_LEAD_NS.unsigned_abs()),
            _ => 0,
        };
        let due = tick.mandated.unwrap_or(tick.deadline.saturating_add(tick.offset)).max(hold).max(gap);
        Some(Tick { due, ..tick })
    }

    /// ADR 0066 section 6, the clamp and the recovery, for a running tick on port `p` (`tick` as its
    /// grid gives it; `g_prev` the grid deadline of the crossing before it under the same
    /// progression, `read_ns` when the record that gave it was read, `first_of_jump` the first
    /// crossing of a run that began at a discontinuity, which keeps ADR 0043's rules). Every crossing
    /// of a run that continues the run before it (a Tempo, Basis, speed or loop run, or a bridge),
    /// and every later crossing of a run that began at a discontinuity, is due at its clamped
    /// deadline: never earlier than half its own local period after the last tick sent (across a
    /// slowdown the new, longer one), and, while the last tick sent was ahead of its grid,
    /// never later than twice the larger. A crossing that cannot be sent by its grid deadline (its
    /// clamped deadline, or the time its record was read, is later) begins a recovery; during it each
    /// crossing has a mandated deadline, the later of its clamped deadline and its recovery deadline
    /// (the previous crossing's actual send plus the minimum spacing, not before the record was
    /// read), from which its lateness is measured. The first crossing whose mandated deadline is its
    /// grid deadline ends it. A run catching up after a late start keeps its own rule.
    fn clamped(p: &super::Port, tick: Tick, g_prev: Option<f64>, read_ns: u64, first_of_jump: bool) -> Tick {
        let Some((d_prev, p_prev)) = p.clock.last.filter(|_| !tick.catch_up && !first_of_jump && !tick.jump) else { return tick };
        let grid = tick.deadline as f64;
        // Half this crossing's own local period: across a slowdown the new, longer one (ADR 0066 limit
        // (b) as ruled 2026-12-12: recovery clocks at most twice the NEW rate), never half the old
        // shorter period. The send spacing below and the hold ([`Self::next_tick`]) take the same.
        let low = d_prev as f64 + tick.period / 2.0;
        // The lag of the last tick sent against its grid under this tick's progression.
        let g_prev = g_prev.unwrap_or(d_prev as f64);
        let ahead = (d_prev as f64) < g_prev;
        let mut clamped = grid.max(low);
        if ahead {
            clamped = clamped.min(d_prev as f64 + 2.0 * p_prev.max(tick.period));
        }
        let deadline = clamped.ceil() as u64;
        // Send times carry the run's constant lateness after a late start; deadlines do not.
        let grid_send = tick.deadline.saturating_add(tick.offset);
        let behind = deadline > tick.deadline || read_ns > grid_send;
        if !(p.clock.recovering || behind) {
            return Tick { deadline, ..tick };
        }
        let spacing = p.clock.sent_at.map_or(0, |at| at.saturating_add((tick.period / 2.0).ceil() as u64));
        let recovery = spacing.max(read_ns);
        let mandated = recovery.max(deadline.saturating_add(tick.offset));
        Tick { deadline, mandated: Some(mandated), ends_recovery: recovery <= grid_send && deadline == tick.deadline, ..tick }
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
        // observations lapsed while transit is stopped (the stream paused or stalled, or its
        // presentation mapping went stale). It is no fault (coordinator ruling C, review S3): the
        // grid falls back to host time from this crossing, converted through the last observation
        // (its instant is kept, so this tick goes as computed and the next one period after it),
        // and returns to the device's frames at the next observation ([`Self::clock_observation`]).
        let ahead = u64::try_from(delay.saturating_neg().max(0)).unwrap_or(0);
        if let Some(j) = tick.idle
            && self.grid.frame(j).is_some_and(|frame| {
                let rate = self.grid.observation().map_or(0, |o| u64::from(o.device_rate));
                self.grid.expired(frame, SPAN_REACH, ahead.saturating_mul(rate) / 1_000_000_000 + 1)
            })
        {
            // The earliest crossing a port still has to send keeps its instant.
            let latch = self.grid_latch(now_ns).min(j);
            self.grid.retire_device(latch);
        }
        let Some(p) = self.ports.get_mut(i) else { return false };
        // The first tick of a catching-up run after its start: what [`CATCH_UP`] compressed ticks
        // (each held half a period, rounded up, after the one before) cannot absorb of its lateness
        // becomes the run's constant lateness (review round 3, ruling 2).
        let first = tick.idle.is_none() && p.clock.start_gap.is_some() && tick.catch_up;
        let offset = if first {
            let absorbed = f64::from(CATCH_UP) * (tick.period - (tick.period / 2.0).ceil());
            (now_ns.saturating_sub(tick.deadline) as f64 - absorbed).max(0.0).ceil() as u64
        } else if tick.grow {
            // A carried run whose first crossing had passed when its record was observed: the
            // constant lateness grows to this tick's send (at least half a period after the
            // previous one and not before the present), so no compressed tick follows.
            tick.offset.max(now_ns.saturating_sub(tick.deadline))
        } else {
            tick.offset
        };
        // Lateness counts from the deadline plus the run's constant lateness; during a recovery
        // from the tick's mandated deadline (ADR 0066 section 6).
        let late_by = now_ns.saturating_sub(tick.mandated.unwrap_or(tick.deadline.saturating_add(offset))) as f64;
        // A run catching up after a late start: its ticks are held apart by send time (above), and
        // neither its deadlines' spacing to the last tick before it (an idle tick sent while the
        // start was late) nor its lateness faults it (review round 2, must-fix 3).
        let spaced = tick.catch_up || tick.jump || p.clock.last.is_none_or(|(d, per)| tick.deadline as f64 >= d as f64 + per.min(tick.period) / 2.0);
        let apart = p.clock.sent_at.zip(p.clock.last).is_none_or(|(at, (_, per))| (now_ns.saturating_sub(at)) as f64 >= per.min(tick.period) / 2.0);
        let too_late = !tick.catch_up && late_by >= tick.tolerance;
        // A recovery or catch-up measures lateness from the actual sends: it faults instead when its
        // lag behind the grid has grown at [`LAG_GROWTH`] consecutive crossings (it cannot keep up).
        let tracked = tick.idle.is_none() && (tick.mandated.is_some() || tick.catch_up);
        let lag = now_ns.saturating_sub(tick.grid.saturating_add(offset));
        let growing = match p.clock.lag {
            Some(before) if tracked && lag > before => p.clock.growing + 1,
            _ => 0,
        };
        let low = match p.clock.lag_low {
            Some(low) if tracked => low.min(lag),
            _ => lag,
        };
        // The balance bound is the tick's lateness tolerance: a bridge clock's is the local period of the
        // crossing it stands for (D11), never its spacing period.
        let falling_behind = growing >= LAG_GROWTH || (tracked && lag as f64 > low as f64 + tick.tolerance);
        if !spaced || !apart || too_late || beyond || falling_behind {
            if too_late && tick.tolerance > 0.0 {
                p.counts.missed += (late_by / tick.tolerance).floor() as u64;
            }
            p.counts.behind += u64::from(falling_behind && !(too_late || beyond));
            self.fault_port(i);
            if falling_behind && let Some(p) = self.ports.get_mut(i) {
                p.behind_fault = Some(p.counts.faults);
            }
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
        if (first && offset > 0) || (tick.grow && offset > tick.offset) {
            p.counts.late_runs += 1;
            p.counts.late_run_ns = offset;
        }
        p.clock.last = Some((tick.deadline, tick.period));
        p.clock.sent_at = Some(now_ns);
        p.clock.lag = tracked.then_some(lag);
        p.clock.growing = growing;
        p.clock.lag_low = tracked.then_some(low);
        if tick.idle.is_none() {
            p.clock.recovering = tick.mandated.is_some() && !tick.ends_recovery;
        }
        if let Some(j) = tick.idle {
            p.clock.idle = Some(j + 1);
            p.clock.last_cross = None;
        } else if tick.bridge {
            // A bridge clock: its run's own crossings and start are untouched. Its instant is its
            // deadline less the output delay (an evenly spaced clock has no session position).
            if let Some(run) = p.clock.runs.bridging_mut() {
                run.bridge.sent += 1;
            }
            p.clock.last_cross = Some((i128::from(tick.deadline) - i128::from(delay)) * FX + i128::from(offset) * FX);
            p.clock.idle = None;
            while p.clock.runs.len > 1 && p.clock.runs.front().is_some_and(Run::exhausted) {
                p.clock.promote();
            }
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
    /// record's Stop is due), whether or not it has sent a tick: a start, locate, wrap or stop never
    /// cancels clocks of a played span, whose crossings before the record's frame (and any bridge
    /// they carry) are sent first, their transport byte waiting behind them (ADR 0066 section 6;
    /// [`Sender::owed_tick`]). Only a run whose start messages are still unsent is canceled whole
    /// (every record but a span cancels an unsent start: review item 7). Runs of earlier records
    /// behind the current one keep their crossings up to this record (review round 2: two records
    /// closer together than the record lead each keep theirs). `carry`: a wrap or playing locate
    /// that continues this port's clock ([`Self::clock_carry`]): it ends the runs at its frame like
    /// a Basis does, never superseding them whole.
    pub(super) fn clock_record(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, carry: bool) {
        let Some(p) = self.ports.get_mut(i) else { return };
        if !p.config.clock {
            return;
        }
        let delay = p.config.delay_ns();
        let jump = !carry && matches!(event.kind, AppliedKind::Start | AppliedKind::Locate | AppliedKind::Wrap);
        let cap = (jump || !event.playing)
            .then(|| Progression::new(event, map, delay).filter(|_| event.settled).and_then(|prog| prog.boundary()))
            .flatten();
        if jump || !event.playing {
            p.clock.ran_out = None;
        }
        // A run whose transport start is unsent is canceled: every run when the current one awaits
        // (the runs behind it continue it), else the runs queued last that await. Their crossings
        // were never to be counted before that start; a bridge one carries is of the span before
        // it and stays, owed before anything of this record ([`Run::into_bridge`]).
        let len = p.clock.runs.len;
        let unsent = p.clock.runs.front().is_some_and(|r| r.awaits);
        let cut = if unsent { 0 } else { len - (0..len).rev().take_while(|&i| p.clock.runs.get(i).is_some_and(|r| r.awaits)).count() };
        if unsent {
            p.clock.idle_until = None;
        }
        p.clock.runs.retain_map(|index, run| if index < cut { Some(run) } else { run.into_bridge() });
        // Every other run ends at the record's frame, whether or not it has sent a tick: a jump
        // never cancels clocks of a played span (ADR 0066 section 6).
        p.clock.runs.for_each(|run| {
            if let Some(at) = run.prog(delay).map(|prog| prog.position_at_frame(event.output_frame)) {
                run.end = run.end.min(at);
            }
            if let Some(cap) = cap {
                run.cap = Some(run.cap.map_or(cap, |c| c.min(cap)));
            }
        });
    }

    /// Every run of port `i` ends at output frame `frame` (crossings at or after the position each
    /// run's progression presents there belong to a later record), nothing canceled: the run a
    /// replanned start just began, before the Tempo run that continues it (ADR 0066 section 6).
    pub(super) fn clock_end_at(&mut self, i: usize, frame: u64) {
        let Some(p) = self.ports.get_mut(i) else { return };
        p.clock.runs.for_each(|run| {
            if let Some(at) = run.prog(0).map(|prog| prog.position_at_frame(frame)) {
                run.end = run.end.min(at);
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

    /// ADR 0066 section 6, a run settled in place: a settled Basis record that republishes the
    /// newest run's own progression (its plan, compensation, epoch, rates, speed and loop, with a
    /// presentation mapping, in the same lap: [`Run::republished_by`]) while port `i` holds no start
    /// or recovery work is taken as a running span of that run, not as a new run. It changes no
    /// deadline: the run was timed from its record's progression, which this one repeats, now
    /// measured (the settling record that follows every adoption, ADR 0043 installment 1d). Work
    /// held from an unsettled record (`Plan::Unsettled`, an unsent start or recovery) is never
    /// settled here: its port's plan sends the record down the replan path. Whether it settled.
    pub(super) fn clock_settles(&mut self, i: usize, event: &AppliedEvent) -> bool {
        let Some(p) = self.ports.get_mut(i) else { return false };
        let holds = matches!(
            p.plan,
            Plan::Queued | Plan::Waiting { .. } | Plan::WaitingForBar | Plan::Outside | Plan::NoPresentation | Plan::Unsettled { .. }
        );
        let settles = event.kind == AppliedKind::Basis
            && event.settled
            && event.playing
            && p.config.clock
            && !holds
            && p.clock.runs.back().is_some_and(|run| !run.awaits && run.cap.is_none() && run.end > f64::NEG_INFINITY && run.republished_by(event));
        if settles {
            p.clock.runs.for_each(|run| run.respan(event));
        }
        settles
    }

    /// A start sequence was scheduled at `boundary` for crossing `k` of `event`: the run that follows
    /// it (behind the runs still sending, else at once). `awaits`: a transport port's run, whose ticks
    /// wait for its Start or Continue to go out and catch up if they go late (an initial start, a
    /// restart or a recovery alike, within [`CATCH_UP`]). `initial`: a fresh start with the receiver
    /// stopped; only such a start, with no running clock and no Stop owed, lets idle ticks go on
    /// before the boundary.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn clock_begin(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, k: i64, boundary: i64, awaits: bool, initial: bool) {
        let stop_owed = self.queued_stop(i).is_some();
        let now = self.readout;
        let Some(p) = self.ports.get_mut(i) else { return };
        if !p.config.clock {
            return;
        }
        let mut run = Run::new(*event, Arc::clone(map), k, false);
        run.awaits = awaits;
        run.catch_up = awaits;
        p.clock.hold = false;
        let from_stopped = initial && !stop_owed && !p.running && !p.clock.running() && p.clock.last_cross.is_none();
        let delay = p.config.delay_ns();
        p.clock.queue(run, delay, now, &mut p.counts);
        p.clock.idle_until = from_stopped.then(|| u64::try_from(boundary).unwrap_or(0));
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
    pub(super) fn clock_continue(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, now_ns: u64) {
        let Some(p) = self.ports.get(i) else { return };
        if !p.config.clock {
            return;
        }
        let Some(latest) = p.clock.runs.latest() else { return };
        if latest.reports_wrap(event, map, p.config) {
            return self.clock_wrapped(i, event, map, now_ns);
        }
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
        run.read_ns = now_ns;
        if let Some(p) = self.ports.get_mut(i) {
            let delay = p.config.delay_ns();
            p.clock.queue(run, delay, now_ns, &mut p.counts);
        }
    }

    /// A Tempo record while port `i`'s clock runs (ADR 0066 section 6): the musical position is
    /// continuous at the record's frame, so the clock numbers straight on. The Tempo run's first
    /// crossing is the first crossing the run before had not reached at the record's frame (under
    /// that run's own progression), never re-derived from the record's rounded position; crossing
    /// `k` is then model tick `40 k` of the record's map, with no shift. Crossings the runs before
    /// already sent (ahead, under a negative Delay) stay sent and counted, and the clamp times the
    /// ones after them ([`Self::clamped`]). A record with no presentation mapping continues through
    /// the mapping of the run before it, approximately; with none to borrow the port faults.
    pub(super) fn clock_tempo(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, now_ns: u64) {
        let Some(p) = self.ports.get(i) else { return };
        if !p.config.clock {
            return;
        }
        let Some(latest) = p.clock.runs.latest() else { return };
        if latest.reports_wrap(event, map, p.config) {
            return self.clock_wrapped(i, event, map, now_ns);
        }
        let (anchor, approximate) = match event.host_ns {
            Some(_) => (*event, false),
            None => match latest.lend(event) {
                Some(lent) => (lent, true),
                None => return self.fault_port(i),
            },
        };
        let Some(before) = latest.prog(0) else { return };
        let k = before.first_crossing_at_or_after(before.position_at_frame(event.output_frame));
        let mut run = Run::new(anchor, Arc::clone(map), k, true);
        run.approximate = approximate;
        run.read_ns = now_ns;
        if let Some(p) = self.ports.get_mut(i) {
            let delay = p.config.delay_ns();
            p.clock.queue(run, delay, now_ns, &mut p.counts);
        }
    }
}
