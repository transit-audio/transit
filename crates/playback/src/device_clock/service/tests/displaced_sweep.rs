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
//!   last event ended at least the settling second plus one block before) and E1 (a return the
//!   generator delivers after the decision committed) place within one frame of the stamps' line;
//! - O5: a refusal is admissible only with an event within reach or within the settling second
//!   before the start (the coarse reason until reasons are expressed);
//! - O6: any approximate placement of a separate input fails.
use super::contract::PLACEMENT_FROM_OBSERVATIONS;
use super::displaced::{Blocks, Cadence, Case, Kind, Shift};
use super::displaced_stream::{Outcome, Run, record};

const RATES: [u64; 3] = [44_100, 48_000, 96_000];
const KINDS: [Kind; 3] = [Kind::Capture, Kind::Host, Kind::Common];
const MAGNITUDES: [i64; 3] = [2_100_000, 3_100_000, 20_100_000];
/// The window (design W).
const WINDOW_NS: u64 = 200_000_000;
/// The settling second of acquisition (design SETTLE).
const SETTLE_NS: u64 = 1_000_000_000;
/// Nine candidates, the region's edge split and nine more for the dense comparison.
const REACH_BLOCKS: u64 = 19;

/// What the existing placement path gives on each period while the switch is off: (failures,
/// cases). The switch requires zero failures.
const MAIN_FAILURES: [(u64, usize, usize); 3] = [(256, 4_860, 4_878), (1_024, 5_016, 5_034), (4_096, 5_143, 5_211)];

#[derive(Clone, Copy, Debug)]
enum Latch {
    Before,
    Within,
    After,
}

/// The first displaced callback: 2 on a fresh stream; on an established one, the first after 700 ms
/// (and at least the eighth).
fn first_displaced(case: &Case, established: bool) -> u64 {
    if established { case.callback_at(700_000_000).max(8) } else { 2 }
}

fn latch(case: &Case, from: u64, len: u64, at: Latch) -> u64 {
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
}

/// The generator's events: every displacement's onset (unless it starts with the stream) and
/// return, and every dropout.
fn events(case: &Case) -> Vec<Event> {
    let event = |block: u64, returns: bool| Event { block, at: case.true_ns(case.first_frame(block)), delivered: case.stamp(block).0, returns };
    let mut all = Vec::new();
    for shift in &case.shifts {
        match shift.kind {
            Kind::Gap => all.push(event(shift.from, false)),
            _ => {
                if shift.from > 0 {
                    all.push(event(shift.from, false));
                }
                if let Some(end) = shift.from.checked_add(shift.len).filter(|_| shift.len != u64::MAX) {
                    all.push(event(end, true));
                }
            }
        }
    }
    all
}

/// The frame the stamps' line gives at the start: the truth moved by the paired capture phase's
/// displacement of the block that holds it.
fn stamps_frame(case: &Case, truth: u64, block: u64) -> u64 {
    let moved: i64 = case.shifts.iter().filter(|s| s.kind != Kind::Gap && block >= s.from && block - s.from < s.len).map(|s| s.ns).sum();
    let frames = (i128::from(moved) * i128::from(case.rate) * 2 + i128::from(1_000_000_000i64) * i128::from(moved.signum())) / 2_000_000_000;
    u64::try_from(i128::from(truth) - frames).unwrap()
}

/// The oracle's verdict: the class a passing outcome falls in, or the failure kind.
fn judge(case: &Case, run: &Run) -> Result<&'static str, &'static str> {
    let truth = run.truth.expect("the sweep never latches inside a dropout");
    let t = case.at();
    let frame = truth - case.base_frame;
    let block = (0..).find(|&k| case.first_frame(k + 1) > frame).unwrap();
    let longest = (case.period * 5 / 4) * 1_000_000_000 / case.rate;
    let events = events(case);
    let after = |e: &Event| e.block > block && e.block - block <= REACH_BLOCKS && e.at.saturating_sub(t) <= WINDOW_NS + longest;
    let unsettled = |e: &Event| e.block <= block && t.saturating_sub(e.at) < SETTLE_NS;
    let gray = |e: &Event| e.block <= block && (SETTLE_NS..SETTLE_NS + longest).contains(&t.saturating_sub(e.at));
    let in_reach: Vec<&Event> = events.iter().filter(|e| after(e)).collect();
    let disturbed = !in_reach.is_empty() || events.iter().any(|e| unsettled(e) || gray(e));
    let on_stamps = |got: u64| got.abs_diff(stamps_frame(case, truth, block)) <= 1;
    // Further from the truth than 2 ms at the input rate plus a frame of rounding.
    let misplaced = |got: u64| got.abs_diff(truth) > case.limit();
    match run.outcome {
        Outcome::Pending => Err("pending"),
        Outcome::Approximate(_) => Err("O6 approximate on a separate input"),
        Outcome::Refused(_) if events.is_empty() => Err("O2 clean refused"),
        Outcome::Refused(_) if !disturbed => Err("O5 refusal with nothing within reach or unsettled"),
        Outcome::Refused(_) => Ok("refused"),
        Outcome::Exact(got) if events.is_empty() => {
            if got.abs_diff(truth) <= 1 {
                Ok("clean")
            } else {
                Err("O2 clean misplaced")
            }
        }
        Outcome::Exact(got) if !in_reach.is_empty() => {
            // E1: every event within reach is a return delivered after the decision committed, and
            // the onset before it has settled.
            let late = in_reach.iter().all(|e| e.returns && run.resolved_at.is_some_and(|at| e.delivered > at));
            if !late || events.iter().any(|e| unsettled(e) || gray(e)) {
                Err(if misplaced(got) { "O3 exact across an event within reach, misplaced" } else { "O3 exact across an event within reach" })
            } else if on_stamps(got) {
                Ok("E1")
            } else {
                Err("E1 off the stamps' line")
            }
        }
        Outcome::Exact(got) if events.iter().any(unsettled) => {
            Err(if misplaced(got) { "O3 exact within the settling second, misplaced" } else { "O3 exact within the settling second" })
        }
        Outcome::Exact(got) if events.iter().any(gray) => {
            if on_stamps(got) {
                Ok("settling edge")
            } else {
                Err("settling edge off the stamps' line")
            }
        }
        Outcome::Exact(got) if events.iter().any(|e| e.block <= block) => {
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
struct Tally {
    cases: usize,
    classes: std::collections::BTreeMap<&'static str, usize>,
    failures: std::collections::BTreeMap<&'static str, Vec<String>>,
}

impl Tally {
    fn add(&mut self, case: &Case, what: &str) {
        let run = record(case);
        self.cases += 1;
        match judge(case, &run) {
            Ok(class) => *self.classes.entry(class).or_default() += 1,
            Err(kind) => self
                .failures
                .entry(kind)
                .or_default()
                .push(format!("{what}: {:?}, truth {:?}, resolved at {:?}", run.outcome, run.truth, run.resolved_at)),
        }
    }
    fn failed(&self) -> usize {
        self.failures.values().map(Vec::len).sum()
    }
    fn assert_judged(&self, period: u64) {
        eprintln!("sweep {period}: {} cases; passing classes {:?}; {} failures", self.cases, self.classes, self.failed());
        for (kind, cases) in &self.failures {
            eprintln!("sweep {period}: {kind}: {} (first: {})", cases.len(), cases[0]);
        }
        let (_, main, cases) = MAIN_FAILURES.iter().copied().find(|&(p, _, _)| p == period).unwrap();
        assert_eq!(self.cases, cases, "the generator's case count");
        if PLACEMENT_FROM_OBSERVATIONS {
            assert_eq!(self.failed(), 0, "every outcome meets the S-D oracle");
        } else {
            assert_eq!(self.failed(), main, "the existing placement's failures under the S-D oracle (expected red)");
        }
    }
}

fn sweep(period: u64) {
    let mut tally = Tally::default();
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
                tally.add(&case, &format!("clean {rate} {at:?} established={established}"));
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
                tally.add(&case, &format!("dropout {rate} later={later} established={established}"));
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
                                tally.add(
                                    &case,
                                    &format!("{kind:?} {} x{len} {at:?} {rate} established={established} {:?}", sign * magnitude, case.blocks),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    tally.assert_judged(period);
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
