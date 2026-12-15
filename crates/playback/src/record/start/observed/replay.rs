//! The refusal duty cycle of a recorded stamp trace (design section j): replay one open's input
//! observations into a fresh history with a worker stepping at every callback and every 5 ms
//! between, press Record at the middle of every block, decide each press after every step until it
//! commits, and report how much of the input's time a press would have been refused. Test support:
//! the replay allocates its report; `decide` and `push` stay allocation-free.
use super::decide::{Decision, Refusal, WAIT_NS};
use super::history::{Found, History};
use crate::device_clock::Observation;

/// The worker's park period between callbacks.
const TICK_NS: u64 = 5_000_000;
/// Observations one worker step drains at most (the publication lane's bound).
const DRAIN: usize = 128;

/// One press: its block, frames, host time and committed outcome with its decision delay.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Press {
    pub block: usize,
    pub frames: u32,
    pub t_ns: u64,
    pub decided: Option<(Decision, u64)>,
    /// Its deadline lies after the open's last callback: not counted.
    pub cut: bool,
    /// Its block's stamp is Invalid: no press time of its own. The press is placed by its frames
    /// from the last usable block, never decided, and counted refused.
    pub unusable: bool,
}

/// One interval the replay's history recorded (its extent and the comparisons that found it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Logged {
    pub start_frame: u64,
    pub end_frame: u64,
    pub start_host: u64,
    pub end_host: u64,
    pub found_by: [bool; 6],
}

/// The replay of one open.
#[derive(Clone, Debug, Default)]
pub(crate) struct Report {
    pub presses: Vec<Press>,
    /// The records left in the store at the end (pruned ones are counted in `detections`).
    pub intervals: Vec<Logged>,
    /// Every detection the comparisons made.
    pub detections: u64,
}

impl Report {
    fn counted(&self) -> impl Iterator<Item = &Press> {
        self.presses.iter().filter(|p| !p.cut)
    }
    pub(crate) fn counted_presses(&self) -> usize {
        self.counted().count()
    }
    pub(crate) fn cut_presses(&self) -> usize {
        self.presses.len() - self.counted_presses()
    }
    /// Counted presses on Invalid blocks (no usable press time; counted refused).
    pub(crate) fn unusable_presses(&self) -> usize {
        self.counted().filter(|p| p.unusable).count()
    }
    pub(crate) fn exact(&self) -> usize {
        self.counted().filter(|p| matches!(p.decided, Some((Decision::Exact { .. }, _)))).count()
    }
    /// Counted refusals by reason.
    pub(crate) fn refusals(&self) -> Vec<(Refusal, usize)> {
        let mut by: Vec<(Refusal, usize)> = Vec::new();
        for press in self.counted() {
            if let Some((Decision::Refused(r), _)) = press.decided {
                match by.iter_mut().find(|(reason, _)| *reason == r) {
                    Some((_, n)) => *n += 1,
                    None => by.push((r, 1)),
                }
            }
        }
        by
    }
    fn refused(press: &Press) -> bool {
        !matches!(press.decided, Some((Decision::Exact { .. } | Decision::Approximate { .. }, _)))
    }
    /// THE REFUSAL DUTY CYCLE: refused frames over counted frames (each press weighted by its
    /// block's frames).
    pub(crate) fn duty_cycle(&self) -> f64 {
        let frames = |only_refused: bool| self.counted().filter(|p| !only_refused || Self::refused(p)).map(|p| u64::from(p.frames)).sum::<u64>();
        let total = frames(false);
        if total == 0 { 0.0 } else { frames(true) as f64 / total as f64 }
    }
    /// The duty cycle of the counted presses within the first second after the open.
    pub(crate) fn first_second_duty_cycle(&self) -> f64 {
        let Some(first) = self.presses.first() else { return 0.0 };
        let window: Vec<&Press> = self.counted().filter(|p| p.t_ns < first.t_ns + 1_000_000_000).collect();
        let total: u64 = window.iter().map(|p| u64::from(p.frames)).sum();
        let refused: u64 = window.iter().filter(|p| Self::refused(p)).map(|p| u64::from(p.frames)).sum();
        if total == 0 { 0.0 } else { refused as f64 / total as f64 }
    }
    /// The longest run of consecutive refused counted presses, in ns of press time.
    pub(crate) fn longest_refused_run_ns(&self) -> u64 {
        let (mut longest, mut start) = (0, None::<u64>);
        for press in self.counted() {
            if Self::refused(press) {
                let from = *start.get_or_insert(press.t_ns);
                longest = longest.max(press.t_ns - from);
            } else {
                start = None;
            }
        }
        longest
    }
    /// Decision delays of the counted presses (commit step minus the press time), sorted, in ns.
    pub(crate) fn delays_ns(&self) -> Vec<u64> {
        let mut delays: Vec<u64> = self.counted().filter_map(|p| p.decided.map(|(_, at)| at.saturating_sub(p.t_ns))).collect();
        delays.sort_unstable();
        delays
    }
}

/// The paired capture time of the middle of `o`'s block, in ns.
fn middle_ns(o: &Observation) -> Option<u64> {
    let paired = i128::from(o.stamp.host_callback_ns) + i128::from(o.stamp.backend_frame_ns) - i128::from(o.stamp.backend_callback_ns);
    let half = i128::from(o.frames / 2) * 1_000_000_000 / i128::from(o.nominal_rate.max(1));
    u64::try_from(paired + half).ok()
}

/// Replay one open's input observations (callback order; frameless rows already skipped) in a
/// fresh history.
pub(crate) fn duty_cycle(observations: &[Observation]) -> Report {
    let Some(first) = observations.first() else {
        return Report::default();
    };
    let mut history = History::new(first.key, first.nominal_rate);
    let last_callback = observations.last().map_or(0, |o| o.stamp.host_callback_ns);
    let mut presses: Vec<Press> = Vec::with_capacity(observations.len());
    // The last usable block's press time and middle frame.
    let mut last_usable: Option<(u64, u64)> = None;
    for (block, o) in observations.iter().enumerate() {
        let middle_frame = o.first_frame + u64::from(o.frames / 2);
        let usable = if o.stamp.quality == crate::device_clock::Quality::Invalid { None } else { middle_ns(o) };
        match (usable, last_usable) {
            (Some(t_ns), _) => {
                last_usable = Some((t_ns, middle_frame));
                presses.push(Press { block, frames: o.frames, t_ns, decided: None, cut: false, unusable: false });
            }
            // An Invalid stamp gives no press time of its own: placed by its frames from the last
            // usable block at the nominal rate (for the time-based figures only), never decided.
            (None, Some((t, frame))) => {
                let t_ns = t + middle_frame.saturating_sub(frame) * 1_000_000_000 / u64::from(o.nominal_rate.max(1));
                presses.push(Press { block, frames: o.frames, t_ns, decided: None, cut: false, unusable: true });
            }
            // Before any usable timing: nothing places it; it is not a press of this replay.
            (None, None) => {}
        }
    }
    // Worker steps: at every callback's host time and every 5 ms between.
    let mut deadlines: Vec<Option<u64>> = vec![None; presses.len()];
    let mut queued = 0usize;
    let mut now = first.stamp.host_callback_ns;
    let mut next_press = 0usize;
    loop {
        let next_callback = observations.get(queued).map(|o| o.stamp.host_callback_ns);
        // Pending presses pin what they may reference before the drain.
        let pending = presses.iter().filter(|p| p.decided.is_none() && p.t_ns <= now).map(|p| p.t_ns).min();
        match pending {
            Some(t) => history.pin(t.saturating_sub(WAIT_NS + 2 * super::decide::W_NS)),
            None => history.unpin(),
        }
        // Deliveries due by now join the lane; the step drains at most `DRAIN`.
        let mut drained = 0;
        while queued < observations.len() && observations[queued].stamp.host_callback_ns <= now && drained < DRAIN {
            history.push(observations[queued]);
            queued += 1;
            drained += 1;
        }
        // Presses Started at this step: their deadline is this step plus WAIT.
        while next_press < presses.len() && presses[next_press].t_ns <= now {
            deadlines[next_press] = Some(now + WAIT_NS);
            next_press += 1;
        }
        for (press, deadline) in presses.iter_mut().zip(&deadlines) {
            if let (false, None, Some(deadline)) = (press.unusable, press.decided, *deadline) {
                let decision = history.decide(press.t_ns, Some(now), deadline);
                if !matches!(decision, Decision::Pending(_)) {
                    press.decided = Some((decision, now));
                }
            }
        }
        if queued >= observations.len() && presses.iter().all(|p| p.decided.is_some() || p.unusable || p.t_ns > now) && next_press >= presses.len() {
            break;
        }
        if now > last_callback + 2 * WAIT_NS {
            break;
        }
        let tick = now + TICK_NS;
        now = match next_callback {
            Some(at) if at > now && at < tick => at,
            _ => tick,
        };
    }
    for (press, deadline) in presses.iter_mut().zip(&deadlines) {
        press.cut = deadline.is_none_or(|d| d > last_callback);
    }
    let intervals = history
        .store()
        .records()
        .iter()
        .map(|r| Logged {
            start_frame: r.start_frame,
            end_frame: r.end_frame,
            start_host: r.start_host,
            end_host: r.end_host,
            found_by: [Found::FourPoint, Found::Dense, Found::Veto, Found::Admission, Found::Dispatch, Found::Excursion].map(|f| r.found(f)),
        })
        .collect();
    Report { presses, intervals, detections: history.found().0 }
}
