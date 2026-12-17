//! How a port's clock takes an applied record ([`super`]): every run ended at the record's frame
//! (a jump or stop capping it), the run a start sequence begins, a span or a settling record
//! retiming the runs in place, and a continuing record (Basis, speed, loop or Tempo) continuing them.

use super::*;
use crate::player::midi_out::sync::timing::position_f;

/// How far, in output frames, a Wrap record's frame may lie from the predicted one and still
/// confirm the prediction: the callback presents the loop start on a whole frame, the prediction
/// rounds the loop end's exact frame.
const CONFIRM_FRAMES: u64 = 1;

impl Sender {
    /// ADR 0043 amendment 2026-12-09, items 3 and 9 (#804): a settled, playing Wrap record with a
    /// presentation mapping confirms port `i`'s prediction ([`Run::predicted`]) when it is the wrap
    /// predicted: the same loop, rates, speed, plan and compensation, at the loop start, its output
    /// frame within [`CONFIRM_FRAMES`] of the predicted one. The record becomes the run's anchor (its
    /// unsent crossings are timed from it; sent ones stay sent) and nothing else happens, as main
    /// does for a Pattern wrap while the device runs. Whether it confirmed.
    pub(in super::super) fn clock_confirms(&mut self, i: usize, event: &AppliedEvent) -> bool {
        let Some(p) = self.ports.get_mut(i) else { return false };
        let last = p.clock.runs.len.saturating_sub(1);
        let Some(run) = p.clock.runs.get_mut(last).filter(|r| r.predicted) else { return false };
        let a = &run.anchor;
        let wrap = event.kind == AppliedKind::Wrap && event.settled && event.playing && event.host_ns.is_some();
        let same = (event.looped, event.sample_rate, event.device_rate, event.speed, event.plan, event.compensation)
            == (a.looped, a.sample_rate, a.device_rate, a.speed, a.plan, a.compensation);
        let at_start = event.looped.is_some_and(|r| position_f(event) == r.start as f64);
        if !(wrap && same && at_start && event.output_frame.abs_diff(a.output_frame) <= CONFIRM_FRAMES) {
            return false;
        }
        run.anchor = *event;
        run.predicted = false;
        run.approximate = false;
        true
    }

    /// Any other record (not a span) while port `i`'s prediction is unconfirmed: the prediction is
    /// removed first, the record then takes main's path unchanged, and the Clocks it sent stand
    /// ([`PortClock::unpredict`]).
    pub(in super::super) fn clock_unpredict(&mut self, i: usize, event: &AppliedEvent) {
        if let Some(p) = self.ports.get_mut(i) {
            p.clock.unpredict(event.playing && event.kind != AppliedKind::Start);
        }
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
    pub(in super::super) fn clock_record(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, carry: bool) {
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
    pub(in super::super) fn clock_end_at(&mut self, i: usize, frame: u64) {
        let Some(p) = self.ports.get_mut(i) else { return };
        p.clock.runs.for_each(|run| {
            if let Some(at) = run.prog(0).map(|prog| prog.position_at_frame(frame)) {
                run.end = run.end.min(at);
            }
        });
    }

    /// A running span for port `i`: the runs of its progression are timed from it (it ends no run and
    /// plans nothing).
    pub(in super::super) fn clock_span(&mut self, i: usize, span: &AppliedEvent) {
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
    pub(in super::super) fn clock_settles(&mut self, i: usize, event: &AppliedEvent) -> bool {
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
    pub(in super::super) fn clock_begin(
        &mut self,
        i: usize,
        event: &AppliedEvent,
        map: &Arc<TempoMap>,
        k: i64,
        boundary: i64,
        awaits: bool,
        initial: bool,
    ) {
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
    pub(in super::super) fn clock_continue(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, now_ns: u64) {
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
    pub(in super::super) fn clock_tempo(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, now_ns: u64) {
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
