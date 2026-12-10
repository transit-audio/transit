//! Pattern mode (ADR 0043 amendment 2026-12-09 (2), item 4): transit starts a pattern device, stops
//! it and gives it tempo; it never repositions it or decides how much of its pattern plays.
//!
//! * **Start from stopped** (a Play, a resume, the end of a count-in, a real-time render's start):
//!   Start goes one preparation lead before the crossing of the first bar line playback reaches at
//!   or after the start position (bar lines of the session's meter, before bar 1 included; the top
//!   is one), and the first Clock there. Until then the device waits stopped, the port shows
//!   **Waiting for the next bar line** ([`super::Plan::WaitingForBar`]), and with Clock on it gets
//!   transit's running clock, which begins as a Clock-only port's does and sends no crossing after
//!   that Start (rule 1a, 1b). When the bar line is too close for the lead (the start position on it
//!   or just before it) the Start goes at once, in order and late, and its run catches up, so step 1
//!   stays on that bar line.
//! * **A lap with no bar line**: no Start is queued; the device stays stopped with running clock,
//!   and the next wrap or playing locate replans the start from its own position.
//! * **A wrap or playing locate while the Start waits** replans it from the new position, as an
//!   initial start (late on its bar line rather than moved to the next), the running clock carried
//!   across it.
//! * **A wrap or playing locate while the device runs**: nothing is sent; the clock continues
//!   ([`Sender::clock_carry`]).
//! * **A Stop** (an end, a session change) or a fault before the Start goes cancels it: no Stop
//!   goes to a device that was never started (amendment 2026-12-10, point 10). A started device
//!   gets its Stop at the stop boundary, or at once after a fault.
//! * **A recovery** (a Resync while playing) starts the device at the first bar line playback
//!   reaches whose full lead fits after the present; its sticky Stop goes first.
//! * **A tempo or meter edit, a speed change or a loop change while the Start waits** (planned, or
//!   held while its record's compensation is unmeasured) replans it as the same kind of start; bar
//!   lines before the replanning record's position count only as the bar line already planned, by
//!   its session position (ADR 0043 amendment 2026-12-10, points 2 and 3).
//! * **On a bar line** means within half a sample ([`super::timing::on_or_after`]): positions are
//!   whole samples, bar lines and crossings exact, so a bar-snapped cycle starts on its bar line and
//!   holds exactly its clocks per lap (amendment 2026-12-10, point 7).

use super::timing::{BAR_SEARCH, Progression, on_or_after};
use super::{Message, Plan, Sender};
use crate::player::applied::{AppliedEvent, AppliedKind};
use std::sync::Arc;
use transit_time::{Samples, TempoMap};

impl Sender {
    /// Whether `event` (a wrap or playing locate) continues the clock of Pattern port `i` instead of
    /// replacing it: the device runs (its Start sent, no Stop queued), or its start waits for a bar
    /// line with the clock running. Read before the record ends the port's runs.
    pub(super) fn pattern_carries(&self, i: usize, event: &AppliedEvent) -> bool {
        let Some(p) = self.ports.get(i) else { return false };
        let pattern = p.config.transport && !p.config.song_position;
        let jump = matches!(event.kind, AppliedKind::Locate | AppliedKind::Wrap);
        let runs = p.running && self.queued_stop(i).is_none();
        pattern && event.playing && jump && (runs || (p.plan == Plan::WaitingForBar && self.clock_live(i)))
    }

    /// A start, playing locate or wrap on Pattern port `i` (`carry`: [`Self::pattern_carries`],
    /// its runs already ended at the record's frame without being superseded). While the device runs,
    /// a locate or wrap sends nothing and the clock continues. Otherwise the start from stopped:
    /// after a Stop still queued (or, for a Start record while the device runs with none queued, a
    /// Stop at the boundary), Start at the first bar line playback reaches, as an initial start.
    pub(super) fn pattern_jump(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>, now_ns: u64, boundary: Option<i64>, carry: bool) {
        let Some(p) = self.ports.get(i) else { return };
        let running = p.running;
        let stop = self.queued_stop(i);
        if carry {
            self.clock_carry(i, event, map, now_ns);
        }
        if running && stop.is_none() && event.kind != AppliedKind::Start {
            return;
        }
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
        self.start(i, event, map, earliest, now_ns, true, false);
    }

    /// Plan Pattern port `i`'s start for `event` (settled, with a presentation mapping): Start one
    /// lead before the crossing of the first bar line playback reaches at or after its position, no
    /// earlier than `earliest`; `initial` (a start from stopped, or one replanned before its Start
    /// went): sent at once and late when the lead does not fit; otherwise (a recovery) the first bar
    /// line whose full lead fits after the present and `earliest`, a skipped bar line counted as a
    /// preparation gap. With Clock on, the run the Start begins waits for it behind the running clock
    /// the device waits with (begun here by the Clock-only rule when no clock runs on).
    /// `reach` (a replan from an earlier record): bar lines before that position count only when
    /// they are the bar line already planned ([`super::Port::bar_target`]); the others were played
    /// under an earlier map, before they were bar lines.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pattern_start(
        &mut self,
        i: usize,
        event: &AppliedEvent,
        map: &Arc<TempoMap>,
        earliest: i64,
        now_ns: u64,
        initial: bool,
        reach: Option<f64>,
    ) {
        let Some(p) = self.ports.get(i) else { return };
        let (delay, clock, target) = (p.config.delay_ns(), p.config.clock, p.bar_target);
        let Some(prog) = Progression::new(event, map, delay) else { return self.set_plan(i, Plan::NoPresentation) };
        let ready = (!initial).then_some(earliest.max(now_ns as i64));
        let fresh = !self.clock_live(i);
        self.set_plan(i, Plan::WaitingForBar);
        let Some((s, k, at, skipped)) = bar_line(&prog, ready, reach, target) else {
            // No bar line in this lap: stopped, with running clock, until a wrap or locate replans.
            if let Some(p) = self.ports.get_mut(i) {
                p.bar_target = None;
            }
            if clock && fresh {
                let _ = self.clock_run_from(i, event, map, earliest, false, initial, None);
            }
            return;
        };
        // Never before a Stop still queued; a deadline already past goes at once and is reported late.
        let at = if earliest > now_ns as i64 { at.max(earliest) } else { at };
        if !self.enqueue(i, Message::Start, at, now_ns) {
            return;
        }
        let deadline = u64::try_from(at).unwrap_or(0).max(now_ns);
        if let Some(p) = self.ports.get_mut(i) {
            p.bar_start = Some(deadline);
            p.bar_target = Some(s);
            p.counts.gaps += u64::from(skipped);
        }
        if !clock {
            return;
        }
        let waits = !fresh || self.clock_run_from(i, event, map, earliest, false, initial, Some(deadline as i64)) == Some(true);
        if waits {
            self.clock_await(i, event, map, k);
        } else {
            // No crossing before the bar line's: Start then its first Clock, idle clock before them on
            // a start from stopped, as at the top.
            self.clock_begin(i, event, map, k, at, true, initial);
        }
    }

    /// A Pattern start held afresh ([`super::Plan::Unsettled`], its record's compensation not yet
    /// measured): the first bar line on or after its position before its lap ends, under the map it
    /// is held with, becomes its planned bar line ([`super::Port::bar_target`]), so a tempo or
    /// meter edit during the hold replans it as one made while a planned Start waits (amendment
    /// 2026-12-10, point 2; review r1 of M1, N5), and the caption shows while that bar line lies
    /// after the start position (point 6). None when the lap holds no bar line.
    pub(super) fn pattern_hold(&mut self, i: usize, event: &AppliedEvent, map: &Arc<TempoMap>) {
        let target = Progression::new(event, map, 0).and_then(|prog| {
            let s = prog.bar_position(prog.first_bar_on_or_after(prog.origin())?);
            let lap_end = prog.lap_end();
            (lap_end == Samples::MAX || !on_or_after(s, lap_end as f64)).then_some(s)
        });
        if let Some(p) = self.ports.get_mut(i) {
            p.bar_target = target;
        }
    }
}

/// The bar line a Pattern start goes at under `prog` (rule 1a): the first bar line playback reaches
/// on or after the position bar lines are counted from before its lap ends, or with `ready` (a
/// recovery) the first whose Start deadline (one lead before its crossing) is at or after `ready`.
/// That position is the record's own, or with `reach` (a replan from an earlier record) the
/// replanning record's (never before the record's): bar lines before it were played under an
/// earlier map, before they were bar lines, and are not searched, except the bar line already
/// planned (`planned`, [`super::Port::bar_target`]), which is checked on its own first while it is
/// still a bar line on or after the record's position (amendment 2026-12-10, points 2 and 9).
/// "On or after" and "before the lap ends" are judged at sample resolution ([`on_or_after`]): a
/// bar line within half a sample before the position is on it, and one within half a sample before
/// the loop end is the next lap's. Its position, its crossing, that deadline, and whether an earlier
/// bar line was passed over for its lead; `None` when the lap holds none (within [`BAR_SEARCH`]
/// bars from the bar holding the counting position).
fn bar_line(prog: &Progression<'_>, ready: Option<i64>, reach: Option<f64>, planned: Option<f64>) -> Option<(f64, i64, i64, bool)> {
    let lap_end = prog.lap_end();
    let origin = prog.origin();
    let from = reach.map_or(origin, |r| r.max(origin));
    let in_lap = |s: f64| lap_end == Samples::MAX || !on_or_after(s, lap_end as f64);
    let mut passed = false;
    // The planned bar line, when it lies before the counting position and is still a bar line.
    let planned = planned
        .filter(|&t| on_or_after(t, origin) && !on_or_after(t, from) && in_lap(t))
        .filter(|&t| prog.first_bar_on_or_after(t).is_some_and(|bar| (prog.bar_position(bar) - t).abs() < 1e-6));
    let first = prog.first_bar_on_or_after(from);
    let later = first.into_iter().flat_map(|first| (0..BAR_SEARCH as i64).map(move |j| first.saturating_add(j)).map(|bar| prog.bar_position(bar)));
    for s in planned.into_iter().chain(later) {
        if !in_lap(s) {
            return None;
        }
        let k = prog.first_crossing_on_or_after(s);
        let at = prog.deadline_f(prog.crossing(k))? - prog.lead_at_crossing(k);
        if ready.is_none_or(|r| at >= r) {
            return Some((s, k, at, passed));
        }
        passed = true;
    }
    None
}
