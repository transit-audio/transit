//! MIDI clock for the transport sender (ADR 0043 section 5; slice 2): 24 pulses per quarter note
//! (F8) to every output port whose Clock is on, while transit plays and, with Idle clock, while it
//! is stopped.
//!
//! **Running clock.** Each applied record is an anchor of the applied progression. While transit
//! plays, a port's ticks are the crossings `q_k = k / 24` (model tick `40 k` from bar 1) of the
//! anchor's own tempo map, at their exact fractional session positions, each rounded once to the
//! first device frame at or after it and then to host time through the record's presentation
//! mapping, plus Main's compensation A and the port's output delay ([`super::timing`]). Every
//! deadline is computed from its anchor, never by adding rounded intervals, so nothing accumulates.
//! A port has one current run (the crossings of one anchor, ended at the session position where a
//! later record takes over) and at most one run waiting behind it. A record trims the current run at
//! its own output frame: a Stop, a natural end or a count-in park end it there (the receiver gets
//! no tick past its boundary); a running locate or cycle wrap ends it at the jump, and the
//! transport sender's start sequence names the crossing the new run begins at: Start then the first
//! Clock at q=0, or Song Position, Continue then the first Clock at the chosen sixteenth's crossing,
//! each a preparation lead after the transport message, so no Clock falls between Stop and Continue
//! (or Stop and Start). A Basis, speed or loop record continues the run under its own anchor from
//! the crossing after the last one the previous anchor reached. A Clock-only port sends no
//! transport byte: its run begins at the first crossing at or after the record's position that keeps
//! the spacing bound after its last tick (a skipped crossing is a preparation gap).
//!
//! **Idle clock.** While transit is stopped a port with Clock and Idle clock on sends tempo-only
//! ticks on one grid shared by every port, in host nanoseconds (H), each port adding its own delay:
//! exact fractional instants in fixed point ([`FX`] units per ns), each deadline rounded up once.
//! The grid is seeded at its first use at the worker's readout, its first tick one period later;
//! a port joins at the grid's next future crossing without moving it. The tempo is the host's idle
//! tempo ([`Sender::set_idle_tempo`]: the session tempo at the stopped position); a new tempo takes
//! effect at the next tick: that tick keeps its deadline and the new period applies from it. At a
//! Stop the grid is seeded again from the last running crossing's exact compensated instant, so the
//! next idle tick follows one idle period after it. A scheduled start ends the port's idle ticks
//! before its preparation boundary (the Start or Continue's deadline; for a Clock-only port one
//! running period before its first tick), so no idle tick falls between Start and the first
//! running tick. While transit plays, a port whose receiver is held stopped sends nothing.
//!
//! **Faults.** A tick whose deadline is closer than half the smaller of the two local periods to
//! the previous admitted tick, a tick a whole period late, two ticks sent closer than half that
//! period by their actual send times, or a failed send fault the port as every sync fault does:
//! its unsent ticks are canceled and it stays silent (idle included) until a fresh applied start or
//! an explicit Resync. A Clock-only port's fault sends no transport byte.
//!
//! Nothing here allocates: the runs hold the record and a shared reference to its tempo map.

use super::timing::{CLOCK_TICKS, FX, Progression};
use super::{Message, Outcome, Plan, Sender, Wire};
use crate::player::applied::{AppliedEvent, AppliedKind};
use std::sync::Arc;
use transit_time::{Samples, TempoMap};

/// The crossings of one applied record.
pub(super) struct Run {
    anchor: AppliedEvent,
    map: Arc<TempoMap>,
    /// The next crossing to send.
    k: i64,
    /// Crossings at or after this session position belong to a later record.
    end: f64,
    /// It continues the run before it: it never sends a crossing that run reached.
    continuous: bool,
    /// A tick of it was sent.
    started: bool,
}

impl Run {
    fn new(anchor: AppliedEvent, map: Arc<TempoMap>, k: i64, continuous: bool) -> Self {
        let end = match anchor.looped {
            Some(range) if anchor.position.sample < range.end => range.end as f64,
            _ => f64::INFINITY,
        };
        Self { anchor, map, k, end, continuous, started: false }
    }

    fn progression(&self, delay_ns: i64) -> Option<Progression<'_>> {
        Progression::new(&self.anchor, &self.map, delay_ns)
    }

    /// Crossing `k`'s deadline and local period, while it belongs to this run and can be timed.
    fn tick(&self, k: i64, delay_ns: i64) -> Option<(u64, f64)> {
        let prog = self.progression(delay_ns)?;
        let s = prog.crossing(k);
        if s >= self.end {
            return None;
        }
        let deadline = prog.deadline_f(s)?;
        Some((u64::try_from(deadline).unwrap_or(0), prog.period_at_tick(k.saturating_mul(CLOCK_TICKS))))
    }

    /// Every crossing of this run has been sent (or none can be timed: no progression).
    fn exhausted(&self) -> bool {
        self.progression(0).is_none_or(|prog| prog.crossing(self.k) >= self.end)
    }
}

/// One port's clock state.
#[derive(Default)]
pub(super) struct PortClock {
    run: Option<Run>,
    next: Option<Run>,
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
    /// The exact compensated instant of the last running tick sent, for the running-to-idle handoff.
    last_cross: Option<i128>,
}

impl PortClock {
    /// Cancel every unsent tick: the runs, the idle position and limit. The spacing history stays,
    /// so whatever follows keeps the bound after the last tick sent.
    pub(super) fn cancel(&mut self) {
        self.run = None;
        self.next = None;
        self.idle = None;
        self.idle_until = None;
        self.last_cross = None;
    }

    /// A running tick is in progress (its run sent a tick, or one waits behind a started run).
    pub(super) fn running(&self) -> bool {
        self.run.as_ref().is_some_and(|r| r.started) || self.next.is_some()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Segment {
    j: i64,
    fx: i128,
    period: i128,
}

/// The shared idle grid.
#[derive(Default)]
pub(super) struct Grid {
    seg: Option<Segment>,
    /// The segment before the latest tempo change, for a port still behind it.
    prev: Option<Segment>,
    bpm: Option<f64>,
}

/// One clock period at `bpm`, in [`FX`] units, rounded down (so an exact crossing is never pushed
/// past its whole nanosecond).
fn period_fx(bpm: f64) -> Option<i128> {
    if !(bpm.is_finite() && bpm > 0.0) {
        return None;
    }
    let micro = (bpm * 1e6).round() as i128;
    (micro > 0).then(|| 60 * 1_000_000_000 * FX * 1_000_000 / (24 * micro))
}

impl Grid {
    fn segment(&self, j: i64) -> Option<Segment> {
        match (self.seg, self.prev) {
            (Some(s), _) if j >= s.j => Some(s),
            (Some(_), Some(p)) if j >= p.j => Some(p),
            _ => None,
        }
    }

    fn instant(&self, j: i64) -> Option<i128> {
        self.segment(j).map(|s| s.fx + i128::from(j - s.j) * s.period)
    }

    fn deadline(&self, j: i64, delay_ns: i64) -> Option<u64> {
        let at = self.instant(j)?;
        let ns = at.div_euclid(FX) + i128::from(at.rem_euclid(FX) != 0) + i128::from(delay_ns);
        Some(u64::try_from(ns).unwrap_or(0))
    }

    fn period_ns(&self, j: i64) -> f64 {
        self.segment(j).map_or(0.0, |s| s.period as f64 / FX as f64)
    }

    /// The first index of the current segment whose instant is after `target`.
    fn first_after(&self, target: i128) -> Option<i64> {
        let s = self.seg?;
        let n = if target < s.fx { 0 } else { (target - s.fx) / s.period + 1 };
        Some(s.j + i64::try_from(n).unwrap_or(i64::MAX - s.j))
    }

    /// Seed the grid at the exact instant `fx` (index 0), with the current tempo: `None` without
    /// one, otherwise whether the grid moved.
    fn seed(&mut self, fx: i128) -> Option<bool> {
        let period = self.bpm.and_then(period_fx)?;
        let seg = Segment { j: 0, fx, period };
        let moved = self.seg != Some(seg);
        if moved {
            self.seg = Some(seg);
            self.prev = None;
        }
        Some(moved)
    }
}

/// A tick due on a port.
#[derive(Clone, Copy, Debug)]
pub(super) struct Tick {
    pub(super) deadline: u64,
    period: f64,
    idle: Option<i64>,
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
        let Some(period) = period_fx(bpm) else { return };
        if self.grid.bpm == Some(bpm) {
            return;
        }
        self.grid.bpm = Some(bpm);
        let Some(seg) = self.grid.seg else { return };
        if seg.period == period {
            return;
        }
        let first = self.grid.first_after(i128::from(now_ns) * FX).unwrap_or(seg.j);
        let latch = self.ports.iter().filter_map(|p| p.clock.idle).fold(first, i64::max);
        let Some(fx) = self.grid.instant(latch) else { return };
        if latch > seg.j {
            self.grid.prev = Some(seg);
        }
        self.grid.seg = Some(Segment { j: latch, fx, period });
    }

    /// The port may send idle ticks now (before any start's boundary, which [`Self::next_tick`]
    /// applies): Clock and Idle clock on, active and open, not faulted, owing no Stop, not held
    /// after a reconnection, an idle tempo known, and either transit stopped or a start scheduled
    /// whose first tick is still to come.
    fn idle_eligible(&self, i: usize) -> bool {
        let Some(p) = self.ports.get(i) else { return false };
        let started = p.clock.run.as_ref().is_some_and(|r| r.started) || p.clock.next.is_some();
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
            && (!self.playing() || p.clock.run.is_some())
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
        while p.clock.run.as_ref().is_some_and(Run::exhausted) {
            let reached = p.clock.run.take().map_or(i64::MIN, |r| r.k);
            match p.clock.next.take() {
                Some(mut next) => {
                    if next.continuous {
                        next.k = next.k.max(reached);
                    }
                    p.clock.run = Some(next);
                }
                None => p.clock.idle_until = None,
            }
        }
        if p.clock.run.is_none() {
            p.clock.idle_until = None;
        }
        let delay = p.config.delay_ns();
        if p.clock.run.is_none()
            && !playing
            && let Some(seed) = p.clock.last_cross.take()
        {
            // The running-to-idle handoff: the next idle tick one idle period after the last running
            // crossing, never at or before the port's Stop or its last tick. Another port already
            // on the grid rejoins the moved grid at its next future crossing.
            let floor = [queued_stop, p.clock.last.map(|(d, _)| d)].into_iter().flatten().max().unwrap_or(0);
            if let Some(moved) = self.grid.seed(seed) {
                let target = (i128::from(floor) - i128::from(delay)) * FX;
                p.clock.idle = self.grid.first_after(target).map(|j| j.max(1));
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
            p.clock.idle = self.grid.first_after((i128::from(at) - i128::from(delay)) * FX).map(|j| j.max(1));
            p.clock.prepare = false;
        }
    }

    /// Port `i`'s next tick, if any: its running crossing, or its idle crossing before any start's
    /// boundary, whichever is earlier.
    pub(super) fn next_tick(&self, i: usize) -> Option<Tick> {
        let p = self.ports.get(i)?;
        if !(p.hosted && p.active && p.open && p.config.clock) || p.sticky_stop || matches!(p.plan, Plan::Fault { .. }) {
            return None;
        }
        let delay = p.config.delay_ns();
        let current = p.clock.run.as_ref().filter(|r| !r.exhausted());
        let run = match current {
            Some(r) => r.tick(r.k, delay),
            // The run behind an exhausted one (promoted at the next preparation).
            None => p.clock.next.as_ref().and_then(|n| {
                let reached = p.clock.run.as_ref().map_or(i64::MIN, |r| r.k);
                n.tick(if n.continuous { n.k.max(reached) } else { n.k }, delay)
            }),
        }
        .map(|(deadline, period)| Tick { deadline, period, idle: None });
        let idle = p.clock.idle.filter(|_| self.idle_eligible(i)).and_then(|j| {
            let deadline = self.grid.deadline(j, delay)?;
            p.clock.idle_until.is_none_or(|until| deadline < until).then(|| Tick { deadline, period: self.grid.period_ns(j), idle: Some(j) })
        });
        match (run, idle) {
            (Some(r), Some(i)) => Some(if i.deadline < r.deadline { i } else { r }),
            (r, i) => r.or(i),
        }
    }

    /// The earliest tick due at `now_ns` on a port owing no Stop, with its port.
    pub(super) fn due_tick(&self, now_ns: u64) -> Option<(usize, Tick)> {
        (0..self.ports.len())
            .filter_map(|i| self.next_tick(i).map(|t| (i, t)))
            .filter(|(_, t)| t.deadline <= now_ns)
            .min_by_key(|(i, t)| (t.deadline, *i))
    }

    /// The earliest tick deadline of any port (`Some(0)` when a port is to join the idle grid now).
    pub(super) fn next_tick_deadline(&self) -> Option<u64> {
        let joining = (0..self.ports.len()).any(|i| self.idle_eligible(i) && self.ports.get(i).is_some_and(|p| p.clock.idle.is_none()));
        if joining {
            return Some(0);
        }
        (0..self.ports.len()).filter_map(|i| self.next_tick(i)).map(|t| t.deadline).min()
    }

    /// Send port `i`'s due tick `tick` at `now_ns` through `send`, after the spacing and lateness
    /// checks (any of them faults the port instead). Returns whether the port's state changed
    /// beyond an ordinary successful tick (a fault or a failed send).
    pub(super) fn send_tick(&mut self, i: usize, tick: Tick, now_ns: u64, send: &mut dyn FnMut(&Wire) -> Outcome) -> bool {
        let Some(p) = self.ports.get_mut(i) else { return false };
        let late_by = now_ns.saturating_sub(tick.deadline) as f64;
        let spaced = p.clock.last.is_none_or(|(d, per)| tick.deadline as f64 >= d as f64 + per.min(tick.period) / 2.0);
        let apart = p.clock.sent_at.zip(p.clock.last).is_none_or(|(at, (_, per))| (now_ns.saturating_sub(at)) as f64 >= per.min(tick.period) / 2.0);
        if !spaced || !apart || late_by >= tick.period {
            if late_by >= tick.period && tick.period > 0.0 {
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
        p.clock.last = Some((tick.deadline, tick.period));
        p.clock.sent_at = Some(now_ns);
        if let Some(j) = tick.idle {
            p.clock.idle = Some(j + 1);
            p.clock.last_cross = None;
        } else {
            if p.clock.run.as_ref().is_none_or(Run::exhausted)
                && let Some(mut next) = p.clock.next.take()
            {
                if next.continuous {
                    next.k = next.k.max(p.clock.run.as_ref().map_or(i64::MIN, |r| r.k));
                }
                p.clock.run = Some(next);
            }
            if let Some(run) = &mut p.clock.run {
                p.clock.last_cross = run.progression(0).and_then(|prog| prog.instant_fx(prog.crossing(run.k)));
                run.k += 1;
                run.started = true;
            }
            p.clock.idle = None;
        }
        self.prepare_clock(i, now_ns);
        false
    }

    /// A record arrives for port `i`: the current run ends at the record's output frame (a run that
    /// sent nothing yet is superseded whole by a start, locate or wrap), and a run waiting behind it
    /// is dropped.
    pub(super) fn clock_record(&mut self, i: usize, event: &AppliedEvent) {
        let Some(p) = self.ports.get_mut(i) else { return };
        if !p.config.clock {
            return;
        }
        let delay = p.config.delay_ns();
        let jump = matches!(event.kind, AppliedKind::Start | AppliedKind::Locate | AppliedKind::Wrap);
        match &mut p.clock.run {
            // A run that sent nothing yet is superseded whole by a jump; otherwise it ends here (a
            // continuation takes over from the crossing after the last it reaches).
            Some(run) if run.started || !jump => {
                if let Some(at) = run.progression(delay).map(|prog| prog.position_at_frame(event.output_frame)) {
                    run.end = run.end.min(at);
                }
            }
            _ => {
                p.clock.run = None;
                p.clock.idle_until = None;
            }
        }
        p.clock.next = None;
    }

    /// A transport port's start sequence was scheduled at `boundary` for crossing `k` of `event`: the
    /// run that follows it (behind a run still sending, else at once); idle ticks only before the
    /// boundary.
    pub(super) fn clock_begin(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, k: i64, boundary: i64) {
        let Some(p) = self.ports.get_mut(i) else { return };
        if !p.config.clock {
            return;
        }
        let run = Run::new(*event, Arc::clone(map), k, false);
        p.clock.hold = false;
        if p.clock.run.as_ref().is_some_and(|r| r.started) {
            p.clock.next = Some(run);
        } else {
            p.clock.run = Some(run);
            p.clock.idle_until = Some(u64::try_from(boundary).unwrap_or(0));
        }
    }

    /// A Basis, speed or loop record while port `i`'s clock runs: the run continues under the
    /// record's anchor from its first crossing at or after the record's position (never one the
    /// previous anchor reached).
    pub(super) fn clock_continue(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>) {
        let Some(p) = self.ports.get_mut(i) else { return };
        if !p.config.clock || p.clock.run.is_none() {
            return;
        }
        let Some(prog) = Progression::new(event, map, 0) else { return };
        let k = prog.first_crossing_at_or_after(prog.origin());
        p.clock.next = Some(Run::new(*event, Arc::clone(map), k, true));
    }

    /// A Clock-only port's start for `event` (no transport byte): its first crossing at or after
    /// the record's position whose deadline is at or after `earliest` (a preparation lead later when
    /// `prepared`: a Resync's newly prepared crossing) and keeps the spacing bound after the port's
    /// last tick; a skipped crossing is a preparation gap. Idle ticks end one running period before
    /// it. No crossing before the lap ends: nothing until the next record.
    pub(super) fn clock_only_start(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, earliest: i64, prepared: bool) {
        let Some(p) = self.ports.get(i) else { return };
        let delay = p.config.delay_ns();
        let floor = p.clock.last.map(|(d, per)| d as f64 + per / 2.0);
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
            let period = prog.period_at_tick(k.saturating_mul(CLOCK_TICKS));
            let need = if prepared { earliest.saturating_add(prog.lead_at_tick(k.saturating_mul(CLOCK_TICKS))) } else { earliest };
            if deadline >= need && floor.is_none_or(|f| deadline as f64 >= f) {
                if k > natural
                    && let Some(p) = self.ports.get_mut(i)
                {
                    p.counts.gaps += 1;
                }
                return self.clock_begin(i, event, map, k, deadline - period.ceil() as i64);
            }
        }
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
