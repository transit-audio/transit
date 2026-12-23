//! The generated family of displaced input stamps (from #834), judged by the S-D oracle of the
//! recording-start placement design: displacement lengths 1 to 16 callbacks; 256, 1024 and
//! 4096-frame periods; 44.1, 48 and 96 kHz; capture-only, host-only and common displacements, both
//! signs where the input direction allows; magnitudes just above 2, 3 and 20 ms; the start latched
//! before, within and after the displacement, on a fresh stream and on an established one; fixed and
//! variable blocks, a worker stepping every 5 ms and one that falls behind; and 20.1 ms dropouts.
//!
//! The oracle ([`judge`]) judges each outcome from the generator's own ground truth (the true
//! capture line and every event it injected, with its size, kind and position), never from a
//! placement estimator:
//! - O1: the truth is the rig's frame captured at the start's host time;
//! - O2: a case with no injected event places exactly (within one frame); any refusal fails;
//! - O3: Exact fails when an undeclared event larger than 2 ms lies within the start's comparison
//!   reach (nine observations each side, nine more for the dense comparison, within the extended
//!   window) or less than one settling second of acquisition before the start; exceptions: E5 (the
//!   settling second after the FINAL end of the last event's interval, which the oracle bounds from
//!   the generator: at most [`final_end_blocks`] blocks past the event; between the settling second
//!   after the event and that bound both a refusal and a placement on the stamps' line pass) and E1
//!   (a return the generator delivers after the decision committed) place within one frame of the
//!   stamps' line;
//! - O5: a refusal is admissible only with an event within reach or within the settling second
//!   before the start (the coarse reason until reasons are expressed);
//! - O6: any approximate placement of a separate input fails.
use super::contract::PLACEMENT_FROM_OBSERVATIONS;
use super::displaced::{Blocks, Cadence, Case, Kind, Shift};
use super::displaced_census::assert_census;
use super::displaced_stream::{Outcome, Run, record};

pub(super) const RATES: [u64; 3] = [44_100, 48_000, 96_000];
pub(super) const KINDS: [Kind; 3] = [Kind::Capture, Kind::Host, Kind::Common];
pub(super) const MAGNITUDES: [i64; 3] = [2_100_000, 3_100_000, 20_100_000];
/// The window (design W).
const WINDOW_NS: u64 = 200_000_000;
/// The settling second of acquisition (design SETTLE).
const SETTLE_NS: u64 = 1_000_000_000;
/// Nine candidates, the region's edge split and nine more for the dense comparison.
const REACH_BLOCKS: u64 = 19;
/// Candidates per side (design K).
const CANDIDATES: u64 = 9;
/// A side is sparse when its fourth-nearest observation starts beyond this (design line 6 i).
const SPARSE_NS: u64 = 100_000_000;
/// Observations per side of a dense comparison.
const DENSE_SIDE: u64 = 9;
/// How far past an event's first block its interval's final end can lie, in blocks, plus one block
/// for the start's own position (the settling second counts back from the estimate). Where four
/// of the shortest blocks can start within 100 ms (dense groups), a dense comparison sees the
/// event while its nine-observation before side still holds an observation before it (a split at
/// most eight blocks past the event) and its interval excludes all eighteen observations (nine
/// more): seventeen blocks. Otherwise only the four-point comparison runs: a group of at most four
/// still holds a block before the event at most three blocks past it, and the interval ends at the
/// first frame after the after group's first member: five blocks.
fn final_end_blocks(case: &Case) -> u64 {
    let shortest = match case.blocks {
        Blocks::Eighths => case.period * 3 / 4,
        _ => case.period,
    };
    if 3 * shortest * 1_000_000_000 / case.rate <= 100_000_000 { 18 } else { 6 }
}

/// What the map placement gave on each period before the switch (main 892c4301): (failures,
/// cases), 15,019 of 15,123.
const MAIN_FAILURES: [(u64, usize, usize); 3] = [(256, 4_860, 4_878), (1_024, 5_016, 5_034), (4_096, 5_143, 5_211)];

/// What observed placement gives on each period, MEASURED: zero failures of 15,123 (b076k-scratch
/// logs every case's class). At the switch it was 1,071 (392, 462, 217): 1,070 Exacts across an
/// undeclared excursion above 2 ms of one or two blocks, which the robust levels outvoted and no
/// interval recorded (the sweep ruling's DECISION WRONG; corrected then by excursion detection,
/// since replaced by the three outcomes' Exact span), and one refusal whose edge split the oracle's reach did
/// not reconstruct (ORACLE; corrected by [`edge_reach`]). No exemption: every case is judged.
/// Any failing outcome must still be a refusal or an Exact within one frame of the truth
/// ([`Tally::off_truth`]).
const OBSERVED_FAILURES: [(u64, usize); 3] = [(256, 0), (1_024, 0), (4_096, 0)];

#[derive(Clone, Copy, Debug)]
pub(super) enum Latch {
    Before,
    Within,
    After,
}

/// The first displaced callback: 2 on a fresh stream; on an established one, the first after 700 ms
/// (and at least the eighth).
pub(super) fn first_displaced(case: &Case, established: bool) -> u64 {
    if established { case.callback_at(700_000_000).max(8) } else { 2 }
}

pub(super) fn latch(case: &Case, from: u64, len: u64, at: Latch) -> u64 {
    match at {
        Latch::Before => case.middle(from - 1),
        Latch::Within => case.middle(from + len / 2),
        Latch::After => case.middle(from + len + 1),
    }
}

/// An injected event: a step in the stamps' paired capture phase (or a dropout) at the split before
/// block `block`.
#[derive(Clone, Copy, Debug)]
struct Event {
    block: u64,
    /// The block's true capture time.
    at: u64,
    /// When the block is delivered.
    delivered: u64,
    /// A displacement's return (its plateau ends here).
    returns: bool,
    /// It moves the host stamps (a host-only or common displacement): host chronology is
    /// generation-wide (design line 2), so its effect is not confined to a history scope.
    host: bool,
    /// The event's size.
    ns: u64,
    /// It steps the paired capture phase (a dropout, or a capture, host or common displacement); a
    /// backend-only or dispatch displacement moves the callback phase alone: a disturbance that
    /// can make a start refuse, never a reason an Exact start is off its line (b076j).
    phase: bool,
}

/// The generator's events: every displacement's onset (unless it starts with the stream) and
/// return, and every dropout.
fn events(case: &Case) -> Vec<Event> {
    let event = |block: u64, returns: bool, host: bool, ns: u64, phase: bool| Event {
        block,
        at: case.true_ns(case.first_frame(block)),
        delivered: case.stamp(block).0,
        returns,
        host,
        ns,
        phase,
    };
    let mut all = Vec::new();
    for shift in &case.shifts {
        match shift.kind {
            Kind::Gap => all.push(event(shift.from, false, false, shift.ns.unsigned_abs(), true)),
            _ => {
                let host = matches!(shift.kind, Kind::Host | Kind::Common);
                let phase = matches!(shift.kind, Kind::Capture | Kind::Host | Kind::Common);
                if shift.from > 0 {
                    all.push(event(shift.from, false, host, shift.ns.unsigned_abs(), phase));
                }
                if let Some(end) = shift.from.checked_add(shift.len).filter(|_| shift.len != u64::MAX) {
                    all.push(event(end, true, host, shift.ns.unsigned_abs(), phase));
                }
            }
        }
    }
    all
}

/// O5's reach past the region's AFTER EDGE (the sweep ruling, section 3: the 200 ms window governs
/// candidate selection; it does not bound the observations an edge split compares). Reconstructed
/// from the generator's own truth, never from the decision: the candidates after `T` are the up to
/// nine blocks whose TRUE centers lie after `T` and within `W` (extended once by the longest block
/// among the candidates where a side has fewer than two); the region ends with the last of them,
/// `r`; the edge split `r|r+1` compares the after group of blocks `r+1..=r+k`, `k` four where block
/// `r+4` starts within 100 ms of `r+1` (dense) and otherwise two (sparse); a dense comparison at a
/// split `s` spans blocks `s-8..=s+9` and touches the region when `s-8 <= r+1`. An event whose step
/// lies in the edge split's after group, or inside such a dense span, can make the start refuse
/// Unstable, but only once the observations that carry it are DELIVERED by the decision's
/// commitment (the worker's drain cadence decides which are): the event's block for the edge split,
/// the span's last block for a dense comparison. Outside this reach O5 still refuses a refusal.
fn edge_reach(case: &Case, block: u64, resolved_at: Option<u64>, e: &Event) -> bool {
    let Some(resolved) = resolved_at else { return false };
    if e.block <= block || e.delivered > resolved {
        return false;
    }
    let t = case.at();
    let center = |k: u64| case.opened + case.middle(k);
    let ns = |frames: u64| frames * 1_000_000_000 / case.rate;
    let first_after = if center(block) > t { block } else { block + 1 };
    let after = |w: u64| (first_after..first_after + CANDIDATES).take_while(|&k| center(k) - t <= w).collect::<Vec<u64>>();
    let before = |w: u64| (0..first_after).rev().take(CANDIDATES as usize).take_while(|&k| t - center(k) <= w).collect::<Vec<u64>>();
    let (b, mut a) = (before(WINDOW_NS), after(WINDOW_NS));
    if a.len() < 2 || b.len() < 2 {
        let longest = a.iter().chain(&b).map(|&k| case.frames(k)).max().unwrap_or(case.period);
        // Only the after side's extension moves the region's after edge.
        a = after(WINDOW_NS + ns(longest));
    }
    let r = a.last().copied().unwrap_or(block).max(block);
    let k = if ns(case.first_frame(r + 4) - case.first_frame(r + 1)) <= SPARSE_NS { 4 } else { 2 };
    let edge_split = (r + 1..=r + k).contains(&e.block);
    let s = e.block.saturating_sub(DENSE_SIDE).max(DENSE_SIDE - 1);
    let dense = s <= r + DENSE_SIDE && s + 1 - (DENSE_SIDE - 1) <= e.block && case.stamp(s + DENSE_SIDE).0 <= resolved;
    edge_split || dense
}

/// The frame the stamps' line gives at the start: the truth moved by the paired capture phase's
/// displacement of the block that holds it (`host + capture - callback`: a backend-only or a
/// dispatch displacement moves both of its terms, or neither, and leaves it).
fn stamps_frame(case: &Case, truth: u64, block: u64) -> u64 {
    let phase = |kind: Kind| matches!(kind, Kind::Capture | Kind::Host | Kind::Common);
    let moved: i64 = case.shifts.iter().filter(|s| phase(s.kind) && block >= s.from && block - s.from < s.len).map(|s| s.ns).sum();
    let frames = (i128::from(moved) * i128::from(case.rate) * 2 + i128::from(1_000_000_000i64) * i128::from(moved.signum())) / 2_000_000_000;
    u64::try_from(i128::from(truth) - frames).unwrap()
}

/// The oracle's verdict: the class a passing outcome falls in, or the failure kind.
fn judge(case: &Case, run: &Run) -> Result<&'static str, &'static str> {
    judge_outcome(case, run.outcome, run.truth, run.resolved_at)
}

/// [`judge`] from an outcome, the rig's truth and the decision's commit time.
fn judge_outcome(case: &Case, outcome: Outcome, truth: Option<u64>, resolved_at: Option<u64>) -> Result<&'static str, &'static str> {
    let truth = truth.expect("the sweep never latches inside a dropout");
    let t = case.at();
    let frame = truth - case.base_frame;
    let block = (0..).find(|&k| case.first_frame(k + 1) > frame).unwrap();
    let longest = (case.period * 5 / 4) * 1_000_000_000 / case.rate;
    // Generated cuts (the widened families, `displaced_widened.rs`; none in the original
    // population). A start in a block whose stamp is invalid has no timing (design line 3:
    // `NoTiming`), and one whose successor's is invalid has no subsequent observation on its
    // segment (line 3, confirmation 1c): a refusal is admissible there, Exact never in the first.
    let cut = |k: u64| case.unusable.contains(&k) || case.declares(k);
    if cut(block) {
        return match outcome {
            Outcome::Refused(_) => Ok("no timing"),
            Outcome::Pending => Err("pending"),
            _ => Err("O3 placed in a block without timing"),
        };
    }
    if cut(block + 1) && matches!(outcome, Outcome::Refused(_)) {
        return Ok("no subsequent");
    }
    // A declared reset begins a fresh history scope (design E1 and line 6 vi: nothing is compared
    // across it, the stamps after it are vouched): for a start after it, the events at or before
    // it are not events of its scope. A start before it keeps every event (never fewer checks).
    // One exception, for refusals only: a host-stamp event at or before the reset whose size
    // reaches past it (the host chronology is generation-wide, design line 2: a host step back makes
    // the observations after it fail admission until the host time catches up), so a refusal after
    // the reset is admissible.
    let scope = case.declared.iter().copied().filter(|&d| d < block).max();
    let all = events(case);
    let host_at_reset = scope.is_some_and(|d| all.iter().any(|e| e.block <= d && e.host && e.at + e.ns >= case.true_ns(case.first_frame(d + 1))));
    if host_at_reset && matches!(outcome, Outcome::Refused(_)) {
        return Ok("refused");
    }
    let events: Vec<Event> = all.into_iter().filter(|e| scope.is_none_or(|d| e.block > d)).collect();
    let after = |e: &Event| e.block > block && e.block - block <= REACH_BLOCKS && e.at.saturating_sub(t) <= WINDOW_NS + longest;
    let unsettled = |e: &Event| e.block <= block && t.saturating_sub(e.at) < SETTLE_NS;
    // E5 is measured from the interval's final end, not from the event: one block beyond the
    // event is not enough (RULING 1: the dense union ends up to 74.67 ms past a 256-frame step).
    let gray = |e: &Event| e.block <= block && (SETTLE_NS..SETTLE_NS + final_end_blocks(case) * longest).contains(&t.saturating_sub(e.at));
    let in_reach: Vec<&Event> = events.iter().filter(|e| after(e)).collect();
    let disturbed = !in_reach.is_empty() || events.iter().any(|e| unsettled(e) || gray(e) || edge_reach(case, block, resolved_at, e));
    // An Exact start is judged against the paired capture phase's events only.
    let phase_events: Vec<Event> = events.iter().copied().filter(|e| e.phase).collect();
    let in_reach_phase: Vec<&Event> = phase_events.iter().filter(|e| after(e)).collect();
    let on_stamps = |got: u64| got.abs_diff(stamps_frame(case, truth, block)) <= 1;
    // Further from the truth than 2 ms at the input rate plus a frame of rounding.
    let misplaced = |got: u64| got.abs_diff(truth) > case.limit();
    match outcome {
        Outcome::Pending => Err("pending"),
        // ESTIMATED (the three outcomes, b076e): judged for having its basis, its error against
        // the truth MEASURED (`Tally::estimated`), never asserted within 2 ms. A clean stream is
        // placed Exact (O2); a block without timing is never placed (above).
        Outcome::Approximate(_) if events.is_empty() => Err("O2 clean estimated"),
        Outcome::Approximate(_) => Ok("estimated"),
        Outcome::Refused(_) if events.is_empty() => Err("O2 clean refused"),
        Outcome::Refused(_) if !disturbed => Err("O5 refusal with nothing within reach or unsettled"),
        Outcome::Refused(_) => Ok("refused"),
        Outcome::Exact(got) if phase_events.is_empty() => {
            if got.abs_diff(truth) <= 1 {
                Ok("clean")
            } else {
                Err("O2 clean misplaced")
            }
        }
        Outcome::Exact(got) if !in_reach_phase.is_empty() => {
            // E1: every event within reach is a return delivered after the decision committed, and
            // the onset before it has settled.
            let late = in_reach_phase.iter().all(|e| e.returns && resolved_at.is_some_and(|at| e.delivered > at));
            if !late || phase_events.iter().any(|e| unsettled(e) || gray(e)) {
                Err(if misplaced(got) { "O3 exact across an event within reach, misplaced" } else { "O3 exact across an event within reach" })
            } else if on_stamps(got) {
                Ok("E1")
            } else {
                Err("E1 off the stamps' line")
            }
        }
        Outcome::Exact(got) if phase_events.iter().any(unsettled) => {
            Err(if misplaced(got) { "O3 exact within the settling second, misplaced" } else { "O3 exact within the settling second" })
        }
        Outcome::Exact(got) if phase_events.iter().any(gray) => {
            if on_stamps(got) {
                Ok("settling edge")
            } else {
                Err("settling edge off the stamps' line")
            }
        }
        Outcome::Exact(got) if phase_events.iter().any(|e| e.block <= block) => {
            if on_stamps(got) {
                Ok("E5")
            } else {
                Err("E5 off the stamps' line")
            }
        }
        Outcome::Exact(got) => {
            if on_stamps(got) {
                Ok("far")
            } else {
                Err("far event misplaced")
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Tally {
    pub cases: usize,
    pub classes: std::collections::BTreeMap<&'static str, usize>,
    pub failures: std::collections::BTreeMap<&'static str, Vec<String>>,
    /// Failing outcomes that are not a refusal or an Exact within one frame of the truth.
    pub off_truth: Vec<String>,
    /// Every passing Estimated start: its error against the truth in frames (signed), the rate,
    /// and the case's description.
    pub estimated: Vec<(i64, u64, String)>,
}

impl Tally {
    pub(super) fn add(&mut self, case: &Case, what: &str) {
        let run = record(case);
        self.cases += 1;
        match judge(case, &run) {
            Ok(class) => {
                *self.classes.entry(class).or_default() += 1;
                if let (Outcome::Approximate(got), Some(truth)) = (run.outcome, run.truth) {
                    let error = i64::try_from(i128::from(got) - i128::from(truth)).unwrap_or(i64::MAX);
                    self.estimated.push((error, case.rate, what.to_string()));
                }
            }
            Err(kind) => {
                let line = format!("{what}: {:?}, truth {:?}, resolved at {:?}", run.outcome, run.truth, run.resolved_at);
                let on_truth = match run.outcome {
                    Outcome::Refused(_) => true,
                    Outcome::Exact(got) => run.truth.is_some_and(|truth| got.abs_diff(truth) <= 1),
                    Outcome::Approximate(_) | Outcome::Pending => false,
                };
                if !on_truth {
                    self.off_truth.push(format!("{kind}: {line}"));
                }
                self.failures.entry(kind).or_default().push(line);
            }
        }
    }
    /// Take over `other`'s cases, after this tally's own.
    pub(super) fn append(&mut self, other: Self) {
        self.cases += other.cases;
        for (class, count) in other.classes {
            *self.classes.entry(class).or_default() += count;
        }
        for (kind, lines) in other.failures {
            self.failures.entry(kind).or_default().extend(lines);
        }
        self.off_truth.extend(other.off_truth);
        self.estimated.extend(other.estimated);
    }
    pub(super) fn failed(&self) -> usize {
        self.failures.values().map(Vec::len).sum()
    }
    /// Logs the classes and every failure under `label`.
    pub(super) fn log(&self, label: &str) {
        eprintln!("{label}: {} cases; passing classes {:?}; {} failures", self.cases, self.classes, self.failed());
        for (kind, cases) in &self.failures {
            eprintln!("{label}: {kind}: {} (first: {})", cases.len(), cases[0]);
            for case in cases {
                eprintln!("{label} case: {kind}: {case}");
            }
        }
    }
    fn assert_judged(&self, period: u64) {
        self.log(&format!("sweep {period}"));
        let (_, main, cases) = MAIN_FAILURES.iter().copied().find(|&(p, _, _)| p == period).unwrap();
        assert_eq!(self.cases, cases, "the generator's case count");
        if PLACEMENT_FROM_OBSERVATIONS {
            assert!(self.off_truth.is_empty(), "no failing outcome is a placement off the truth: {:?}", self.off_truth);
            let (_, observed) = OBSERVED_FAILURES.iter().copied().find(|&(p, _)| p == period).unwrap();
            assert_eq!(self.failed(), observed, "observed placement's failures under the S-D oracle (measured at the switch)");
        } else {
            assert_eq!(self.failed(), main, "the existing placement's failures under the S-D oracle (expected red)");
        }
    }
}

/// One generated case: what it is, for the logs.
pub(super) struct Generated {
    pub case: Case,
    pub what: String,
}

/// Every case of one period, in the sweep's order.
pub(super) fn generated(period: u64) -> Vec<Generated> {
    let mut all = Vec::new();
    let mut variant = 0u64;
    for rate in RATES {
        for established in [false, true] {
            let mut next = |case: &mut Case| {
                if variant % 2 == 1 {
                    case.blocks = Blocks::Eighths;
                }
                if variant / 2 % 2 == 1 {
                    case.cadence = Cadence::EveryThird;
                }
                variant += 1;
            };
            // Clean controls at each latch position: they must place exactly.
            for at in [Latch::Before, Latch::Within, Latch::After] {
                let mut case = Case::new(period, rate, 0, &[]);
                next(&mut case);
                let from = first_displaced(&case, established);
                case.latch = latch(&case, from, 4, at);
                all.push(Generated { what: format!("clean {rate} {at:?} established={established}"), case });
            }
            // A 20.1 ms dropout: before it on an established stream, or 300 ms (at least eight
            // blocks) after it.
            for later in [false, true] {
                if !established && !later {
                    continue;
                }
                let mut case = Case::new(period, rate, 0, &[]);
                next(&mut case);
                let from = if established { first_displaced(&case, true) } else { 1 };
                case.shifts = vec![Shift::gap(MAGNITUDES[2], from)];
                let recovered = from + (300_000_000 * rate).div_ceil(1_000_000_000 * period).max(8);
                case.latch = if later { case.middle(recovered) } else { case.middle(from - 4) };
                all.push(Generated { what: format!("dropout {rate} later={later} established={established}"), case });
            }
            for kind in KINDS {
                for sign in [-1, 1] {
                    for magnitude in MAGNITUDES {
                        for len in 1..=16 {
                            for at in [Latch::Before, Latch::Within, Latch::After] {
                                let mut case = Case::new(period, rate, 0, &[]);
                                next(&mut case);
                                let from = first_displaced(&case, established);
                                case.shifts = vec![Shift::new(kind, sign * magnitude, from, len)];
                                if !case.direction_valid(from + len + 1) {
                                    continue;
                                }
                                case.latch = latch(&case, from, len, at);
                                let what = format!("{kind:?} {} x{len} {at:?} {rate} established={established} {:?}", sign * magnitude, case.blocks);
                                all.push(Generated { case, what });
                            }
                        }
                    }
                }
            }
        }
    }
    all
}

fn sweep(period: u64) {
    let mut tally = Tally::default();
    for g in generated(period) {
        tally.add(&g.case, &g.what);
    }
    tally.assert_judged(period);
    assert_census("original", period, &tally);
}

#[test]
fn displaced_input_stamps_meet_the_observed_placement_oracle_at_256_frames() {
    sweep(256);
}

#[test]
fn displaced_input_stamps_meet_the_observed_placement_oracle_at_1024_frames() {
    sweep(1_024);
}

#[test]
fn displaced_input_stamps_meet_the_observed_placement_oracle_at_4096_frames() {
    sweep(4_096);
}

/// The E5 oracle counts from the interval's final end (RULING 1): 256 frames, a 2.1 ms dropout
/// before block 100 whose dense union ends twelve blocks later (earliest E5 1064 ms after the
/// resumption). A refusal 1030 ms after the resumption is admissible, as is a placement on the
/// stamps' line there; a refusal beyond the bound of eighteen 320-frame blocks (1120 ms) is not.
#[test]
fn the_sweep_oracle_settles_from_the_final_interval_end() {
    let at = |after: u64| {
        let mut case = Case::new(256, 48_000, 0, &[Shift::gap(2_100_000, 100)]);
        case.latch = case.true_ns(case.first_frame(100)) - case.opened + after;
        let truth = case.truth(case.at());
        (case, truth)
    };
    let (case, truth) = at(1_030_000_000);
    assert_eq!(judge_outcome(&case, Outcome::Refused("refused"), truth, None), Ok("refused"));
    assert_eq!(judge_outcome(&case, Outcome::Exact(truth.unwrap()), truth, None), Ok("settling edge"));
    let (case, truth) = at(1_130_000_000);
    assert_eq!(judge_outcome(&case, Outcome::Refused("refused"), truth, None), Err("O5 refusal with nothing within reach or unsettled"));
    assert_eq!(judge_outcome(&case, Outcome::Exact(truth.unwrap()), truth, None), Ok("E5"));
}

/// The sweep's one refused dropout (the ruling, section 3), as an explicit fixture: 4,096 frames at
/// 44.1 kHz, `Eighths` blocks, a worker that drains every third callback, a 20.1 ms dropout before
/// block 8 and the start in the middle of block 4 (truth 18176). The candidates are blocks 2 to 6
/// (block 6's true center 191.6 ms after `T`, block 7's 272.8 ms), so the region is
/// `[7168, 28672)` with the edge split `6|7`; its sparse after group `{7, 8}` holds the dropout's
/// resumption; the drain at block 8's delivery admits blocks 6, 7 and 8 together, and the split's
/// uncertain interval at frame 28672 abuts the region: Refused Unstable (touching) at that
/// delivery. The oracle's reach reconstructs exactly that split; a commitment before block 8's
/// delivery, or a start beyond the split's group, keeps O5's refusal protection.
#[test]
fn a_dropout_in_the_region_s_sparse_edge_split_refuses_unstable() {
    use crate::record::start::observed::{Cause, Decision, Found, Refusal};
    let mut case = Case::new(4_096, 44_100, 0, &[]);
    case.blocks = Blocks::Eighths;
    case.cadence = Cadence::EveryThird;
    let from = first_displaced(&case, true);
    assert_eq!(from, 8);
    case.shifts = vec![Shift::gap(MAGNITUDES[2], from)];
    case.latch = case.middle(from - 4);
    let run = record(&case);
    assert_eq!(run.truth, Some(18_176));
    let committed = case.stamp(8).0;
    assert_eq!(committed, 1_856_518_367, "block 8's delivery");
    assert_eq!(run.stream.shadow.decided, Some((Decision::Refused(Refusal::Unstable(Cause::Touching)), committed)));
    assert_eq!(run.resolved_at, Some(committed));
    let records = run.stream.shadow.history.store().records();
    assert!(records.iter().any(|r| r.found(Found::FourPoint) && r.start_frame == 28_672), "the split 6|7 interval at 28672: {records:?}");
    assert_eq!(judge(&case, &run), Ok("refused"), "within the edge split's reach");
    // Protection kept: committed before block 8 is delivered, the same refusal is inadmissible...
    let before = case.stamp(7).0;
    assert_eq!(judge_outcome(&case, run.outcome, run.truth, Some(before)), Err("O5 refusal with nothing within reach or unsettled"));
    // ... and a start two blocks earlier (region ends at 4, its after group {5, 6}) is not reached.
    let mut earlier = case.clone();
    earlier.latch = case.middle(from - 6);
    let truth = earlier.truth(earlier.at());
    assert_eq!(judge_outcome(&earlier, run.outcome, truth, Some(committed)), Err("O5 refusal with nothing within reach or unsettled"));
}
