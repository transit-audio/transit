//! The decision of a recording start's input frame from observed timing, in three outcomes (the
//! maintainer's ruling of 2026-12-16; design note b076e): EXACT, ESTIMATED or UNPLACED. Pure, over
//! the history and its store; no allocation (fixed stack arrays), work bounded by the ring. The
//! caller sets the deadline when it first sees the start Started and calls this after every step's
//! drain; a result other than `Pending` is the committed outcome.
//!
//! The PLACEMENT is the observed level's frame (the estimator: the even median `λ` of the capture
//! phase over the start's even support, `F = round_half_away((T - λ)·R)`). It is decided at the
//! first step after the drain at which the after side is complete and the containing observation
//! has an admitted successor. Its BASIS SPAN is every entry from the region's first member to the
//! newest admitted entry (the commitment frontier).
//!
//! ESTIMATED needs a timing basis, five checks that must each pass: (1) at least [`N_MIN`]
//! observations in the basis span; (2) the span read through, nothing skipped and no work bound
//! but the ring (an evicted entry is Unplaced); (3) the LEVEL stable: the
//! even medians of `φ` over every window of [`level_window`] consecutive observations lie within
//! [`B_LEVEL_NS`] of each other, and the start's own block within [`OWN_BLOCK_NS`] of the level
//! around it; (4) the CALLBACK agrees: no observation's `ψ` earlier than the callback level
//! around the start by more than `L` (a callback cannot precede the frames it delivers);
//! (5) no recorded contradiction: no interval of the comparisons touches the region, the settling
//! second is met after every interval before it, no pending dispatch candidate touches it, and a
//! segment beginning at a generic boundary has had its veto evaluated.
//!
//! EXACT is Estimated's basis AND, over the second before the estimated start (from the scope's
//! first frame at the earliest) to the frontier: every entry an admitted valid observation (no
//! evidence boundary before the start in that second or after it up to the frontier), every
//! capture phase within `L` of every other, check (4) over the same span, and no arrival-only
//! stamp. Each is a direct predicate over what the decision read: an Exact frame lies within 2 ms
//! of the level every visible observation of that second shows. It asserts agreement of all the
//! timing evidence within 2 ms, not physical truth.
//!
//! Otherwise the start is UNPLACED (refused, its captured audio kept unplaced by the recorder).
use super::history::{Entry, History};
use super::phase::{L_NS, Phase, Scale, median2};
use super::settle::Settling;
use crate::device_clock::Quality;

/// The candidate window `W` on each side of `T`.
pub(crate) const W_NS: u64 = 200_000_000;
/// Candidates per side (`K`).
pub(crate) const K: usize = 9;
/// The bounded wait after the start is first seen Started (`mapping::WAIT_NS`, restated).
pub(crate) const WAIT_NS: u64 = 1_000_000_000;
/// The fewest observations a basis span holds (check 1): the smallest set whose median survives
/// one outlier, which also gives the level check two windows.
pub(crate) const N_MIN: usize = 3;
/// PROVISIONAL (to be confirmed in qualification): the level check's bound (check 3). A step of
/// size `d` inside the span moves the sliding medians by about `d`, so this bound at `L` detects
/// the steps the comparisons call changes and absorbs those the design accepts (E3). On the
/// Focusrite trace the medians' spread is 0.085 / 0.102 ms over windows of 18 and at most 1.77 ms
/// over windows of four or more.
pub(crate) const B_LEVEL_NS: i128 = 2_000_000;
/// The level check's widest window: 18 observations (two of the trace's nine-callback periods).
const WINDOW: usize = 18;
/// The start's own block may deviate from the level around it by at most this (the maintainer's
/// ruling of 2026-12-16): the design's existing scatter magnitude `S` as one universal limit, plus
/// 1 ns for timestamp quantization at the boundary. Beyond it the start is Unplaced.
pub(crate) const OWN_BLOCK_NS: i128 = super::phase::S_NS + 1;

/// Why a start is still pending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wait {
    /// Coverage, the after side, the successor or a veto comparison are not complete yet.
    Awaiting,
    /// A pending dispatch candidate touches the region or the settling second.
    OpenRun,
}

/// Which check left a start `Unstable` (for the log).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    /// An interval touches the region (check 5).
    Touching,
    /// The containing observation has no successor on its placement segment.
    NoSubsequent,
    /// The placed frame moved out of its observation twice, or out of its segment.
    Coverage,
    /// Unresolved at the deadline: what the start was waiting for.
    Deadline(Wait),
    /// Fewer than [`N_MIN`] observations in the basis span (check 1).
    Few,
    /// The level is not stable over the basis span (check 3).
    Level,
    /// A callback earlier than the callback level by more than `L` (check 4).
    Callback,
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

/// A refusal's reason: the start is UNPLACED (design section a line 13).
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

/// The first Exact condition an Estimated start failed (for the log).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Short {
    /// The second before the start holds an entry that is not an admitted valid observation, or
    /// has been evicted.
    Span,
    /// The capture phases of that second do not all lie within `L` of each other.
    Range,
    /// A callback of that second is earlier than the callback level by more than `L`.
    Callback,
    /// The used stamps include arrival-only timing.
    Arrival,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// Placed exactly: `n` observations in the basis span, `settled` the first frame of the
    /// supported span when an interval lay before the region (E5).
    Exact {
        frame: u64,
        quality: Quality,
        n: usize,
        settled: Option<u64>,
        /// The doubled scaled capture level `F` was placed from ([`frame_of`]'s `med2`): the
        /// latch's line, on which the press of a punch is placed too.
        level2: i128,
    },
    /// Placed on the observed level with its timing basis, labeled estimated.
    Estimated {
        frame: u64,
        quality: Quality,
        why: Short,
        /// As [`Decision::Exact`]'s.
        level2: i128,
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
    /// The outcome class and the placed frame.
    pub(crate) fn verdict(&self) -> (Verdict, Option<u64>) {
        match *self {
            Self::Exact { frame, .. } => (Verdict::Exact, Some(frame)),
            Self::Estimated { frame, .. } => (Verdict::Estimated, Some(frame)),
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

/// The level check's window for a span of `n` observations: [`WINDOW`] when the span holds two of
/// them, otherwise the largest even number not above half the span (at least two), so the check
/// always compares at least two windows.
pub(crate) fn level_window(n: usize) -> usize {
    if n >= 2 * WINDOW { WINDOW } else { (n / 2 / 2 * 2).max(2) }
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
        trace!(
            "decide T {} at now {:?} (deadline {}, past {past}); entries 0..{}; anchor (first evidence at or after T): entry {anchor}",
            super::trace::host(t_ns),
            now_ns.map(super::trace::host),
            super::trace::host(deadline_ns),
            self.pushed
        );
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
            trace!(
                "  provisional level around entry {base}: {} -> F^ = frame {f_hat}, in entry {c} ({:?}); same segment as {base}: {}",
                super::trace::at(scale.r, med2, 2),
                entry.class,
                self.same_segment(c, base)
            );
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
            trace!(
                "  candidates around c = entry {c}: before {:?} (stop {:?}), after {:?} (stop {:?}); even support {:?}, capture phases {:?}; level {} -> F = frame {frame}, in entry {:?}",
                &before.seqs[..before.len],
                before.stop,
                &after.seqs[..after.len],
                after.stop,
                &support.used[..support.n],
                values[..support.n].iter().map(|&v| super::trace::at(scale.r, v, 1)).collect::<Vec<_>>(),
                super::trace::at(scale.r, med2, 2),
                self.containing(frame)
            );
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
    fn region_touched(&self, support: &Support, scope: u64) -> bool {
        self.region(support).is_some_and(|(_, start, end)| self.store.records().iter().any(|r| r.scope == scope && r.touches_region(start, end)))
    }

    /// `frame` is the final estimate `F`; `f_hat` the provisional `F̂`, from which the settling
    /// second and the Exact span count back (design line 8).
    fn decide_support(&self, scope: u64, support: &Support, med2: i128, frame: u64, f_hat: u64, past: bool) -> Decision {
        let hold = |wait: Wait, reason: Refusal| if past { Decision::Refused(reason) } else { Decision::Pending(wait) };
        let unstable = |cause| Decision::Refused(Refusal::Unstable(cause));
        let waiting = |wait| hold(wait, Refusal::Unstable(Cause::Deadline(wait)));
        let c = support.c;
        let Some((first, region_start, region_end)) = self.region(support) else { return unstable(Cause::Coverage) };
        trace!(
            "  region: entries from {first}, frames [{region_start}, {region_end}); scope {scope}; recorded intervals in the store: {}; touching the region: {}",
            self.store.records().len(),
            self.region_touched(support, scope)
        );
        // Check 5: a recorded change touching the region.
        if self.region_touched(support, scope) {
            return unstable(Cause::Touching);
        }
        trace!(
            "  successor entry {}: {:?}; veto pending: {:?}; after side stop: {:?}; open admission-failure run: {:?}",
            c + 1,
            self.entry(c + 1).map(|e| e.class),
            self.veto_pending().map(|v| v.boundary),
            support.after.stop,
            self.failures
        );
        // The containing observation's successor on its segment.
        match self.entry(c + 1) {
            None => return waiting(Wait::Awaiting),
            Some(e) if !e.is_evidence() => return unstable(Cause::NoSubsequent),
            Some(_) => {}
        }
        // A segment beginning at a generic evidence boundary waits for that boundary's veto.
        if self.veto_pending().is_some_and(|v| c > v.boundary) {
            return waiting(Wait::Awaiting);
        }
        // The after side complete: the decision is made at this step.
        if support.after.stop == Stop::End {
            return waiting(Wait::Awaiting);
        }
        // Check 5: a pending dispatch candidate touching the region holds the start.
        if let Some(stretch) = self.cmp.stretch.filter(|st| st.dispatch)
            && let Some(extent) = self.stretch_interval(stretch.first, stretch.last, super::Found::Dispatch)
            && extent.start_frame <= region_end
            && extent.end_frame >= region_start
        {
            return waiting(Wait::OpenRun);
        }
        // Check 5: the settling second after every interval before the region (E5), counted back
        // from the ESTIMATED start `F̂`, never the final `F` (they can straddle the threshold).
        let settled = match self.settling(f_hat, region_start, scope) {
            Settling::NotNeeded => None,
            Settling::Settled { since } => Some(since),
            Settling::Short { .. } => return Decision::Refused(Refusal::Changed),
            Settling::Dispatch => return waiting(Wait::OpenRun),
            Settling::Evicted => return Decision::Refused(Refusal::Capacity(Capacity::Evicted)),
        };
        // Check 2: coverage. The basis span runs from the region's first member to the newest
        // admitted entry, or to the end of `c`'s placement segment where an evidence boundary came
        // first (the entries after it are another segment's); every entry is read, no work bound
        // but the ring.
        let newest = self.pushed - 1;
        let mut last = first;
        while last < newest {
            match self.entry(last + 1) {
                None => return Decision::Refused(Refusal::Capacity(Capacity::Evicted)),
                Some(e) if !e.is_evidence() => break,
                Some(_) => last += 1,
            }
        }
        if self.entry(first).is_none() {
            return Decision::Refused(Refusal::Capacity(Capacity::Evicted));
        }
        let cut = last < newest;
        trace!(
            "  settling: {settled:?}; basis span entries {first}..={last} (newest entry {newest}{})",
            if cut { format!(", cut: entry {} is {:?}", last + 1, self.entry(last + 1).map(|e| e.class)) } else { String::new() }
        );
        let newest = last;
        // Check 1: enough observations.
        let n = usize::try_from(newest + 1 - first).unwrap_or(usize::MAX);
        trace!("  check 1 (count): n = {n}, N_MIN = {N_MIN}: {}", if n < N_MIN { "FAIL" } else { "pass" });
        if n < N_MIN {
            return unstable(Cause::Few);
        }
        // Check 3: the level stable.
        match self.level_stable(first, newest) {
            Some(true) => {}
            Some(false) => return unstable(Cause::Level),
            None => return unstable(Cause::Arithmetic),
        }
        // Check 3: the start's own block on the level around it.
        let Some(around2) = self.level_around(c, first, newest, Phase::Capture) else { return unstable(Cause::Arithmetic) };
        trace!(
            "  check 3 (own block): entry {c} capture phase {:?} against the level around it {}: deviation {:?}, limit {}",
            self.phase(c, Phase::Capture).map(|v| super::trace::at(self.scale().r, v, 1)),
            super::trace::at(self.scale().r, around2, 2),
            self.phase(c, Phase::Capture).and_then(|v| v.checked_mul(2)?.checked_sub(around2)).map(|d| super::trace::dur(self.scale().r, d, 2)),
            super::trace::dur(self.scale().r, OWN_BLOCK_NS * self.scale().r, 1)
        );
        match self.phase(c, Phase::Capture).and_then(|v| v.checked_mul(2)?.checked_sub(around2)).zip(doubled(self, OWN_BLOCK_NS)) {
            Some((d, l2)) if d.abs() <= l2 => {}
            Some(_) => return unstable(Cause::Level),
            None => return unstable(Cause::Arithmetic),
        }
        // Check 4: the callback agrees, against the callback level around the start.
        let Some(cb_med2) = self.level_around(c, first, newest, Phase::Callback) else { return unstable(Cause::Arithmetic) };
        match self.callbacks_agree(first, newest, cb_med2) {
            Some(true) => {}
            Some(false) => return unstable(Cause::Callback),
            None => return unstable(Cause::Arithmetic),
        }
        // The basis holds: Estimated, or Exact where every Exact condition holds.
        let quality = support.used[..support.n].iter().filter_map(|&s| self.entry(s)).map(|e| e.quality).fold(Quality::Measured, lowest);
        let estimated = |why| Decision::Estimated { frame, quality, why, level2: med2 };
        if quality == Quality::Arrival {
            return estimated(Short::Arrival);
        }
        // Exact reads through to the frontier: an evidence boundary after the start is not Exact.
        trace!("  quality {quality:?}; Exact span (the second before F^ = {f_hat}): {:?}, cut {cut}", self.exact_span(f_hat, first, scope));
        let Some(span_first) = self.exact_span(f_hat, first, scope).filter(|_| !cut) else { return estimated(Short::Span) };
        match (self.within_level_limit(span_first, newest, med2), self.callbacks_agree(span_first, newest, cb_med2)) {
            (Some(true), Some(true)) => Decision::Exact { frame, quality, n, settled, level2: med2 },
            (Some(true), _) => estimated(Short::Callback),
            _ => estimated(Short::Range),
        }
    }

    /// Check 3 over entries `first..=last` (every one evidence): the doubled even medians of `φ`
    /// over every window of [`level_window`] consecutive observations lie within [`B_LEVEL_NS`] of
    /// each other. None on overflow.
    fn level_stable(&self, first: u64, last: u64) -> Option<bool> {
        let n = usize::try_from(last + 1 - first).ok()?;
        let m = level_window(n);
        let (mut low, mut high) = (i128::MAX, i128::MIN);
        let mut window = [0i128; WINDOW];
        for start in first..=last + 1 - m as u64 {
            for (slot, seq) in window.iter_mut().zip(start..start + m as u64) {
                *slot = self.phase(seq, Phase::Capture)?;
            }
            let med2 = median2(&window[..m])?;
            trace!("  check 3 (sliding level): window of {m} from entry {start}: median {}", super::trace::at(self.scale().r, med2, 2));
            (low, high) = (low.min(med2), high.max(med2));
        }
        let bound2 = self.scale().ns(B_LEVEL_NS)?.checked_mul(2)?;
        trace!(
            "  check 3 (sliding level): spread {} against B_LEVEL {}: {}",
            super::trace::dur(self.scale().r, high - low, 2),
            super::trace::dur(self.scale().r, bound2, 2),
            if high - low <= bound2 { "pass" } else { "FAIL" }
        );
        Some(high.checked_sub(low)? <= bound2)
    }

    /// The doubled even median of `phase` over the (up to) eighteen entries of `first..=last`
    /// nearest `c`, an even number of them where there are at least two (every one evidence): the
    /// level around the start.
    fn level_around(&self, c: u64, first: u64, last: u64, phase: Phase) -> Option<i128> {
        let from = c.saturating_sub(WINDOW as u64 / 2 - 1).max(first);
        let to = (from + WINDOW as u64 - 1).min(last);
        let mut from = to.saturating_sub(WINDOW as u64 - 1).max(first);
        let mut to = to;
        // Made even (an alternating stream's two phases balance): an odd count of at least three
        // loses its member farthest from `c`.
        if (to + 1 - from) % 2 == 1 && to + 1 - from >= 3 {
            if c - from > to - c { from += 1 } else { to -= 1 }
        }
        let mut values = [0i128; WINDOW];
        for (slot, seq) in values.iter_mut().zip(from..=to) {
            *slot = self.phase(seq, phase)?;
        }
        trace!("  level around entry {c} in {phase:?}: entries {from}..={to}");
        median2(&values[..usize::try_from(to + 1 - from).ok()?])
    }

    /// Check 4 over entries `first..=last` (every one evidence): no host callback phase `ψ` earlier
    /// than the doubled callback level `level2` by more than `L`. None on overflow.
    fn callbacks_agree(&self, first: u64, last: u64, level2: i128) -> Option<bool> {
        let l2 = self.scale().ns(L_NS)?.checked_mul(2)?;
        trace!(
            "  check 4 (callback): entries {first}..={last} against the callback level {}, limit -{}",
            super::trace::at(self.scale().r, level2, 2),
            super::trace::dur(self.scale().r, l2, 2)
        );
        for seq in first..=last {
            trace!(
                "    entry {seq}: callback phase {:?}, off the level {:?}",
                self.phase(seq, Phase::Callback).map(|v| super::trace::at(self.scale().r, v, 1)),
                self.phase(seq, Phase::Callback).and_then(|v| v.checked_mul(2)?.checked_sub(level2)).map(|d| super::trace::dur(self.scale().r, d, 2))
            );
            if self.phase(seq, Phase::Callback)?.checked_mul(2)?.checked_sub(level2)? < -l2 {
                return Some(false);
            }
        }
        Some(true)
    }

    /// Whether every capture phase of entries `first..=last` lies within `L` of every other, and
    /// the placement level `med2` within their range (None on overflow).
    fn within_level_limit(&self, first: u64, last: u64, med2: i128) -> Option<bool> {
        let (mut low, mut high) = (i128::MAX, i128::MIN);
        for seq in first..=last {
            let value = self.phase(seq, Phase::Capture)?;
            (low, high) = (low.min(value), high.max(value));
        }
        let l = self.scale().ns(L_NS)?;
        Some(high.checked_sub(low)? <= l && 2 * low <= med2 && med2 <= 2 * high)
    }

    /// The first entry of the Exact span: the second of nominal frames before `f_hat`, from the
    /// scope's first entry at the earliest, every entry of it from there to `first` an admitted
    /// valid observation still in the ring. None where one is not (an evidence boundary inside
    /// that second, a hole, an eviction).
    fn exact_span(&self, f_hat: u64, first: u64, scope: u64) -> Option<u64> {
        let from = f_hat.saturating_sub(u64::from(self.rate));
        // The scope's first entry: the generation's first, or the one after its declared break.
        let floor = if scope == 0 { 0 } else { scope + 1 };
        let mut seq = first;
        while seq > floor {
            let previous = self.entry(seq - 1)?;
            if previous.end() <= from {
                break;
            }
            if !previous.is_evidence() {
                return None;
            }
            seq -= 1;
        }
        Some(seq)
    }
}

/// `ns` doubled in `history`'s scaled units.
fn doubled(history: &History, ns: i128) -> Option<i128> {
    history.scale().ns(ns)?.checked_mul(2)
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
