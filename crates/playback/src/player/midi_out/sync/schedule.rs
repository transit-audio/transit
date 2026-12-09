//! How the transport sender reacts to one applied record and schedules a start sequence (ADR 0043
//! section 5): the per-port reaction ([`Sender::react`]) and the start sequence ([`Sender::start`]),
//! with the clock run each start sequence begins (slice 2, [`super::clock`]).

use super::timing::{CLOCK_TICKS, MAX_SPP, Progression};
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
                self.start(i, event, map, now_ns as i64, now_ns, true);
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
                self.start(i, event, map, earliest, now_ns, !running && event.kind == AppliedKind::Start);
            }
            AppliedKind::Rate | AppliedKind::Loop | AppliedKind::Basis => {
                // An unsent recovery (or a hold) was planned against the previous basis: keep the
                // boundary Stop, cancel the rest and plan again against this record, never before
                // the kept Stop. Without a presentation mapping only the Stop stays.
                let replan = matches!(p.plan, Plan::Queued | Plan::Waiting { .. } | Plan::Outside | Plan::NoPresentation | Plan::Unsettled { .. });
                if replan {
                    let held = match p.plan {
                        Plan::Unsettled { initial, from } => Some((initial, from)),
                        _ => None,
                    };
                    let stop = self.queued_stop(i);
                    self.cancel_recovery(i);
                    let earliest = stop.map_or(now_ns as i64, |at| (at as i64).max(now_ns as i64));
                    match held {
                        // The settlement of a held start: the record it was held from (not merely the
                        // record before this one: round 2 review), with the plan and the compensation
                        // now measured under it (the anchor is unchanged; only its compensation was
                        // unknown).
                        Some((initial, from))
                            if event.kind == AppliedKind::Basis && event.settled && from.host_ns.is_some() && event.host_ns.is_some() =>
                        {
                            let settled = AppliedEvent { plan: event.plan, compensation: event.compensation, settled: true, ..from };
                            self.start(i, &settled, map, earliest, now_ns, initial);
                        }
                        // An unsettled Basis keeps holding from the same record.
                        Some((initial, from)) if event.kind == AppliedKind::Basis && !event.settled => {
                            self.set_plan(i, Plan::Unsettled { initial, from });
                        }
                        // A Rate or Loop (or a settled Basis with no presentation) replans from itself
                        // as a recovery; unsettled, it is held from itself.
                        _ => self.start(i, event, map, earliest, now_ns, false),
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
    /// (a fresh applied start with the receiver stopped) may send late at the position itself.
    pub(super) fn start(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, earliest: i64, now_ns: u64, initial: bool) {
        let Some(p) = self.ports.get(i) else { return };
        if !event.settled {
            // No deadline may be derived from an unmeasured compensation: hold the start until a
            // settled record (installment 1d, review finding 4).
            return self.set_plan(i, Plan::Unsettled { initial, from: *event });
        }
        let (song, delay, transport, clock) = (p.config.song_position, p.config.delay_ns(), p.config.transport, p.config.clock);
        let Some(prog) = Progression::new(event, map, delay) else { return self.set_plan(i, Plan::NoPresentation) };
        let Some(boundary) = prog.boundary() else { return self.set_plan(i, Plan::NoPresentation) };
        if !transport {
            // Clock only: no transport byte, the clock from a crossing that keeps the spacing bound.
            return self.clock_only_start(i, event, map, earliest, false, initial);
        }
        // With Clock on, an initial start's own first crossing must still be ahead: its first Clock
        // follows the start messages, and once that crossing has passed the receiver's q=0 would be
        // the wrong one. Then the start takes the recovery path instead: a later crossing with
        // `earliest = now` (review must-fix 2).
        let reachable = |k: i64| !clock || prog.deadline_f(prog.crossing(k)).is_some_and(|d| d >= now_ns as i64);
        if !song {
            // Pattern: Start, ahead by the lead on an initial play, after the Stop otherwise. With
            // Clock on, the first Clock is the first crossing at or after the position, a preparation
            // lead after the Start (on a restart, or a late initial play: the earliest crossing whose
            // lead fits after the Stop and now).
            let first = prog.first_crossing_at_or_after(prog.origin());
            let (at, k) = if !clock {
                let at = if initial { boundary - prog.lead_ns(prog.first_at_or_after(prog.origin())) } else { boundary.max(earliest) };
                (at, first)
            } else if initial && reachable(first) {
                (boundary - prog.lead_ns(prog.first_at_or_after(prog.origin())), first)
            } else {
                let fits = (first..).take(64).find_map(|k| {
                    let at = prog.deadline_f(prog.crossing(k))? - prog.lead_at_tick(k.saturating_mul(CLOCK_TICKS));
                    (at >= earliest).then_some((at, k))
                });
                fits.unwrap_or((boundary.max(earliest), first))
            };
            if self.enqueue(i, Message::Start, at, now_ns) {
                self.set_plan(i, Plan::Queued);
                self.clock_begin(i, event, map, k, at, true, initial);
            }
            return;
        }
        if initial
            && let Some(n) = prog.aligned().filter(|n| (0..=MAX_SPP).contains(n))
            && reachable(n * 6)
        {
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
