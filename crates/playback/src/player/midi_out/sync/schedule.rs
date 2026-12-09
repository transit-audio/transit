//! How the transport sender reacts to one applied record and schedules a start sequence (ADR 0043
//! section 5): the per-port reaction ([`Sender::react`]) and the start sequence ([`Sender::start`]),
//! with the clock run each start sequence begins (slice 2, [`super::clock`]).

use super::timing::{MAX_SPP, MIN_LEAD_NS, Progression};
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
        // The clock run ends at this record's frame; what follows it is planned below.
        self.clock_record(i, event, map);
        let Some(p) = self.ports.get(i) else { return };
        let running = p.running;
        let delay = p.config.delay_ns();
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
                let replan = matches!(p.plan, Plan::Queued | Plan::Waiting { .. } | Plan::Outside | Plan::NoPresentation | Plan::Unsettled { .. });
                if replan {
                    // A Basis moves no progression: an unsent start planned from an earlier record
                    // (a start, locate or wrap) is replanned from that record under this basis, so
                    // its position (a Pattern restart's q=0, a Song Position start's sixteenth) is
                    // the jump's own, not this record's later one.
                    let planned = match p.plan {
                        Plan::Queued | Plan::Waiting { .. } if event.kind == AppliedKind::Basis && event.host_ns.is_some() => p.start_from,
                        _ => None,
                    };
                    let held = match p.plan {
                        Plan::Unsettled { initial, recovery, from } => Some((initial, recovery, from)),
                        _ => planned.filter(|(_, _, from)| from.host_ns.is_some()),
                    };
                    let stop = self.queued_stop(i);
                    self.cancel_recovery(i);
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
                            let settled = AppliedEvent { plan: event.plan, compensation: event.compensation, settled: true, ..from };
                            self.start(i, &settled, map, earliest, now_ns, initial, recovery);
                        }
                        // An unsettled Basis keeps holding from the same record.
                        Some((initial, recovery, from)) if event.kind == AppliedKind::Basis && !event.settled => {
                            self.set_plan(i, Plan::Unsettled { initial, recovery, from });
                        }
                        // A Rate or Loop (or a settled Basis with no presentation) replans from itself
                        // as a recovery; unsettled, it is held from itself.
                        _ => self.start(i, event, map, earliest, now_ns, false, true),
                    }
                } else {
                    // A running clock continues under this record's anchor.
                    self.clock_continue(i, event, map);
                }
            }
            AppliedKind::Stop | AppliedKind::End | AppliedKind::CountIn | AppliedKind::Span => {}
        }
    }

    pub(super) fn set_plan(&mut self, port: usize, plan: Plan) {
        if let Some(p) = self.ports.get_mut(port) {
            p.plan = plan;
        }
    }

    /// Schedule the start sequence for `event`'s position: no message before `earliest`; `initial`
    /// (a fresh applied start with the receiver stopped) may send late at the position itself;
    /// `recovery` (a Resync or a replan while playing, from a record that may be up to a span
    /// interval old): a Pattern restart's first Clock is the first crossing at least the minimum
    /// preparation lead (5 ms) out, never a crossing already past (ADR 0043 amendment 2026-12-09,
    /// follow-up).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, earliest: i64, now_ns: u64, initial: bool, recovery: bool) {
        let Some(p) = self.ports.get_mut(i) else { return };
        p.start_from = Some((initial, recovery, *event));
        if !event.settled {
            // No deadline may be derived from an unmeasured compensation: hold the start until a
            // settled record (installment 1d, review finding 4).
            return self.set_plan(i, Plan::Unsettled { initial, recovery, from: *event });
        }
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
            // Pattern: Start, ahead by the lead on an initial play, at the boundary after the Stop on
            // a restart, with Clock on as with it off. With Clock on, the first Clock is the first
            // crossing at or after the position (the pattern's q=0), at least the minimum preparation
            // lead after the Start's send ([`super::clock`]; review round 3, ruling 3).
            let natural = prog.first_crossing_at_or_after(prog.origin());
            let k = if recovery && !initial {
                // A recovery's first Clock: the first crossing whose deadline is at least the minimum
                // preparation lead after now (a skipped crossing is a counted preparation gap). Interim:
                // the sync output modes' Pattern rule (Start at the first bar line whose full lead fits)
                // replaces it (ADR 0043 amendment 2026-12-09 (3), item 5).
                let ready = (now_ns as i64).saturating_add(MIN_LEAD_NS);
                let k = (natural..natural.saturating_add(4096))
                    .find(|&k| prog.deadline_f(prog.crossing(k)).is_some_and(|d| d >= ready))
                    .unwrap_or(natural);
                if k > natural
                    && let Some(p) = self.ports.get_mut(i)
                {
                    p.counts.gaps += 1;
                }
                k
            } else {
                natural
            };
            let lead = prog.lead_ns(prog.first_at_or_after(prog.origin()));
            // A fresh start from idle whose first crossing presents on the idle grid: Start right
            // after the idle tick a lead before that crossing (ADR 0043 section 5).
            let grid = if initial { self.grid_start(i, event, map, k, lead) } else { None };
            let at = match grid {
                Some((at, _)) => at,
                None if initial => boundary - lead,
                None => boundary.max(earliest),
            };
            if self.enqueue(i, Message::Start, at, now_ns) {
                self.set_plan(i, Plan::Queued);
                self.clock_begin(i, event, map, k, at, true, initial, grid.map(|g| g.1));
            }
            return;
        }
        if initial && let Some(n) = prog.aligned().filter(|n| (0..=MAX_SPP).contains(n)) {
            let grid = self.grid_start(i, event, map, n * 6, prog.lead_ns(n));
            let at = grid.map_or_else(|| prog.deadline(prog.sample(n)).unwrap_or(boundary) - prog.lead_ns(n), |g| g.0);
            let queued = if n == 0 {
                self.enqueue(i, Message::Start, at, now_ns)
            } else {
                self.enqueue(i, Message::SongPosition(n as u16), at, now_ns) && self.enqueue(i, Message::Continue, at, now_ns)
            };
            if queued {
                self.set_plan(i, Plan::Queued);
                // The first Clock at the position's own crossing (six per sixteenth).
                self.clock_begin(i, event, map, n * 6, at, true, true, grid.map(|g| g.1));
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
                // A fresh start from idle on the grid: the Continue goes right after the idle
                // tick a lead before the sixteenth's crossing (ADR 0043 section 5).
                let grid = if initial { self.grid_start(i, event, map, n * 6, prog.lead_ns(n)) } else { None };
                let at = grid.map_or(at, |g| g.0);
                let queued = self.enqueue(i, Message::SongPosition(n as u16), at, now_ns) && self.enqueue(i, Message::Continue, at, now_ns);
                if queued {
                    self.clock_begin(i, event, map, n * 6, at, true, initial, grid.map(|g| g.1));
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
