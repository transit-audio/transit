//! The decision of a recording start's input frame from observed timing (design section a lines 3
//! to 13, section f `decide`): pure, over the history and its store; no allocation (fixed stack
//! arrays), bounded work. The caller sets the deadline when it first sees the start Started and
//! calls this after every step's drain; a result other than `Pending` is the committed outcome.
use super::compare::Group;
use super::excursion::Judgment;
use super::history::{Entry, History};
use super::phase::{L_NS, Phase, S_NS, Scale, Slope, alternates, median2, residual_within};
use super::settle::Settling;
use crate::device_clock::Quality;

/// The candidate window `W` on each side of `T`.
pub(crate) const W_NS: u64 = 200_000_000;
/// Candidates per side (`K`).
pub(crate) const K: usize = 9;
/// The bounded wait after the start is first seen Started (`mapping::WAIT_NS`, restated).
pub(crate) const WAIT_NS: u64 = 1_000_000_000;
/// Observations the coverage check reads at most: the region (at most `2K + 1`) and those after it
/// up to the newest (a split waits for at most four after-side observations, so a handful of
/// unjudged ones in practice; a slow drain adds what it delivered at once).
const RANGE: u64 = 2 * K as u64 + 1 + 64;

/// What the coverage check found over a start's range (`History::coverage`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Coverage {
    /// Every observation judged consistent, or provisionally consistent while not judged yet.
    Covered,
    /// A judged excursion.
    Excursion,
    /// An observation nothing can judge.
    Unjudgeable,
    /// An observation failed admission.
    Failed,
    /// An observation not judged yet is not provisionally consistent: wait for its judgment.
    Held,
}

#[cfg(test)]
thread_local! {
    /// Test builds: the strict variant (a region member not judged yet holds the start whatever
    /// its provisional check), for the cost measurement only.
    static STRICT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test builds: run `f` on this thread with the strict coverage variant (every member of the
/// region must be JUDGED consistent; no provisional judgment for them), to measure what it costs.
#[cfg(test)]
pub(crate) fn measured_strictly<T>(f: impl FnOnce() -> T) -> T {
    STRICT.with(|s| s.set(true));
    let result = f();
    STRICT.with(|s| s.set(false));
    result
}

/// Whether the strict variant is on (never, outside test builds).
fn strictly_judged() -> bool {
    #[cfg(test)]
    return STRICT.with(std::cell::Cell::get);
    #[cfg(not(test))]
    false
}

/// Why a start is still pending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wait {
    /// Coverage, the after side, a singleton's pairs or a veto comparison are not complete yet.
    Awaiting,
    /// A pending dispatch candidate touches the region or the settling second.
    OpenRun,
    /// A trailing observation contradicts the placement level until its split finalizes.
    Trailing,
}

/// Which check refused a start `Unstable` (for the log).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    /// An interval touches the region.
    Touching,
    /// The containing observation alone on its side steps away from the group beside it.
    Singleton,
    /// The used set does not agree.
    Agreement,
    /// No group the comparisons form over the region establishes a level (line 6 viii).
    NoEstablished,
    /// The containing observation has no successor on its placement segment.
    NoSubsequent,
    /// The placed frame moved out of its observation twice, or out of its segment.
    Coverage,
    /// Unresolved at the deadline: what the start was waiting for.
    Deadline(Wait),
    /// An excursion above `L` touches the region, or lies between it and the newest observation
    /// (`excursion.rs`).
    Excursion,
    /// An observation of the range can never be judged (no level beside it).
    Unjudged,
    /// Arithmetic out of range.
    Arithmetic,
}

/// What a `Capacity` refusal lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Capacity {
    Store,
    Evicted,
    Dropped,
}

/// A refusal's reason (design section a line 13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Unstable(Cause),
    Changed,
    NotCaptured,
    NoAudio,
    NoTiming,
    Capacity(Capacity),
}

impl Refusal {
    /// The refusal's index in the placement's shared state: the reason, with the capacity sub-code
    /// (`mapping::REFUSED` is added to it).
    pub(crate) fn index(self) -> u8 {
        match self {
            Self::Unstable(_) => 0,
            Self::Changed => 1,
            Self::NotCaptured => 2,
            Self::NoAudio => 3,
            Self::NoTiming => 4,
            Self::Capacity(Capacity::Store) => 5,
            Self::Capacity(Capacity::Evicted) => 6,
            Self::Capacity(Capacity::Dropped) => 7,
        }
    }
}

/// A marked approximation the observed decision itself makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Approximation {
    /// Every other check passed, but the used stamps include arrival-only timing.
    Arrival,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// Placed exactly: `n` observations used, `agree` of them within the agreement limit, `d_ns`
    /// the largest agreement distance, `scatter` whether the scatter allowance applied, `settled`
    /// the first frame of the supported span when an interval lay before the region (E5).
    Exact {
        frame: u64,
        quality: Quality,
        n: usize,
        agree: usize,
        d_ns: u64,
        scatter: bool,
        settled: Option<u64>,
    },
    Approximate {
        frame: u64,
        reason: Approximation,
    },
    Pending(Wait),
    Refused(Refusal),
}

/// Test builds: a decision's outcome class, named alike before and after the three outcomes.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Exact,
    Estimated,
    Unplaced,
    Pending,
}

#[cfg(test)]
impl Decision {
    /// The outcome class and the placed frame (an approximate placement is the estimated class).
    pub(crate) fn verdict(&self) -> (Verdict, Option<u64>) {
        match *self {
            Self::Exact { frame, .. } => (Verdict::Exact, Some(frame)),
            Self::Approximate { frame, .. } => (Verdict::Estimated, Some(frame)),
            Self::Pending(_) => (Verdict::Pending, None),
            Self::Refused(_) => (Verdict::Unplaced, None),
        }
    }
}

/// Why a side's walk stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    /// `K` candidates taken.
    Full,
    /// The next observation lies beyond the (extended) window.
    Window,
    /// A segment edge (a boundary, the generation's or the scope's start).
    Edge,
    /// The end of what has been observed.
    End,
    /// The ring evicted what the side needs.
    Evicted,
}

/// One side's candidates, nearest first.
#[derive(Clone, Copy, Debug)]
struct Side {
    seqs: [u64; K],
    len: usize,
    stop: Stop,
}

/// The decision's working set for one containing observation.
struct Support {
    c: u64,
    before: Side,
    after: Side,
    /// The used set's sequences, in frame order.
    used: [u64; 2 * K],
    n: usize,
}

/// The start's frame from a doubled scaled capture level: `(2·T·r - med2) / 2q`, rounded half away
/// from zero; None when negative or out of range.
pub(crate) fn frame_of(scale: Scale, t_ns: u64, med2: i128) -> Option<u64> {
    let num = scale.ns(i128::from(t_ns))?.checked_mul(2)?.checked_sub(med2)?;
    let den = scale.q.checked_mul(2)?;
    if num < 0 {
        return None;
    }
    u64::try_from((num.checked_mul(2)?.checked_add(den)?) / (den.checked_mul(2)?)).ok()
}

impl History {
    fn phase(&self, seq: u64, phase: Phase) -> Option<i128> {
        self.scale().value(self.entry(seq)?, phase)
    }

    fn evidence(&self, seq: u64) -> Option<&Entry> {
        self.entry(seq).filter(|e| e.is_evidence())
    }

    /// Twice a block center's distance from `T` in scaled units, at the doubled level `med2`:
    /// `2(m - T)·r`.
    fn center2(&self, e: &Entry, t_ns: u64, med2: i128) -> Option<i128> {
        let scale = self.scale();
        let frames = scale.frames(2 * i128::from(e.first_frame) + i128::from(e.frames))?;
        med2.checked_add(frames)?.checked_sub(scale.ns(i128::from(t_ns))?.checked_mul(2)?)
    }

    /// The provisional level around `base` (design line 5): the even median of `φ` over the four
    /// valid observations before it and the four from it on its placement segment, made even.
    fn provisional(&self, base: u64) -> Option<i128> {
        let mut values = [0i128; 8];
        let (mut before, mut after) = (0usize, 0usize);
        let mut pre = [0i128; 4];
        while before < 4 {
            let Some(seq) = base.checked_sub(before as u64 + 1).filter(|&s| self.evidence(s).is_some()) else { break };
            pre[before] = self.phase(seq, Phase::Capture)?;
            before += 1;
        }
        let mut post = [0i128; 4];
        while after < 4 {
            let Some(e) = self.evidence(base + after as u64) else { break };
            post[after] = self.scale().value(e, Phase::Capture)?;
            after += 1;
        }
        // Odd and at least three: drop the farthest of the longer side (never `base` itself).
        if (before + after) % 2 == 1 && before + after >= 3 {
            if before > after {
                before -= 1
            } else if after > 1 {
                after -= 1
            }
        }
        values[..before].copy_from_slice(&pre[..before]);
        values[before..before + after].copy_from_slice(&post[..after]);
        median2(&values[..before + after])
    }

    /// The candidates around `T` on `c`'s placement segment, nearest first, within `w_ns`.
    fn sides(&self, c: u64, t_ns: u64, med2: i128, w_ns: u64) -> Option<(Side, Side)> {
        let w2 = self.scale().ns(i128::from(w_ns))?.checked_mul(2)?;
        let c_entry = *self.evidence(c)?;
        let c_after = self.center2(&c_entry, t_ns, med2)? > 0;
        let mut before = Side { seqs: [0; K], len: 0, stop: Stop::Full };
        let mut after = before;
        // Before: from c (if its center is at or before T) backward.
        let mut seq = if c_after { c.checked_sub(1) } else { Some(c) };
        before.stop = loop {
            if before.len == K {
                break Stop::Full;
            }
            let Some(s) = seq else { break Stop::Edge };
            if s < self.oldest() {
                break if self.oldest() > 0 { Stop::Evicted } else { Stop::Edge };
            }
            let Some(e) = self.evidence(s) else { break Stop::Edge };
            if self.center2(e, t_ns, med2)?.abs() > w2 {
                break Stop::Window;
            }
            before.seqs[before.len] = s;
            before.len += 1;
            seq = s.checked_sub(1);
        };
        let mut seq = if c_after { c } else { c + 1 };
        after.stop = loop {
            if after.len == K {
                break Stop::Full;
            }
            if seq >= self.pushed {
                break Stop::End;
            }
            let Some(e) = self.evidence(seq) else { break Stop::Edge };
            if self.center2(e, t_ns, med2)?.abs() > w2 {
                break Stop::Window;
            }
            after.seqs[after.len] = seq;
            after.len += 1;
            seq += 1;
        };
        Some((before, after))
    }

    /// The candidates with the one-period extension (design line 5: a side with fewer than two that
    /// stopped at the window, extended once by the longest block period among the candidates).
    fn extended_sides(&self, c: u64, t_ns: u64, med2: i128) -> Option<(Side, Side)> {
        let (before, after) = self.sides(c, t_ns, med2, W_NS)?;
        let short = |s: &Side| s.len < 2 && s.stop == Stop::Window;
        if !short(&before) && !short(&after) {
            return Some((before, after));
        }
        let longest = before.seqs[..before.len].iter().chain(&after.seqs[..after.len]).filter_map(|&s| self.entry(s)).map(|e| e.frames).max()?;
        let period_ns = u64::try_from(u128::from(longest) * 1_000_000_000 / u128::from(self.rate.max(1))).ok()?;
        self.sides(c, t_ns, med2, W_NS.saturating_add(period_ns))
    }

    /// Even support (design line 5, rules (a) and (b)) from the candidates; `c` and the
    /// observation after it are never dropped.
    fn support(&self, c: u64, before: Side, after: Side) -> Support {
        let protected = |s: u64| s == c || s == c + 1;
        let (mut b, mut a) = (before.len, after.len);
        // (a) The longer side is cut to the shorter one where the window limited the shorter.
        let drop_farthest = |side: &Side, len: &mut usize| {
            if *len > 0 && !protected(side.seqs[*len - 1]) {
                *len -= 1;
                true
            } else {
                false
            }
        };
        if b > a && matches!(after.stop, Stop::Window | Stop::Full) {
            while b > a && drop_farthest(&before, &mut b) {}
        } else if a > b && matches!(before.stop, Stop::Window | Stop::Full) {
            while a > b && drop_farthest(&after, &mut a) {}
        }
        // (b) An odd total of at least three loses the longer side's farthest.
        if (a + b) % 2 == 1 && a + b >= 3 {
            if b > a {
                drop_farthest(&before, &mut b);
            } else {
                drop_farthest(&after, &mut a);
            }
        }
        let mut used = [0u64; 2 * K];
        for (slot, &s) in used.iter_mut().zip(before.seqs[..b].iter().rev().chain(&after.seqs[..a])) {
            *slot = s;
        }
        Support { c, before, after, used, n: a + b }
    }

    /// The used set's values in `phase`, in frame order.
    fn values(&self, support: &Support, phase: Phase) -> Option<([i128; 2 * K], [i128; 2 * K])> {
        let mut values = [0i128; 2 * K];
        let mut frames = [0i128; 2 * K];
        for ((value, frame), &s) in values.iter_mut().zip(frames.iter_mut()).zip(&support.used[..support.n]) {
            *value = self.phase(s, phase)?;
            *frame = i128::from(self.entry(s)?.first_frame);
        }
        Some((values, frames))
    }

    /// The supported slope of a used set: from its first and last adjacent pair centers (two
    /// members: its own), above 0.005 unsupported (zero).
    fn used_slope(&self, values: &[i128], frames: &[i128]) -> Slope {
        let n = values.len();
        if n < 2 {
            return Slope::ZERO;
        }
        let last = n - 2;
        let rise = (values[last] + values[last + 1]) - (values[0] + values[1]);
        let run = (frames[last] + frames[last + 1]) - (frames[0] + frames[1]);
        self.scale().frames(run).map_or(Slope::ZERO, |den| Slope::supported(rise, den))
    }

    /// Whether `value` (scaled, at first frame `frame`) lies within `limit_ns` of the doubled level
    /// `med2` placed at frame `at`, carried at `slope`.
    fn carried_within(&self, value: i128, frame: i128, med2: i128, at: i128, slope: Slope, limit_ns: i128) -> bool {
        let delta2 = value.checked_mul(2).and_then(|v| v.checked_sub(med2));
        delta2.and_then(|d| residual_within(self.scale(), d, slope, frame - at, 1, limit_ns)) == Some(true)
    }

    /// Twice `value`'s deviation (scaled, at first frame `frame`) from the doubled level `med2`
    /// placed at frame `at` and carried at `slope` (None on overflow).
    fn deviation2(&self, value: i128, frame: i128, med2: i128, at: i128, slope: Slope) -> Option<i128> {
        let drift2 = slope.num.checked_mul(frame - at)?.checked_mul(self.scale().q)?.checked_mul(2)?.checked_div(slope.den)?;
        value.checked_mul(2)?.checked_sub(med2)?.checked_sub(drift2)
    }

    /// Whether evidence entry `seq` lies within `S` of the placement level and ITSELF demonstrably
    /// alternates about it (the singleton rule's test, design line 6 vii, as the judgment applies
    /// it): an adjacent observation deviates the other way beyond `L` and the pair's center lies
    /// within `L`. The scatter allowance of a provisional `φ` check, never the used set's flag alone.
    fn alternates_about(&self, seq: u64, med2: i128, at: i128, slope: Slope) -> bool {
        let scale = self.scale();
        let deviation = |s: u64| -> Option<i128> {
            let e = self.evidence(s)?;
            self.deviation2(scale.value(e, Phase::Capture)?, i128::from(e.first_frame), med2, at, slope)
        };
        let (Some(d), Some(l2), Some(s2)) = (deviation(seq), scale.ns(L_NS).map(|l| 2 * l), scale.ns(S_NS).map(|s| 2 * s)) else { return false };
        let partner = |n: Option<u64>| n.and_then(deviation).is_some_and(|p| p.signum() == -d.signum() && p.abs() > l2 && (d + p).abs() <= 2 * l2);
        d.abs() <= s2 && (partner(seq.checked_sub(1)) || partner(Some(seq + 1)))
    }

    /// The singleton rule (design line 6 vii) for `c` alone on its before side because of a cut:
    /// Ok(true) passes, Ok(false) refuses, Err(()) waits for the pairs it needs.
    fn singleton(&self, c: u64) -> Result<bool, ()> {
        let scale = self.scale();
        let Some((k, members)) = self.after_side(c + 1) else { return Err(()) };
        if k < 2 {
            return Ok(true);
        }
        let group = Group::of(scale, &members[..k]).ok_or(())?;
        let c_entry = *self.evidence(c).ok_or(())?;
        let frame = i128::from(c_entry.first_frame);
        let at2 = group.frame_sum * 2 / group.count;
        let step = |phase: Phase| -> Option<i128> {
            // (group level - c) doubled, less the group's own supported drift over the distance.
            let level = group.level(phase);
            let delta2 = level.med2.checked_sub(scale.value(&c_entry, phase)?.checked_mul(2)?)?;
            let drift2 = level.slope.num.checked_mul(at2 - 2 * frame)?.checked_mul(scale.q)?.checked_div(level.slope.den)?;
            delta2.checked_sub(drift2)
        };
        let l2 = scale.ns(L_NS).ok_or(())? * 2;
        // The forward callback step is never waived.
        match step(Phase::Callback) {
            Some(forward) if forward > l2 => return Ok(false),
            None => return Ok(false),
            _ => {}
        }
        match step(Phase::Capture) {
            Some(d) if d.abs() <= l2 => return Ok(true),
            None => return Ok(false),
            _ => {}
        }
        // Centered alternation: (c, c+1) deviate oppositely beyond L, (c+2, c+3) agree with it,
        // and c lies within S of the group median.
        let med2 = group.capture.med2;
        let mut v = [0i128; 4];
        for (i, value) in v.iter_mut().enumerate() {
            *value = match self.evidence(c + i as u64) {
                Some(e) => scale.value(e, Phase::Capture).ok_or(())?,
                None if c + i as u64 >= self.pushed => return Err(()),
                None => return Ok(false),
            };
        }
        let dev = |x: i128| 2 * x - med2;
        let s2 = scale.ns(S_NS).ok_or(())? * 2;
        let opposite = dev(v[0]).abs() > l2 && dev(v[1]).abs() > l2 && dev(v[0]).signum() != dev(v[1]).signum();
        let (p1, p2) = (v[0] + v[1] - med2, v[2] + v[3] - med2);
        Ok(opposite && p1.abs() <= l2 && p2.abs() <= l2 && (p1 - p2).abs() <= l2 && dev(v[0]).abs() <= s2)
    }

    /// The singleton rule at a cut AFTER `c` (design line 6 vii, mirrored; the reason the design
    /// gives "Drops around a transition"): `c`, the last observation of its placement segment and
    /// alone on its side of the cut, steps in `φ` beyond `L` from the group before it, carried at
    /// that group's supported drift.
    fn steps_before_a_cut(&self, c: u64) -> bool {
        let scale = self.scale();
        if self.entry(c + 1).is_none_or(Entry::is_evidence) {
            return false;
        }
        let (Some(c_entry), Some(previous)) = (self.evidence(c).copied(), c.checked_sub(1)) else { return false };
        let (k, members) = self.before_side(previous, i128::from(c_entry.first_frame));
        // Fewer than two before it: nothing to compare (`Group::of` takes two to four).
        let Some(group) = Group::of(scale, &members[..k]) else { return false };
        let level = group.level(Phase::Capture);
        let at2 = group.frame_sum * 2 / group.count;
        let frame = i128::from(c_entry.first_frame);
        let step = scale.value(&c_entry, Phase::Capture).and_then(|v| {
            let delta2 = level.med2.checked_sub(v.checked_mul(2)?)?;
            let drift2 = level.slope.num.checked_mul(at2 - 2 * frame)?.checked_mul(scale.q)?.checked_div(level.slope.den)?;
            delta2.checked_sub(drift2)
        });
        match (step, scale.ns(L_NS)) {
            (Some(d), Some(l)) => d.abs() > 2 * l,
            _ => true,
        }
    }

    /// Whether entries `a` and `b` lie on one placement segment: every entry between them is
    /// admitted evidence (bounded by their distance).
    fn same_segment(&self, a: u64, b: u64) -> bool {
        (a.min(b)..=a.max(b)).all(|seq| self.evidence(seq).is_some())
    }

    /// Decide the start at host time `t_ns` (design section f, `decide`).
    pub(crate) fn decide(&self, t_ns: u64, now_ns: Option<u64>, deadline_ns: u64) -> Decision {
        let past = now_ns.is_none_or(|now| now >= deadline_ns);
        let hold = |wait: Wait, reason: Refusal| if past { Decision::Refused(reason) } else { Decision::Pending(wait) };
        let unstable = |cause| Decision::Refused(Refusal::Unstable(cause));
        let waiting = |wait| hold(wait, Refusal::Unstable(Cause::Deadline(wait)));
        if self.overflowed() {
            return Decision::Refused(Refusal::Capacity(Capacity::Store));
        }
        let Some(first_capture) = self.first_capture_ns() else {
            return hold(Wait::Awaiting, if self.seen_frames() { Refusal::NoTiming } else { Refusal::NoAudio });
        };
        if i128::from(t_ns) < first_capture {
            return Decision::Refused(Refusal::NotCaptured);
        }
        let Some(anchor) = self.first_at_or_after(t_ns) else {
            let newest = self.pushed.checked_sub(1).and_then(|s| self.entry(s)).map(|e| e.class);
            let reason = match newest {
                Some(super::Class::Unusable | super::Class::Declared) => Refusal::NoTiming,
                Some(super::Class::Hole) => Refusal::Capacity(Capacity::Dropped),
                _ => Refusal::Unstable(Cause::Deadline(Wait::Awaiting)),
            };
            return hold(Wait::Awaiting, reason);
        };
        let scale = self.scale();
        // The provisional level and the containing observation, recomputed once from c's segment.
        let mut base = anchor;
        let mut located = None;
        // Where the provisional estimate lands in missing evidence, the reason is decided by the
        // final estimate from the anchor's own segment (design line 3 names `F`, not `F̂`).
        let mut missing = None;
        for _ in 0..2 {
            let Some(med2) = self.provisional(base) else { return unstable(Cause::Arithmetic) };
            let Some(f_hat) = frame_of(scale, t_ns, med2) else { return unstable(Cause::Arithmetic) };
            let Some(c) = self.containing(f_hat) else {
                if self.next_frame().is_some_and(|next| f_hat >= next) {
                    return waiting(Wait::Awaiting);
                }
                return if self.oldest() > 0 { Decision::Refused(Refusal::Capacity(Capacity::Evicted)) } else { unstable(Cause::Coverage) };
            };
            let Some(entry) = self.entry(c) else { return unstable(Cause::Coverage) };
            if entry.class != super::Class::Evidence {
                missing = Some(entry.class);
                located = Some((base, med2, f_hat));
                break;
            }
            if self.same_segment(c, base) {
                located = Some((c, med2, f_hat));
                break;
            }
            base = c;
        }
        let Some((mut c, provisional, f_hat)) = located else { return unstable(Cause::Coverage) };
        let Some(scope) = self.scope_of(c) else { return Decision::Refused(Refusal::Capacity(Capacity::Evicted)) };
        // Candidates, even support and the estimate, recomputed once if F leaves c.
        let mut estimate = None;
        for _ in 0..2 {
            let Some((before, after)) = self.extended_sides(c, t_ns, provisional) else { return unstable(Cause::Arithmetic) };
            if before.stop == Stop::Evicted {
                return Decision::Refused(Refusal::Capacity(Capacity::Evicted));
            }
            let support = self.support(c, before, after);
            let Some((values, _)) = self.values(&support, Phase::Capture) else { return unstable(Cause::Arithmetic) };
            let Some(med2) = median2(&values[..support.n]) else { return waiting(Wait::Awaiting) };
            let Some(frame) = frame_of(scale, t_ns, med2) else { return unstable(Cause::Arithmetic) };
            match self.containing(frame) {
                Some(seq) if seq == c => {
                    estimate = Some((support, med2, frame));
                    break;
                }
                Some(seq) if self.same_segment(seq, c) => c = seq,
                Some(seq) => {
                    // An interval touching the start's region refuses first (a certain refusal).
                    if self.region_touched(&support, scope) {
                        return unstable(Cause::Touching);
                    }
                    // A later veto never supplies this start's contradiction (the asymmetric veto):
                    // its own segment does, where `c` alone before the cut steps from the group
                    // before it.
                    if self.steps_before_a_cut(c) {
                        return unstable(Cause::Singleton);
                    }
                    return match self.entry(seq).map(|e| e.class).or(missing) {
                        Some(super::Class::Hole) => hold(Wait::Awaiting, Refusal::Capacity(Capacity::Dropped)),
                        Some(super::Class::Unusable | super::Class::Declared) => hold(Wait::Awaiting, Refusal::NoTiming),
                        _ => unstable(Cause::Coverage),
                    };
                }
                None => return unstable(Cause::Coverage),
            }
        }
        let Some((support, med2, frame)) = estimate else { return unstable(Cause::Coverage) };
        self.decide_support(scope, &support, med2, frame, f_hat, past)
    }

    /// The region of `support` (every candidate and `c`, with the edge splits) as frames.
    fn region(&self, support: &Support) -> Option<(u64, u64, u64)> {
        let (before, after) = (support.before, support.after);
        let members = before.seqs[..before.len].iter().chain(&after.seqs[..after.len]).chain(std::iter::once(&support.c));
        let (first, last) = (*members.clone().min()?, *members.max()?);
        Some((first, self.entry(first)?.first_frame, self.entry(last)?.end()))
    }

    /// Whether an interval of `scope` touches the region (a veto only from the start's side after
    /// its missing evidence: the asymmetric veto).
    /// Line 6 viii: whether a member of the region (entries `first..=last`, one placement
    /// segment) belongs to a group the comparisons form that establishes in `φ`: an after side
    /// beginning at or before it, or a before side ending at or after it. None while no group
    /// establishes and a group's size is not known yet. Bounded: at most `2K + 7` groups of four.
    fn region_established(&self, first: u64, last: u64) -> Option<bool> {
        let scale = self.scale();
        let establishes = |members: &[Entry]| Group::of(scale, members).is_some_and(|g| g.capture.established);
        let mut unknown = false;
        for x in first.saturating_sub(3)..=last {
            if self.evidence(x).is_none() {
                continue;
            }
            match self.after_side(x) {
                Some((k, members)) if x + k as u64 > first && establishes(&members[..k]) => return Some(true),
                Some(_) => {}
                None => unknown = true,
            }
        }
        for y in first..=last.saturating_add(3) {
            let Some(e) = self.evidence(y) else { continue };
            let (k, members) = self.before_side(y, i128::from(e.end()));
            if k >= 2 && y + 1 - k as u64 <= last && establishes(&members[..k]) {
                return Some(true);
            }
        }
        if unknown { None } else { Some(false) }
    }

    fn region_touched(&self, support: &Support, scope: u64) -> bool {
        self.region(support).is_some_and(|(_, start, end)| {
            self.store.records().iter().any(|r| r.scope == scope && !r.excursion_only() && r.touches_region(start, end))
        })
    }

    /// `frame` is the final estimate `F`; `f_hat` the provisional `F̂`, from which the settling
    /// second counts back (design line 8).
    fn decide_support(&self, scope: u64, support: &Support, med2: i128, frame: u64, f_hat: u64, past: bool) -> Decision {
        let hold = |wait: Wait, reason: Refusal| if past { Decision::Refused(reason) } else { Decision::Pending(wait) };
        let unstable = |cause| Decision::Refused(Refusal::Unstable(cause));
        let waiting = |wait| hold(wait, Refusal::Unstable(Cause::Deadline(wait)));
        let scale = self.scale();
        let c = support.c;
        // The region: every candidate and c, with the splits on both edges.
        let after = support.after;
        let Some((first, region_start, region_end)) = self.region(support) else { return unstable(Cause::Coverage) };
        // Every interval is a change: touching refuses at once.
        if self.region_touched(support, scope) {
            return unstable(Cause::Touching);
        }
        // Coverage: c's successor on its segment.
        match self.entry(c + 1) {
            None => return waiting(Wait::Awaiting),
            Some(e) if !e.is_evidence() => return unstable(Cause::NoSubsequent),
            Some(_) => {}
        }
        // The singleton rule: c alone on its before side because of a cut.
        let cut_before = c == 0 || c.checked_sub(1).and_then(|s| self.entry(s)).is_some_and(|e| !e.is_evidence());
        if cut_before {
            match self.singleton(c) {
                Ok(true) => {}
                Ok(false) => return unstable(Cause::Singleton),
                Err(()) => return waiting(Wait::Awaiting),
            }
        }
        // A segment beginning at a generic evidence boundary waits for that boundary's veto.
        if self.veto_pending().is_some_and(|v| c > v.boundary) {
            return waiting(Wait::Awaiting);
        }
        // The after side complete.
        if after.stop == Stop::End {
            return waiting(Wait::Awaiting);
        }
        // A region with no member of an established group (line 6 viii): agreement alone is not
        // a level (three observations before a cut can have no evaluable split).
        let members = support.before.seqs[..support.before.len].iter().chain(&after.seqs[..after.len]);
        let last = members.copied().chain(std::iter::once(c)).max().unwrap_or(c);
        match self.region_established(first, last) {
            Some(true) => {}
            Some(false) => return unstable(Cause::NoEstablished),
            None => return waiting(Wait::Awaiting),
        }
        // Agreement (line 7).
        let n = support.n;
        let Some((values, frames)) = self.values(support, Phase::Capture) else { return unstable(Cause::Arithmetic) };
        let f = i128::from(frame);
        let d_frames = frames[..n].iter().map(|&x| (x - f).abs()).max().unwrap_or(0);
        let scatter = alternates(scale, &values[..n], med2);
        let (Some(l2), Some(s2), Some(d2)) = (scale.ns(L_NS), scale.ns(S_NS), scale.frames(d_frames)) else { return unstable(Cause::Arithmetic) };
        // 2·(L + 0.005·D) in scaled units: 2L·r + D·q/100.
        let limit2 = if scatter { 2 * s2 } else { 2 * l2 + d2 / 100 };
        let within = values[..n].iter().filter(|&&v| (2 * v - med2).abs() <= limit2).count();
        if n < 2 || within < (2 * n).div_ceil(3) {
            return unstable(Cause::Agreement);
        }
        // A pending dispatch candidate touching the region holds the start.
        if let Some(stretch) = self.cmp.stretch.filter(|st| st.dispatch)
            && let Some(extent) = self.stretch_interval(stretch.first, stretch.last, super::Found::Dispatch)
            && extent.start_frame <= region_end
            && extent.end_frame >= region_start
        {
            return waiting(Wait::OpenRun);
        }
        // Settlement (line 8, E5): the second before the ESTIMATED start `F̂`, never the final `F`
        // (they can straddle the threshold).
        let settled = match self.settling(f_hat, region_start, scope) {
            Settling::NotNeeded => None,
            Settling::Settled { since } => Some(since),
            Settling::Short { .. } => return Decision::Refused(Refusal::Changed),
            Settling::Dispatch => return waiting(Wait::OpenRun),
            Settling::Evicted => return Decision::Refused(Refusal::Capacity(Capacity::Evicted)),
        };
        // The coverage check (the invariant): every observation from the region to the newest
        // judged consistent, or provisionally so while not judged yet (line 12's trailing test).
        match self.coverage(support, (first, last), med2, frame, scatter) {
            Coverage::Covered => {}
            Coverage::Excursion => return super::excursion::excursion_outcome(super::excursion::Excursion::Touching, frame),
            Coverage::Unjudgeable => return unstable(Cause::Unjudged),
            Coverage::Failed => return unstable(Cause::Touching),
            Coverage::Held => return waiting(Wait::Trailing),
        }
        // An excursion where O3 forbids Exact: its outcome is chosen in one place.
        let (excursion, excursion_settled) = self.excursion_at(scope, region_start, region_end, f_hat);
        if let Some(at) = excursion {
            return super::excursion::excursion_outcome(at, frame);
        }
        let settled = settled.max(excursion_settled);
        let quality = support.used[..n].iter().filter_map(|&s| self.entry(s)).map(|e| e.quality).fold(Quality::Measured, lowest);
        if quality == Quality::Arrival {
            return Decision::Approximate { frame, reason: Approximation::Arrival };
        }
        let d_ns = u64::try_from(d_frames.unsigned_abs() * 1_000_000_000 / u128::from(self.rate.max(1))).unwrap_or(u64::MAX);
        Decision::Exact { frame, quality, n, agree: within, d_ns, scatter, settled }
    }

    /// THE COVERAGE CHECK (the invariant, `excursion.rs` module comment): every admitted valid
    /// observation from the region's first member to the newest one on `c`'s placement segment, in
    /// order. A JUDGED one must be consistent: an excursion refuses (its reason), an unjudgeable
    /// one refuses (nothing can judge it later). One NOT JUDGED YET (its split's after side is
    /// unknown) must be provisionally consistent with the supported placement level, phase by
    /// phase (design line 12's trailing test: `φ_med` in `φ`; in `ψ` the used set's level, or the
    /// recovered level of a cleared dispatch candidate inside the used set; at the supported drift;
    /// `L`, or `S` where the used set alternates in that phase), and holds the start while it is
    /// not. Bounded: at most `2K + 1 + TRAILING` entries.
    fn coverage(&self, support: &Support, (region_first, region_last): (u64, u64), med2: i128, frame: u64, scatter: bool) -> Coverage {
        let n = support.n;
        let (Some((cap, frames)), Some((cb, _))) = (self.values(support, Phase::Capture), self.values(support, Phase::Callback)) else {
            return Coverage::Unjudgeable;
        };
        let cap_slope = self.used_slope(&cap[..n], &frames[..n]);
        let cb_slope = self.used_slope(&cb[..n], &frames[..n]);
        let Some(cb_med2) = median2(&cb[..n]) else { return Coverage::Unjudgeable };
        let cb_scatter = alternates(self.scale(), &cb[..n], cb_med2);
        let used = |s: u64| support.used[..n].contains(&s);
        let (cb_ref, cb_at) = match self.cmp.cleared {
            Some(cleared) if (cleared.first + 1..=cleared.last).any(used) => {
                let group = cleared.recovered;
                (group.callback.med2, group.frame_sum / group.count)
            }
            _ => (cb_med2, i128::from(frame)),
        };
        let cb_limit = if cb_scatter { S_NS } else { L_NS };
        let mut held = false;
        let mut seq = region_first;
        while seq < self.pushed && seq < region_first + RANGE {
            // An observation that failed admission contradicts the stamps' chronology: never
            // judged consistent (its coalesced interval, made at the readmission, begins there).
            // Missing evidence (a hole, an unusable or declared stamp) ends the segment.
            let Some(e) = self.entry(seq).filter(|e| e.is_evidence()) else {
                if self.entry(seq).is_some_and(|e| e.class == super::Class::Failed) {
                    return Coverage::Failed;
                }
                break;
            };
            match e.judged {
                Judgment::Consistent => {}
                Judgment::Excursion => return Coverage::Excursion,
                Judgment::Unjudgeable => return Coverage::Unjudgeable,
                // The strict variant (a measurement only): the region's own members wait for their
                // judgment, which follows the finalization of the splits on both sides of each.
                Judgment::Pending if seq <= region_last && strictly_judged() => held = true,
                Judgment::Pending => {
                    let at = i128::from(e.first_frame);
                    let (Some(p), Some(q)) = (self.scale().value(e, Phase::Capture), self.scale().value(e, Phase::Callback)) else {
                        return Coverage::Unjudgeable;
                    };
                    let capture = self.carried_within(p, at, med2, i128::from(frame), cap_slope, L_NS)
                        || (scatter && self.alternates_about(seq, med2, i128::from(frame), cap_slope));
                    held |= !capture || !self.carried_within(q, at, cb_ref, cb_at, cb_slope, cb_limit);
                }
            }
            seq += 1;
        }
        if held { Coverage::Held } else { Coverage::Covered }
    }
}

/// The lower of two stamp qualities (Arrival below BackendEstimate below Measured).
fn lowest(a: Quality, b: Quality) -> Quality {
    let rank = |q: Quality| match q {
        Quality::Invalid => 0,
        Quality::Arrival => 1,
        Quality::BackendEstimate => 2,
        Quality::Measured => 3,
    };
    if rank(b) < rank(a) { b } else { a }
}
