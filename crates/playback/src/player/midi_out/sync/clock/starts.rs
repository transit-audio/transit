//! How a running clock begins without a start sequence of its own, and what crosses an output
//! worker's end ([`super`]): a Clock-only port's start and the Clock-only rule a Pattern start's
//! waiting clock also uses, a carried run at a Pattern wrap or playing locate, a Pattern start's
//! awaited run, and the idle grid's carry from one worker to the next.

use super::*;

/// The rounding slack, nanoseconds, between a crossing's exact instant under a replanned record and
/// the instant the run that sent it recorded ([`PortClock::last_cross`]): well under any period.
const MIN_SENT_SLACK_NS: u64 = 1_000;

impl Sender {
    /// A Clock-only port's start for `event` (no transport byte): its first crossing at or after
    /// the record's position whose deadline is at or after `earliest` (a preparation lead later when
    /// `prepared`: a Resync's newly prepared crossing) and keeps the spacing bound after the port's
    /// last tick and after the last tick the run it replaces still sends; a skipped crossing is a
    /// preparation gap. Idle ticks end one running period before it (on a fresh start, `initial`).
    /// No crossing before the lap ends: nothing until the next record.
    pub(in super::super) fn clock_only_start(
        &mut self,
        i: usize,
        event: &AppliedEvent,
        map: &Arc<TempoMap>,
        earliest: i64,
        prepared: bool,
        initial: bool,
    ) {
        self.set_plan(i, Plan::Running);
        if self.clock_run_from(i, event, map, earliest, prepared, initial, None).is_none() {
            self.set_plan(i, Plan::NoPresentation);
        }
    }

    /// Begin a run for `event` by the Clock-only rule of [`Self::clock_only_start`], without a
    /// transport byte and without changing the port's plan; `before`: no run when its first crossing
    /// would go after that deadline (a Pattern start's Start, which the waiting device's running clock
    /// never follows). `None` without a presentation mapping; otherwise whether a run was begun.
    #[allow(clippy::too_many_arguments)]
    pub(in super::super) fn clock_run_from(
        &mut self,
        i: usize,
        event: &AppliedEvent,
        map: &Arc<TempoMap>,
        earliest: i64,
        prepared: bool,
        initial: bool,
        before: Option<i64>,
    ) -> Option<bool> {
        let p = self.ports.get(i)?;
        let delay = p.config.delay_ns();
        let floor = p.clock.floor(delay);
        let prog = Progression::new(event, map, delay)?;
        let lap_end = prog.lap_end();
        let natural = prog.first_crossing_on_or_after(prog.origin());
        // From the crossing before the position presented at `earliest` (a Resync's record may be
        // seconds old), never before the record's own.
        let near = prog.position_at(earliest).map_or(natural, |p| prog.first_crossing_at_or_after(p).saturating_sub(1));
        for k in (natural.max(near)..).take(64) {
            let s = prog.crossing(k);
            if lap_end != Samples::MAX && on_or_after(s, lap_end as f64) {
                return Some(false);
            }
            let deadline = prog.deadline_f(s)?;
            if before.is_some_and(|b| deadline > b.saturating_add(BAR_START_SLACK_NS as i64)) {
                return Some(false);
            }
            let period = prog.period_at_crossing(k);
            let need = if prepared { earliest.saturating_add(prog.lead_at_crossing(k)) } else { earliest };
            if deadline >= need && floor.is_none_or(|f| deadline as f64 >= f) {
                // A skipped crossing is a preparation gap, unless every crossing skipped lies at or
                // before the last running crossing the port sent (a waiting clock replanned behind
                // the run that already sent them: #784, related defect (k)).
                let sent_already =
                    self.ports.get(i).and_then(|p| p.clock.last_cross).zip(Progression::new(event, map, 0)).is_some_and(|(last, exact)| {
                        exact.instant_fx(exact.crossing(k - 1)).is_some_and(|before| before <= last + i128::from(MIN_SENT_SLACK_NS) * FX)
                    });
                if k > natural
                    && !sent_already
                    && let Some(p) = self.ports.get_mut(i)
                {
                    p.counts.gaps += 1;
                }
                self.clock_begin(i, event, map, k, deadline - period.ceil() as i64, false, initial);
                return Some(true);
            }
        }
        Some(false)
    }

    /// The clock of port `i` runs on (a run neither ended by a Stop or jump nor waiting for its
    /// start message).
    pub(in super::super) fn clock_live(&self, i: usize) -> bool {
        self.ports.get(i).is_some_and(|p| p.config.clock && p.clock.live())
    }

    /// A Pattern wrap or playing locate (ADR 0043 amendment 2026-12-09 (2), item 3, "At a
    /// discontinuity with no transport byte"): the clock of port `i` continues as a carried run
    /// anchored on `event` from the first crossing at or after its position (back on transit's
    /// crossing grid: a tempo edit's shift does not carry across it), with the constant lateness of
    /// the runs before it ([`Run::carried`]); if that crossing's deadline plus the lateness has
    /// passed at `now_ns`, the lateness grows at its first tick ([`Run::grow`]). A record with no
    /// presentation mapping borrows the last run's, approximately. Runs that ran out at the lap's
    /// end ([`PortClock::ran_out`]) are continued all the same; with no clock running at all, the
    /// clock begins by the Clock-only rule.
    pub(in super::super) fn clock_carry(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, now_ns: u64) {
        let Some(p) = self.ports.get(i) else { return };
        if !p.config.clock {
            return;
        }
        if p.clock.runs.is_empty() && p.clock.ran_out.is_none() {
            let _ = self.clock_run_from(i, event, map, now_ns as i64, false, false, None);
            return;
        }
        let (anchor, approximate) = match (event.host_ns, p.clock.runs.back()) {
            (Some(_), _) => (*event, false),
            (None, Some(latest)) => match latest.lend(event) {
                Some(lent) => (lent, true),
                None => return self.fault_port(i),
            },
            (None, None) => return self.fault_port(i),
        };
        let lateness = p.clock.lateness();
        let Some(prog) = Progression::new(&anchor, map, p.config.delay_ns()) else { return };
        let k = prog.first_crossing_on_or_after(prog.origin());
        let grow = prog.deadline_f(prog.crossing(k)).is_some_and(|d| i128::from(d) + i128::from(lateness) < i128::from(now_ns));
        let mut run = Run::new(anchor, Arc::clone(map), k, false);
        run.carried = true;
        run.grow = grow;
        // The lateness it continues with (merged again at its promotion, should the runs before it
        // still change theirs): also that of runs that already ran out ([`PortClock::ran_out`]).
        run.offset = lateness;
        run.approximate = approximate;
        if let Some(p) = self.ports.get_mut(i) {
            let delay = p.config.delay_ns();
            p.clock.queue(run, delay, now_ns, &mut p.counts);
        }
    }

    /// ADR 0043 amendment 2026-12-09, items 3 and 9 ("a wrap is as predictable as a local start";
    /// #804): while Pattern port `i`'s device runs and its latest run has sent the last crossing of
    /// its lap (it ends at its loop end, nothing ending it), the next lap's carried run is queued
    /// ahead of the wrap's record, as [`Self::clock_carry`] builds it from that record (a port with a negative Delay only): anchored on
    /// a Wrap at the loop start presented at the frame presenting the loop end (through the run's
    /// own mapping), unconfirmed ([`Run::predicted`]) until that record matches it
    /// ([`Self::clock_confirms`]). A negative Delay beyond the record lead is then honored at the
    /// wrap. Only one prediction is queued at a time.
    pub(in super::super) fn clock_predict(&mut self, i: usize, now_ns: u64) {
        #[cfg(test)]
        if self.no_prediction {
            return;
        }
        let playing = self.playing();
        let stop = self.queued_stop(i).is_some();
        let Some(p) = self.ports.get_mut(i) else { return };
        let pattern = p.config.clock && p.config.transport && !p.config.song_position;
        // A Delay of zero or more never puts a Clock before the wrap's presentation, which its record
        // reaches first: main's path is enough there.
        let ahead = p.config.delay_ns() < 0;
        if !(playing && pattern && ahead && p.running && !stop && p.bar_start.is_none() && !matches!(p.plan, Plan::Fault { .. })) {
            return;
        }
        let Some(latest) = p.clock.runs.back().filter(|r| !r.predicted && !r.awaits && r.exhausted() && r.waits_for_wrap()) else { return };
        let (Some(range), Some(prog)) = (latest.anchor.looped, latest.prog(0)) else { return };
        let frame = prog.frame_exact(range.end as f64).round().max(0.0) as u64;
        let Some(host) = prog.presented_at(frame) else { return };
        let a = latest.anchor;
        let mut position = a.position;
        position.sample = range.start;
        position.fraction = 0;
        let anchor = AppliedEvent {
            kind: AppliedKind::Wrap,
            action: None,
            epoch: a.epoch.wrapping_add(1),
            position,
            output_frame: frame,
            host_ns: Some(host),
            ..a
        };
        let (map, approximate, lateness, delay) = (Arc::clone(&latest.map), latest.approximate, p.clock.lateness(), p.config.delay_ns());
        let Some(prog) = Progression::new(&anchor, &map, delay) else { return };
        let k = prog.first_crossing_on_or_after(prog.origin());
        let grow = prog.deadline_f(prog.crossing(k)).is_some_and(|d| i128::from(d) + i128::from(lateness) < i128::from(now_ns));
        let mut run = Run::new(anchor, map, k, false);
        run.carried = true;
        run.predicted = true;
        run.grow = grow;
        run.offset = lateness;
        run.approximate = approximate;
        run.read_ns = now_ns;
        p.clock.queue(run, delay, now_ns, &mut p.counts);
    }

    /// A continuing record that reports a wrap in its own block ([`Run::wrapped_into`]: Cycle
    /// turned off at the wrap, a tempo adopted in the wrap's block): the port's clock goes on as a
    /// Wrap record would have it (#804): a Pattern port's continues ([`Self::clock_carry`]); a
    /// Clock-only port's restarts by the Clock-only rule, as at its wraps. A Song Position port,
    /// which a wrap repositions with transport bytes, is left as it was before this correction:
    /// this record continues nothing for it.
    pub(in super::super) fn clock_wrapped(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, now_ns: u64) {
        let Some(p) = self.ports.get(i) else { return };
        match (p.config.transport, p.config.song_position) {
            (true, true) => {}
            (true, false) => self.clock_carry(i, event, map, now_ns),
            (false, _) => {
                self.cancel_recovery(i);
                self.start(i, event, map, now_ns as i64, now_ns, false, false);
            }
        }
    }

    /// A Pattern start's Start was queued for crossing `k` of `event`: the run it starts goes behind
    /// the running clock the device waits with (never clearing it), its ticks waiting for that Start
    /// and catching up if it goes late (as [`Self::clock_begin`]'s transport runs do). The waiting
    /// clock ends before the bar line's crossing: that crossing is the device's step 1, the first
    /// Clock after the Start. A Start too late for its lead goes at once, and the bar line's
    /// crossing can then lie within [`BAR_START_SLACK_NS`] of it; as a crossing of the waiting clock
    /// it would go just before the Start, and the device would count the next crossing as step 1.
    /// Each run is cut where ITS OWN progression stands at the output frame presenting the bar
    /// line's crossing, as [`Self::clock_record`] trims runs at a record's frame: a run of the lap
    /// or span before a wrap or playing locate stands past its own end there and keeps every
    /// crossing it still owes (a jump never cancels clocks of a played span, ADR 0066 section 6).
    pub(in super::super) fn clock_await(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, k: i64) {
        let now = self.readout;
        let Some(p) = self.ports.get_mut(i) else { return };
        if !p.config.clock {
            return;
        }
        if let Some(frame) = Progression::new(event, map, 0).map(|prog| prog.frame_exact(prog.crossing(k))) {
            p.clock.runs.for_each(|run| {
                if let Some(at) = run.prog(0).map(|prog| prog.position_at_frame_f(frame)) {
                    run.end = run.end.min(at - HALF_SAMPLE);
                }
            });
        }
        let mut run = Run::new(*event, Arc::clone(map), k, false);
        run.awaits = true;
        run.catch_up = true;
        p.clock.hold = false;
        let delay = p.config.delay_ns();
        p.clock.queue(run, delay, now, &mut p.counts);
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

    /// After a Resync while stopped, the port's idle ticks resume at a newly prepared crossing.
    pub(in super::super) fn clock_prepare_idle(&mut self, i: usize) {
        if let Some(p) = self.ports.get_mut(i) {
            p.clock.idle = None;
            p.clock.prepare = true;
            p.clock.hold = false;
        }
    }
}
