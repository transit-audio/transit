//! Four-point comparisons of an input's timing (design section a line 6 i to iii): groups, per-phase
//! establishment, exhibited alternation, observed-slope drift, the split test, finalization by the
//! KNOWN END, and dispatch candidates with their bounded recovery.
use super::history::{Entry, Found, History, Interval};
use super::phase::{L_NS, Phase, S_NS, SPARSE_NS, Scale, Slope, alternates, median2, residual_ns, residual_within, within_count};

/// A group's level in one phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Level {
    /// The even median, doubled (scaled units).
    pub med2: i128,
    pub established: bool,
    pub alternates: bool,
    pub slope: Slope,
}

/// A four-point group (or a two-point one): its members' first frames and its level per phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Group {
    /// The first and last member's sequence.
    pub first: u64,
    pub last: u64,
    /// The sum and count of the members' first frames (the group's mean first frame).
    pub frame_sum: i128,
    pub count: i128,
    pub capture: Level,
    pub callback: Level,
    pub backend: Level,
}

impl Group {
    /// The group of `members` (in frame order, two or four of them).
    pub(crate) fn of(scale: Scale, members: &[Entry]) -> Option<Group> {
        let count = members.len();
        if !(2..=4).contains(&count) {
            return None;
        }
        let mut frames = [0i128; 4];
        for (frame, member) in frames.iter_mut().zip(members) {
            *frame = i128::from(member.first_frame);
        }
        let frames = &frames[..count];
        let phase_level = |phase| -> Option<Level> {
            let mut values = [0i128; 4];
            for (value, member) in values.iter_mut().zip(members) {
                *value = scale.value(member, phase)?;
            }
            Some(level(scale, &values[..count], frames))
        };
        Some(Group {
            first: 0,
            last: 0,
            frame_sum: frames.iter().sum(),
            count: count as i128,
            capture: phase_level(Phase::Capture)?,
            callback: phase_level(Phase::Callback)?,
            backend: phase_level(Phase::Backend)?,
        })
    }
    pub(crate) fn level(&self, phase: Phase) -> &Level {
        match phase {
            Phase::Capture => &self.capture,
            Phase::Callback => &self.callback,
            Phase::Backend => &self.backend,
        }
    }
}

/// The level of `values` (scaled, frame order) with first frames `frames`: established when at
/// least two thirds lie within `L` of the even median, or when the values demonstrably alternate
/// and two thirds lie within `S`. The slope: four members, the difference of the two adjacent
/// pair centers over their distance; two members, their own slope; either above 0.005 is zero.
pub(crate) fn level(scale: Scale, values: &[i128], frames: &[i128]) -> Level {
    let Some(med2) = median2(values) else {
        return Level { med2: 0, established: false, alternates: false, slope: Slope::ZERO };
    };
    let need = (2 * values.len()).div_ceil(3);
    let alternating = alternates(scale, values, med2);
    let established = within_count(scale, values, med2, L_NS) >= need || (alternating && within_count(scale, values, med2, S_NS) >= need);
    let slope = match (values, frames) {
        ([a, b, c, d], [fa, fb, fc, fd]) => slope(scale, (c + d) - (a + b), (fc + fd) - (fa + fb)),
        ([a, b], [fa, fb]) => slope(scale, b - a, fb - fa),
        _ => Slope::ZERO,
    };
    Level { med2, established, alternates: alternating, slope }
}

fn slope(scale: Scale, rise: i128, run_frames: i128) -> Slope {
    scale.frames(run_frames).map_or(Slope::ZERO, |den| Slope::supported(rise, den))
}

/// The comparison of two groups in one phase: the residual after the common supported drift over
/// the distance of their mean first frames.
pub(crate) fn displaced(scale: Scale, before: &Group, after: &Group, phase: Phase, limit_ns: i128) -> bool {
    let (b, a) = (before.level(phase), after.level(phase));
    let slope = Slope::common(b.slope, a.slope);
    let (dist_num, dist_den) = distance(before, after);
    let within = a.med2.checked_sub(b.med2).and_then(|delta2| residual_within(scale, delta2, slope, dist_num, dist_den, limit_ns));
    within != Some(true)
}

/// The residual in ns between two groups in one phase (logs and measured maxima only).
pub(crate) fn residual(scale: Scale, before: &Group, after: &Group, phase: Phase) -> f64 {
    let (b, a) = (before.level(phase), after.level(phase));
    let (dist_num, dist_den) = distance(before, after);
    residual_ns(scale, a.med2 - b.med2, Slope::common(b.slope, a.slope), dist_num, dist_den)
}

/// The distance between two groups' mean first frames, `num / den` frames.
fn distance(before: &Group, after: &Group) -> (i128, i128) {
    (after.frame_sum * before.count - before.frame_sum * after.count, before.count * after.count)
}

/// One evaluated four-point split.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Split {
    pub before: Group,
    pub after: Group,
    /// Both groups establish in `φ` and the `φ` residual is within `L`.
    pub capture_clean: bool,
    /// Clean in `φ` and in `ψ`.
    pub clean: bool,
}

impl Split {
    pub(crate) fn of(scale: Scale, before: Group, after: Group) -> Split {
        let phase_clean =
            |phase| before.level(phase).established && after.level(phase).established && !displaced(scale, &before, &after, phase, L_NS);
        let capture_clean = phase_clean(Phase::Capture);
        Split { before, after, capture_clean, clean: capture_clean && phase_clean(Phase::Callback) }
    }
}

/// What finalizing the split after observation `s` found. A stack value, never stored: boxing the
/// large variant would allocate on the clock worker.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// A side is not yet known (its sparseness or its members).
    Pending,
    /// A side has fewer than two observations: the split marks nothing.
    Unevaluated,
    Final(Split),
}

/// A stretch of consecutive not-clean four-point splits `first|first+1` to `last|last+1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stretch {
    pub first: u64,
    pub last: u64,
    /// Every split in it is clean in `φ`: a pending DISPATCH CANDIDATE, not yet an interval.
    pub dispatch: bool,
    /// The before group of its first split and the after group of its last split.
    pub before: Group,
    pub after: Group,
}

/// A dispatch candidate that cleared: its splits, the push that cleared it, and its after flank
/// (the RECOVERED callback level).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cleared {
    pub first: u64,
    pub last: u64,
    pub at: u64,
    pub recovered: Group,
}

/// The comparisons' incremental state.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Comparisons {
    /// The next split `s|s+1` to finalize (or the next entry to pass).
    pub next: u64,
    pub stretch: Option<Stretch>,
    pub cleared: Option<Cleared>,
    /// Splits finalized, and how many of them were not clean.
    pub finalized: u64,
    pub not_clean: u64,
    /// The largest `|residual|` of a clean split per phase (`φ`, `ψ`), in ns, for logs.
    pub max_residual_ns: [f64; 2],
    /// The next split whose dense comparison is due.
    pub dense_next: u64,
    /// Dense comparisons evaluated and how many found a detection.
    pub dense_evaluated: u64,
    pub dense_found: u64,
    /// The lowest and highest dense residual in either phase, in ns, for logs.
    pub dense_range_ns: Option<(f64, f64)>,
    /// The veto comparison waiting for its after group, and how many were evaluated and found.
    pub veto: Option<super::veto::Veto>,
    pub vetoes: u64,
    pub vetoes_found: u64,
    /// Excursions recorded and the newest (`excursion.rs`), for logs.
    pub excursions: u64,
    pub last_excursion: Option<Interval>,
}

impl History {
    #[cfg(test)]
    pub(crate) fn comparisons(&self) -> &Comparisons {
        &self.cmp
    }

    pub(crate) fn scale(&self) -> Scale {
        Scale::new(self.rate)
    }

    /// The four-point split after evidence entry `s` (pure: recomputed from the entries).
    pub(crate) fn split_after(&self, s: u64) -> Outcome {
        let scale = self.scale();
        let (Some(last), Some(next)) = (self.entry(s), self.entry(s + 1)) else {
            return Outcome::Pending;
        };
        if !last.is_evidence() || !next.is_evidence() {
            return Outcome::Unevaluated;
        }
        let edge = i128::from(next.first_frame);
        let Some((after_k, after)) = self.after_side(s + 1) else {
            return Outcome::Pending;
        };
        let (before_k, ordered) = self.before_side(s, edge);
        if after_k < 2 || before_k < 2 {
            return Outcome::Unevaluated;
        }
        let (Some(mut b), Some(mut a)) = (Group::of(scale, &ordered[..before_k]), Group::of(scale, &after[..after_k])) else {
            // Arithmetic out of range: nothing establishes.
            return Outcome::Unevaluated;
        };
        (b.first, b.last, a.first, a.last) = (s + 1 - before_k as u64, s, s + 1, s + after_k as u64);
        Outcome::Final(Split::of(scale, b, a))
    }

    /// The after side of a split whose first after member is evidence entry `first`: its size `k`
    /// and members, once its sparseness is known by the known end (None while it is not); `k`
    /// below two when a boundary cuts it short.
    pub(super) fn after_side(&self, first: u64) -> Option<(usize, [Entry; 4])> {
        let scale = self.scale();
        let edge = i128::from(self.entry(first)?.first_frame);
        // Up to four evidence entries, a cut by a non-evidence entry being known.
        let mut after = [Entry::EMPTY; 4];
        let mut count = 0;
        let mut cut = false;
        for (i, slot) in after.iter_mut().enumerate() {
            match self.entry(first + i as u64) {
                Some(e) if e.is_evidence() => {
                    *slot = *e;
                    count += 1;
                }
                Some(_) => {
                    cut = true;
                    break;
                }
                None => break,
            }
        }
        let k = if count == 4 {
            if scale.within(i128::from(after[3].first_frame) - edge, SPARSE_NS) { 4 } else { 2 }
        } else if count >= 2 && !scale.within(i128::from(after[count - 1].end()) - edge, SPARSE_NS) {
            // Known end: the fourth starts after this one ends, beyond 100 ms.
            2
        } else if cut {
            count.min(2)
        } else {
            return None;
        };
        Some((k, after))
    }

    /// The before side of a split at frame `edge` whose last before member is entry `last`: up to
    /// four evidence entries back to the segment's start (or the ring's), its size `k` and its
    /// members in frame order.
    pub(super) fn before_side(&self, last: u64, edge: i128) -> (usize, [Entry; 4]) {
        let scale = self.scale();
        let mut before = [Entry::EMPTY; 4];
        let mut count = 0;
        for (i, slot) in before.iter_mut().enumerate() {
            match last.checked_sub(i as u64).and_then(|seq| self.entry(seq)) {
                Some(e) if e.is_evidence() => {
                    *slot = *e;
                    count += 1;
                }
                _ => break,
            }
        }
        let k = if count == 4 && scale.within(edge - i128::from(before[3].first_frame), SPARSE_NS) { 4 } else { count.min(2) };
        // The nearest `k`, in frame order.
        let mut ordered = [Entry::EMPTY; 4];
        for (slot, e) in ordered.iter_mut().zip(before[..k].iter().rev()) {
            *slot = *e;
        }
        (k, ordered)
    }

    /// Finalize every split whose sides the newest entries complete, in order, then run the dense
    /// comparisons that became due. Bounded: each entry is passed once and each split finalized
    /// once; the unprocessed entries at a push are the at most four whose splits wait for their
    /// after side plus the at most two the push stored.
    pub(crate) fn compare(&mut self) {
        while self.cmp.next < self.pushed {
            let s = self.cmp.next.max(self.oldest());
            self.cmp.next = s;
            let Some(entry) = self.entry(s).copied() else {
                break;
            };
            if !entry.is_evidence() {
                self.evidence_boundary();
                self.veto_boundary(s, entry.class);
                self.cmp.next = s + 1;
                continue;
            }
            self.veto_evidence(s);
            match self.split_after(s) {
                Outcome::Pending => break,
                Outcome::Unevaluated => self.judge_entry(s),
                Outcome::Final(split) => {
                    self.finalized(s, split);
                    self.judge_entry(s);
                }
            }
            self.cmp.next = s + 1;
        }
        self.evaluate_veto();
        self.dense_comparisons();
    }

    fn finalized(&mut self, s: u64, split: Split) {
        let scale = self.scale();
        self.cmp.finalized += 1;
        if split.clean {
            for (max, phase) in self.cmp.max_residual_ns.iter_mut().zip([Phase::Capture, Phase::Callback]) {
                *max = max.max(residual(scale, &split.before, &split.after, phase).abs());
            }
            match self.cmp.stretch.take() {
                Some(stretch) if stretch.dispatch => {
                    // The split after the candidate's last finalized clean: it clears when the
                    // host AND backend callback levels are both back within `L` between its flanks.
                    let recovered = !displaced(scale, &stretch.before, &stretch.after, Phase::Callback, L_NS)
                        && !displaced(scale, &stretch.before, &stretch.after, Phase::Backend, L_NS);
                    if recovered {
                        self.cmp.cleared = Some(Cleared { first: stretch.first, last: stretch.last, at: self.pushed, recovered: stretch.after });
                    } else {
                        self.open_interval(stretch.first, stretch.last, Found::Dispatch, false);
                    }
                }
                // The split after a four-point stretch finalized clean: its end is final.
                Some(_) => self.store.close_open(),
                None => {}
            }
            return;
        }
        self.cmp.not_clean += 1;
        match self.cmp.stretch {
            None => {
                let dispatch = split.capture_clean;
                self.cmp.stretch = Some(Stretch { first: s, last: s, dispatch, before: split.before, after: split.after });
                if !dispatch {
                    self.open_interval(s, s, Found::FourPoint, true);
                }
            }
            Some(mut stretch) => {
                stretch.last = s;
                stretch.after = split.after;
                if stretch.dispatch && !split.capture_clean {
                    // Loss of `φ` establishment while pending: an interval at once.
                    stretch.dispatch = false;
                    self.open_interval(stretch.first, s, Found::Dispatch, true);
                } else if !stretch.dispatch {
                    self.extend_interval(stretch.first, s);
                }
                self.cmp.stretch = Some(stretch);
            }
        }
    }

    /// An evidence or declared boundary ends the segment: an open stretch ends there (a pending
    /// dispatch candidate becomes an interval at once).
    fn evidence_boundary(&mut self) {
        match self.cmp.stretch.take() {
            Some(stretch) if stretch.dispatch => self.open_interval(stretch.first, stretch.last, Found::Dispatch, false),
            // A four-point stretch ends at the boundary: its end is final.
            Some(_) => self.store.close_open(),
            None => {}
        }
    }

    /// The interval of splits `first|first+1` to `last|last+1`: `[end of first, first frame of
    /// last+1)`, a new detection (`open`: a stretch that may still extend).
    fn open_interval(&mut self, first: u64, last: u64, found_by: Found, open: bool) {
        if let Some(interval) = self.stretch_interval(first, last, found_by) {
            self.report(interval, true, open);
        }
    }

    /// The open stretch now ends at `last|last+1`.
    fn extend_interval(&mut self, first: u64, last: u64) {
        if let Some(interval) = self.stretch_interval(first, last, Found::FourPoint) {
            self.report(interval, false, true);
        }
    }

    pub(super) fn stretch_interval(&self, first: u64, last: u64, found_by: Found) -> Option<Interval> {
        let (a, b) = (self.entry(first)?, self.entry(last + 1)?);
        Some(Interval { start_frame: a.end(), end_frame: b.first_frame, start_host: a.host_ns, end_host: b.host_ns, found_by })
    }
}
