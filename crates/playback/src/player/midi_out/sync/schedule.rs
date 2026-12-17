//! How the transport sender reacts to one applied record and schedules a start sequence (ADR 0043
//! section 5): the per-port reaction ([`Sender::react`]) and the start sequence ([`Sender::start`]),
//! with the clock run each start sequence begins (slice 2, [`super::clock`]).

use super::timing::{MAX_SPP, Progression, position_f};
use super::{Message, Plan, Sender};
use crate::player::applied::{AppliedEvent, AppliedKind};
use std::sync::Arc;
use transit_time::TempoMap;

impl Sender {
    pub(super) fn react(&mut self, i: usize, previous: Option<&AppliedEvent>, event: &AppliedEvent, map: &Arc<TempoMap>, now_ns: u64) {
        let Some(p) = self.ports.get(i) else { return };
        if !p.active || !p.sends() {
            return;
        }
        if let Plan::Fault { after } = p.plan {
            // Only a fresh applied start recovers; the sticky Stop still goes first.
            if event.kind == AppliedKind::Start && event.playing && after.is_none_or(|a| event.publication > a) {
                self.set_plan(i, Plan::Idle);
                self.start(i, event, map, now_ns as i64, now_ns, true, false);
            }
            return;
        }
        if previous.is_some_and(|prev| prev.compensation != event.compensation) && self.sending(i) {
            self.fault_port(i);
            return;
        }
        if event.kind == AppliedKind::Span {
            // The same progression with the device clock map as fitted now: it ends no run and
            // plans nothing; the clock is timed from it.
            return self.clock_span(i, event);
        }
        // ADR 0043 amendment 2026-12-09, items 3 and 9 (#804): the wrap predicted ahead of its
        // record is confirmed in place; any other record removes the prediction first and takes
        // the path below unchanged.
        if self.clock_confirms(i, event) {
            return;
        }
        self.clock_unpredict(i, event);
        // The settling Basis record that follows an adoption, repeating the newest run's own
        // progression while nothing is held: that run is settled in place, as by a span (ADR 0066
        // section 6), so one tempo step makes one run, not two.
        if self.clock_settles(i, event) {
            return;
        }
        // The clock run ends at this record's frame; what follows it is planned below. A Pattern
        // wrap or playing locate continues it instead of superseding it.
        let carry = self.pattern_carries(i, event);
        self.clock_record(i, event, map, carry);
        let Some(p) = self.ports.get(i) else { return };
        let running = p.running;
        let delay = p.config.delay_ns();
        let pattern = p.config.transport && !p.config.song_position;
        // An unsettled record's compensation describes no plan it can be heard under: its boundary
        // is unknown, so a Stop it owes is due at once, as without a presentation mapping.
        let boundary = Progression::new(event, map, delay).and_then(|prog| prog.boundary()).filter(|_| event.settled);
        if !event.playing {
            // A Stop already queued at an earlier boundary (a locate's) stays: the receiver must not
            // run on past it.
            let queued = self.queued_stop(i).is_some();
            self.cancel_recovery(i);
            if running && !queued {
                self.enqueue(i, Message::Stop, boundary.unwrap_or(now_ns as i64), now_ns);
            }
            self.set_plan(i, Plan::Idle);
            return;
        }
        match event.kind {
            AppliedKind::Start | AppliedKind::Locate | AppliedKind::Wrap if pattern => self.pattern_jump(i, event, map, now_ns, boundary, carry),
            AppliedKind::Start | AppliedKind::Locate | AppliedKind::Wrap => {
                // A Stop still queued at an earlier jump's boundary stays where it is.
                let stop = self.queued_stop(i);
                self.cancel_recovery(i);
                let mut earliest = now_ns as i64;
                if let Some(at) = stop {
                    earliest = earliest.max(at as i64);
                } else if running {
                    let at = boundary.unwrap_or(now_ns as i64);
                    if !self.enqueue(i, Message::Stop, at, now_ns) {
                        return;
                    }
                    earliest = earliest.max(at);
                }
                self.start(i, event, map, earliest, now_ns, !running && event.kind == AppliedKind::Start, false);
            }
            AppliedKind::Rate | AppliedKind::Loop | AppliedKind::Basis => {
                // An unsent recovery (or a hold) was planned against the previous basis: keep the
                // boundary Stop, cancel the rest and plan again against this record, never before
                // the kept Stop. Without a presentation mapping only the Stop stays.
                let replan = matches!(
                    p.plan,
                    Plan::Queued | Plan::Waiting { .. } | Plan::WaitingForBar | Plan::Outside | Plan::NoPresentation | Plan::Unsettled { .. }
                );
                if replan {
                    // A Basis moves no progression, and a Loop record only retargets the loop: an
                    // unsent start planned from an earlier record (a start, locate or wrap) is
                    // replanned from that record under this record's basis (and loop), so its
                    // position (a Pattern start's bar line, a Song Position start's sixteenth) is
                    // the jump's own, not this record's later one, and it keeps its kind (review of
                    // the loop-start fix, N1). A Rate record while a Pattern start waits replans it
                    // too, keeping its kind, but from the Rate record itself (the progression changes
                    // speed there): ADR 0043 amendment 2026-12-10, point 2.
                    let rate = pattern && event.kind == AppliedKind::Rate && event.host_ns.is_some();
                    let planned = match p.plan {
                        Plan::Queued | Plan::Waiting { .. } | Plan::WaitingForBar
                            if (rate || matches!(event.kind, AppliedKind::Basis | AppliedKind::Loop)) && event.host_ns.is_some() =>
                        {
                            p.start_from
                        }
                        _ => None,
                    };
                    let held = match p.plan {
                        Plan::Unsettled { initial, recovery, from } => Some((initial, recovery, from)),
                        _ => planned.filter(|(_, _, from)| from.host_ns.is_some()),
                    };
                    let stop = self.queued_stop(i);
                    self.cancel_recovery(i);
                    if pattern && self.clock_live(i) {
                        // The running clock a waiting Pattern device receives continues under this
                        // record, as a running port's does.
                        self.clock_continue(i, event, map, now_ns);
                    }
                    let earliest = stop.map_or(now_ns as i64, |at| (at as i64).max(now_ns as i64));
                    match held {
                        // The settlement of a held start: the record it was held from (not merely the
                        // record before this one: round 2 review), with the plan and the compensation
                        // now measured under it (the anchor is unchanged; only its compensation was
                        // unknown). It is planned as the same kind of start it was held or planned as
                        // (review R1): a Wrap or Locate restart is no recovery, so its first crossing
                        // is never skipped, only caught up.
                        Some((initial, recovery, from))
                            if event.kind == AppliedKind::Basis && event.settled && from.host_ns.is_some() && event.host_ns.is_some() =>
                        {
                            // Planned or held, the start was planned (or held) under an earlier
                            // record's map, which this one may have changed (amendment 2026-12-10,
                            // point 2; a hold too: review r1 of M1, N5).
                            let settled = AppliedEvent { plan: event.plan, compensation: event.compensation, settled: true, ..from };
                            self.reach(i, &from, event);
                            self.start(i, &settled, map, earliest, now_ns, initial, recovery);
                        }
                        // An unsettled Basis keeps holding from the same record.
                        Some((initial, recovery, from)) if event.kind == AppliedKind::Basis && !event.settled => {
                            self.reach(i, &from, event);
                            self.set_plan(i, Plan::Unsettled { initial, recovery, from });
                        }
                        // A Loop record: the start is replanned (or, unsettled, held) from the record
                        // it was planned from, with this record's plan, compensation and loop, as the
                        // same kind of start, while both see the same lap (a loop retargeted to end
                        // before the playhead leaves this record's lap unbounded but not the earlier
                        // record's: that case replans from this record, keeping the kind).
                        Some((initial, recovery, from)) if event.kind == AppliedKind::Loop && from.host_ns.is_some() && event.host_ns.is_some() => {
                            let looped = AppliedEvent {
                                plan: event.plan,
                                compensation: event.compensation,
                                settled: event.settled,
                                looped: event.looped,
                                ..from
                            };
                            let anchor = if lap_end(&looped) == lap_end(event) { looped } else { *event };
                            self.reach(i, &from, event);
                            self.start(i, &anchor, map, earliest, now_ns, initial, recovery);
                        }
                        // A Rate record while a Pattern start waits (planned or held): replanned (or
                        // held) from the Rate record as the same kind of start, bar lines before its
                        // position counting only as the bar line already planned, as under a Basis
                        // record (amendment 2026-12-10, point 2; review r1 of M1, N6).
                        Some((initial, recovery, _)) if rate => {
                            self.reach(i, event, event);
                            self.start(i, event, map, earliest, now_ns, initial, recovery);
                        }
                        // A song port's Rate (or a settled Basis with no presentation, or a Loop with
                        // none) replans from itself as a recovery; unsettled, it is held from itself.
                        _ => self.start(i, event, map, earliest, now_ns, false, true),
                    }
                } else {
                    // A running clock continues under this record's anchor.
                    self.clock_continue(i, event, map, now_ns);
                }
            }
            AppliedKind::Tempo => {
                // ADR 0066 section 6: the beat did not move, so a running clock numbers straight on
                // under the record's map. An unsent start (or a hold) is replanned from the Tempo
                // record itself, as the same kind of start: its old-map positions mean nothing under
                // the new map.
                let replan = matches!(
                    p.plan,
                    Plan::Queued | Plan::Waiting { .. } | Plan::WaitingForBar | Plan::Outside | Plan::NoPresentation | Plan::Unsettled { .. }
                );
                if replan {
                    let (kind, from) = match p.plan {
                        Plan::Unsettled { initial, recovery, from } => (Some((initial, recovery)), Some(from.publication)),
                        _ => (p.start_from.map(|(initial, recovery, _)| (initial, recovery)), p.start_from.map(|(_, _, from)| from.publication)),
                    };
                    let stop = self.queued_stop(i);
                    self.cancel_recovery(i);
                    if pattern && self.clock_live(i) {
                        self.clock_tempo(i, event, map, now_ns);
                    }
                    let earliest = stop.map_or(now_ns as i64, |at| (at as i64).max(now_ns as i64));
                    let (initial, recovery) = kind.unwrap_or((false, true));
                    // A Song start whose chosen sixteenth was presented before this record's
                    // boundary (its bytes are due a positive Delay after that): its deadline is the
                    // old progression's, which this record does not change. It is planned again
                    // from the record it was planned from, under that record's map, and its run
                    // ends at this record's frame, where the Tempo run continues it.
                    if !pattern && self.keep_song_start_before(i, event, earliest, now_ns, recovery) {
                        self.clock_end_at(i, event.output_frame);
                        self.clock_tempo(i, event, map, now_ns);
                        return;
                    }
                    // Otherwise the start keeps the crossing it chose (a Song start's sixteenth,
                    // sent late at once rather than moved to a later one), timed from the Tempo
                    // record.
                    let mut keep = false;
                    if let Some(port) = self.ports.get_mut(i)
                        && let Some((_, n)) = port.sixteenth.filter(|(of, _)| Some(*of) == from)
                    {
                        port.sixteenth = Some((event.publication, n));
                        keep = true;
                    }
                    self.reach(i, event, event);
                    self.start(i, event, map, earliest, now_ns, initial || keep, recovery);
                } else {
                    self.clock_tempo(i, event, map, now_ns);
                }
            }
            AppliedKind::Stop | AppliedKind::End | AppliedKind::CountIn | AppliedKind::Span => {}
        }
    }

    /// ADR 0066 section 6, an unsent Song start at a Tempo record `event`: when the start's chosen
    /// sixteenth lies before the position its own record's progression reaches at `event`'s frame
    /// (presented before the boundary, under the old map), plan it again from that record and map,
    /// keeping the sixteenth (sent late at once when its deadline has passed). Returns whether it did.
    fn keep_song_start_before(&mut self, i: usize, event: &AppliedEvent, earliest: i64, now_ns: u64, recovery: bool) -> bool {
        let Some(p) = self.ports.get(i) else { return false };
        let (Some((_, _, from)), Some(old)) = (p.start_from, p.start_map.clone()) else { return false };
        let Some((of, n)) = p.sixteenth.filter(|(of, _)| *of == from.publication) else { return false };
        if !from.settled || from.host_ns.is_none() || of != from.publication {
            return false;
        }
        let Some(prog) = Progression::new(&from, &old, 0) else { return false };
        if prog.sample(n) as f64 >= prog.position_at_frame(event.output_frame) {
            return false;
        }
        self.reach(i, &from, &from);
        self.start(i, &from, &old, earliest, now_ns, true, recovery);
        true
    }

    /// Port `i`'s unsent start is replanned (or held) from `from`, the record it was planned from
    /// (or, for a Rate record, from `event` itself), because of `event`: bar lines before `event`'s
    /// position count only as the bar line already planned when a Pattern start is planned from
    /// `from` ([`super::Port::reach`]).
    fn reach(&mut self, i: usize, from: &AppliedEvent, event: &AppliedEvent) {
        let origin = position_f(event);
        if let Some(port) = self.ports.get_mut(i) {
            let earlier = port.reach.filter(|(of, _)| *of == from.publication).map_or(origin, |(_, at)| at.max(origin));
            port.reach = Some((from.publication, earlier));
        }
    }

    pub(super) fn set_plan(&mut self, port: usize, plan: Plan) {
        if let Some(p) = self.ports.get_mut(port) {
            p.plan = plan;
        }
    }

    /// Schedule the start sequence for `event`'s position: no message before `earliest`; `initial`
    /// (a fresh applied start with the receiver stopped, or a start replanned before it went) may
    /// send late at the position itself (a Pattern start: on its bar line); otherwise a Pattern
    /// start (a recovery: a Resync while playing, or a replan of one, from a record that may be up
    /// to a span interval old) goes at the first bar line whose full lead fits after the present (ADR 0043
    /// amendment 2026-12-09 (2), item 4, rule 1a, which replaces installment 2b's interim rule of the
    /// first crossing at least 5 ms out). `recovery` is kept with the start for a later replan.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, earliest: i64, now_ns: u64, initial: bool, recovery: bool) {
        let Some(p) = self.ports.get_mut(i) else { return };
        p.start_from = Some((initial, recovery, *event));
        p.start_map = Some(Arc::clone(map));
        if !event.settled {
            // No deadline may be derived from an unmeasured compensation: hold the start until a
            // settled record (installment 1d, review finding 4). A Pattern start held afresh keeps
            // the bar line it waits for as its planned one; one replanned into a hold keeps the
            // bar line it was planned for.
            let fresh = !p.reach.is_some_and(|(from, _)| from == event.publication);
            if fresh && p.config.transport && !p.config.song_position {
                self.pattern_hold(i, event, map);
            }
            return self.set_plan(i, Plan::Unsettled { initial, recovery, from: *event });
        }
        let reach = p.reach.take().filter(|(from, _)| *from == event.publication).map(|(_, at)| at);
        let chosen = p.sixteenth.filter(|(from, _)| *from == event.publication).map(|(_, n)| n);
        let (song, delay, transport) = (p.config.song_position, p.config.delay_ns(), p.config.transport);
        let Some(prog) = Progression::new(event, map, delay) else { return self.set_plan(i, Plan::NoPresentation) };
        let Some(boundary) = prog.boundary() else { return self.set_plan(i, Plan::NoPresentation) };
        if !transport {
            // Clock only: no transport byte, the clock from a crossing that keeps the spacing bound.
            return self.clock_only_start(i, event, map, earliest, false, initial);
        }
        // A late initial start (its own crossing already past when its record is observed) is sent in
        // order and reported late, with the same transport bytes whether Clock is on or off (ADR 0043
        // section 5: "an external start that arrives too late is sent in order and reported late";
        // with Clock disabled "retain the transport ordering"); its run's ticks catch up from q=0
        // ([`super::clock`]; review round 2, must-fix 3).
        if !song {
            // Pattern: Start at the first bar line playback reaches ([`super::pattern`]).
            return self.pattern_start(i, event, map, earliest, now_ns, initial, reach);
        }
        if initial && let Some(n) = prog.aligned().filter(|n| (0..=MAX_SPP).contains(n)) {
            let at = prog.deadline(prog.sample(n)).unwrap_or(boundary) - prog.lead_ns(n);
            let queued = if n == 0 {
                self.enqueue(i, Message::Start, at, now_ns)
            } else {
                self.enqueue(i, Message::SongPosition(n as u16), at, now_ns) && self.enqueue(i, Message::Continue, at, now_ns)
            };
            if queued {
                self.set_plan(i, Plan::Queued);
                // The first Clock at the position's own crossing (six per sixteenth).
                self.clock_begin(i, event, map, n * 6, at, true, true);
            }
            return;
        }
        let origin = prog.origin();
        let lap_end = prog.lap_end();
        let before_bar_one = origin < 0.0;
        let (natural, earliest, reentry) = if before_bar_one {
            if lap_end <= 0 {
                // A cycle wholly before bar 1: the receiver stays stopped throughout.
                return self.set_plan(i, Plan::Outside);
            }
            let zero = prog.deadline(0).unwrap_or(boundary);
            (0, earliest.max(zero), Some(zero))
        } else {
            (prog.first_at_or_after(origin), earliest, None)
        };
        // A replan of an initial start from the record it was planned from (a Loop or Basis record
        // while it is unsent) keeps the sixteenth that start chose, sent at once and late when its
        // lead no longer fits, never moved to a later one (ADR 0043 amendment 2026-12-10, point 3;
        // judging round 1 of M1, finding 5), as the aligned start above keeps its own.
        let kept = chosen.filter(|&n| initial && reach.is_some() && n >= natural && n <= MAX_SPP && prog.sample(n) < lap_end);
        if let Some(n) = kept {
            let at = prog.deadline(prog.sample(n)).unwrap_or(boundary) - prog.lead_ns(n);
            // Never before a Stop still queued; a deadline already past goes at once, reported late.
            let at = if earliest > now_ns as i64 { at.max(earliest) } else { at };
            if self.enqueue(i, Message::SongPosition(n as u16), at, now_ns) && self.enqueue(i, Message::Continue, at, now_ns) {
                self.clock_begin(i, event, map, n * 6, at, true, initial);
                self.set_plan(i, Plan::Waiting { reentry });
            }
            return;
        }
        let near = prog.position_at(earliest).map_or(natural, |p| prog.first_at_or_after(p).saturating_sub(1));
        for n in (natural.max(near)..).take(64) {
            if n > MAX_SPP {
                return self.set_plan(i, Plan::Outside);
            }
            let sample = prog.sample(n);
            if sample >= lap_end {
                // No qualifying sixteenth before the lap ends: stopped for this lap.
                return self.set_plan(i, if before_bar_one { Plan::Outside } else { Plan::Waiting { reentry: None } });
            }
            let at = prog.deadline(sample).unwrap_or(boundary) - prog.lead_ns(n);
            if at >= earliest {
                let queued = self.enqueue(i, Message::SongPosition(n as u16), at, now_ns) && self.enqueue(i, Message::Continue, at, now_ns);
                if queued {
                    if let Some(p) = self.ports.get_mut(i) {
                        p.sixteenth = Some((event.publication, n));
                    }
                    self.clock_begin(i, event, map, n * 6, at, true, initial);
                    self.set_plan(i, Plan::Waiting { reentry });
                    if n > natural
                        && let Some(p) = self.ports.get_mut(i)
                    {
                        p.counts.gaps += 1;
                    }
                }
                return;
            }
        }
        self.set_plan(i, Plan::Waiting { reentry });
    }
}

/// The first position `e`'s lap does not reach (its loop end while it is before it), as
/// [`Progression::lap_end`] reads it.
fn lap_end(e: &AppliedEvent) -> transit_time::Samples {
    match e.looped {
        Some(range) if e.position.sample < range.end => range.end,
        _ => transit_time::Samples::MAX,
    }
}
