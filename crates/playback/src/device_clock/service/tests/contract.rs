//! The measurement contract of a recording start, one named test per fixture row of the placement
//! design (ADR 0076 draft): each row records a stream on the stepped rig, checks the oracle's truth,
//! and asserts the row's required outcome (an exact frame, a refusal with its reason, an ordinal
//! approximation, or a placement by the stamps under a named measurement limitation).
//!
//! The assertions are written against what the existing placement path can publish: placed exact,
//! placed approximate, or refused. While [`PLACEMENT_FROM_OBSERVATIONS`] is off, a refusal is checked
//! as a refusal only; its reason and the decision time are PENDING TIGHTENINGS
//! ([`pending_reason_tightening`], [`pending_timing_tightening`]) asserted once the switch is on.
//! The rows main gets wrong are listed in [`EXPECTED_RED`]: each such test asserts that main still
//! fails the row's requirement (so a listed row cannot turn green unnoticed), and the switch makes
//! every listed row assert its requirement instead. Nothing is ignored.
use super::displaced::{Cadence, Case};
use super::displaced_stream::{Outcome, Run, TICK, record_latched};
use Reason::*;

/// On: a recording start is placed from observed input timing (the clock worker's history, the
/// observed decision, then the eligible duplex ordinal after the history check), never by the input
/// clock map. Every row asserts its requirement, including the reasons and decision times below.
pub(super) const PLACEMENT_FROM_OBSERVATIONS: bool = true;

/// A refusal's reason (the design's section a, line 13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reason {
    Unstable,
    Changed,
    NotCaptured,
    NoAudio,
    NoTiming,
    CapacityStore,
    CapacityEvicted,
    CapacityDropped,
}

impl Reason {
    /// The reader's error text for this reason: the placement's shared-state refusal code for the
    /// reason, read through the production table. Main has one text for every refusal ("could not
    /// be mapped"); a row asserts its reason's text once the switch is on.
    fn error(self) -> Option<&'static str> {
        use crate::record::start::observed::{Capacity, Cause, Refusal};
        let refusal = match self {
            Unstable => Refusal::Unstable(Cause::Touching),
            Changed => Refusal::Changed,
            NotCaptured => Refusal::NotCaptured,
            NoAudio => Refusal::NoAudio,
            NoTiming => Refusal::NoTiming,
            CapacityStore => Refusal::Capacity(Capacity::Store),
            CapacityEvicted => Refusal::Capacity(Capacity::Evicted),
            CapacityDropped => Refusal::Capacity(Capacity::Dropped),
        };
        crate::record::start::mapping::refusal_text(crate::record::start::mapping::REFUSED + refusal.index())
    }
}

/// A measurement limitation under which a row is placed by the stamps (never a pass of the
/// contract; the test names it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Exclusion {
    /// A displacement every visible stamp shares, or one whose return arrives after commitment.
    E1,
    /// A step of at most 2 ms, or a drift at the supported slope.
    E3,
    /// An interval followed by one continuous supported second before the start.
    E5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Required {
    /// Placed exactly at `frame`, within `within` frames.
    Exact { frame: u64, within: u64 },
    /// Placed exactly by the stamps at `frame` (within `within`) under a measurement limitation.
    Stamps { frame: u64, within: u64, exclusion: Exclusion },
    /// Placed ESTIMATED on the observed level at `frame`, within `within` frames (the start has a
    /// timing basis; its error against the truth is measured, not bounded by 2 ms).
    Estimated { frame: u64, within: u64 },
    /// Placed estimated at the start's duplex input ordinal.
    Ordinal(u64),
    /// Refused, for this reason.
    Refused(Reason),
}

pub(super) const fn exact(frame: u64, within: u64) -> Required {
    Required::Exact { frame, within }
}

pub(super) const fn stamps(frame: u64, within: u64, exclusion: Exclusion) -> Required {
    Required::Stamps { frame, within, exclusion }
}

pub(super) const fn estimated(frame: u64, within: u64) -> Required {
    Required::Estimated { frame, within }
}

pub(super) const fn refused(reason: Reason) -> Required {
    Required::Refused(reason)
}

/// The rows main fails by assertion (main's outcome for each is in the result note's ledger).
/// The rows main failed by assertion while the map placed starts (main's outcome for each is in the
/// result note's ledger): none once placement is observed.
pub(super) const EXPECTED_RED: &[&str] = &[];

/// Rows of the design's fixture table that this rig does not express yet, with what expresses them.
pub(super) const NOT_YET_EXPRESSIBLE: &[(&str, &str)] = &[
    ("Trace-injected 20 ms", "commit 8: a Focusrite trace replay into the rig, with the all-512-point least-squares reference"),
    ("Trace-injected 2.1 ms", "commit 8: a Focusrite trace replay into the rig, with the all-512-point least-squares reference"),
    ("Trace dense-only detection", "commit 8: its positions come from the detection replay's logged list"),
    ("Trace union", "commit 8: its positions come from the detection replay's logged list"),
    ("Ambiguous-cause controls", "stack B: one per backend, through each backend's own stamp builder"),
    ("Concurrent MIDI", "commit 15: the mixed-pass report order"),
];

/// The reason a refusal must carry, asserted once the switch introduces reasons.
fn pending_reason_tightening(reason: Reason, error: &str) -> Result<(), String> {
    if !PLACEMENT_FROM_OBSERVATIONS {
        return Ok(());
    }
    match reason.error() {
        Some(text) if text == error => Ok(()),
        expected => Err(format!("refused with \"{error}\", the row requires {reason:?} ({expected:?})")),
    }
}

/// When the row says the decision commits, asserted once the switch is on (within one worker
/// period of the row's time).
fn pending_timing_tightening(at: Option<u64>, resolved_at: Option<u64>) -> Result<(), String> {
    if !PLACEMENT_FROM_OBSERVATIONS {
        return Ok(());
    }
    match (at, resolved_at) {
        (None, _) => Ok(()),
        (Some(at), Some(resolved)) if resolved.abs_diff(at) <= TICK => Ok(()),
        (Some(at), resolved) => Err(format!("decided at {resolved:?}, the row requires about {at}")),
    }
}

/// Whether `outcome` meets `required` (the coarse outcome, plus the pending tightenings).
pub(super) fn meets(required: Required, outcome: Outcome) -> Result<(), String> {
    match (required, outcome) {
        (Required::Exact { frame, within }, Outcome::Exact(got)) | (Required::Stamps { frame, within, .. }, Outcome::Exact(got))
            if got.abs_diff(frame) <= within =>
        {
            Ok(())
        }
        (Required::Estimated { frame, within }, Outcome::Approximate(got)) if got.abs_diff(frame) <= within => Ok(()),
        (Required::Ordinal(frame), Outcome::Approximate(got)) if got == frame => Ok(()),
        (Required::Refused(reason), Outcome::Refused(error)) => pending_reason_tightening(reason, error),
        _ => Err(format!("{outcome:?} does not meet {required:?}")),
    }
}

/// A row whose requirement the three outcomes changed (the maintainer's ruling of 2026-12-16),
/// held to `required`, with why it changed.
pub(super) fn row_changed(name: &'static str, run: &Run, truth: Option<u64>, required: Required, at: Option<u64>, why: &str) {
    eprintln!("contract row \"{name}\" changed by the three outcomes: {why}");
    row_at(name, run, truth, required, at);
}

/// Check one row: the oracle's truth, then the requirement (red rows: still red on main).
pub(super) fn row(name: &'static str, run: &Run, truth: Option<u64>, required: Required) {
    row_at(name, run, truth, required, None);
}

/// As [`row`], with the host time at which the row says the decision commits.
pub(super) fn row_at(name: &'static str, run: &Run, truth: Option<u64>, required: Required, at: Option<u64>) {
    eprintln!(
        "contract row \"{name}\": outcome {:?}, required {required:?}, truth {:?}, resolved at {:?}, decided {:?}, ordinal {:?}, lost {:?}, pump history cross-checked at {} steps (commit step {})",
        run.outcome,
        run.truth,
        run.resolved_at,
        run.stream.shadow.decided.map(|(decision, _)| decision),
        run.ordinal,
        run.stream.lost,
        run.stream.cross_checked,
        run.stream.commit_checked
    );
    assert_eq!(run.truth, truth, "{name}: the rig's true line disagrees with the row's truth");
    published_is_the_shadow(name, run);
    let verdict = meets(required, run.outcome).and_then(|()| pending_timing_tightening(at, run.resolved_at));
    if PLACEMENT_FROM_OBSERVATIONS || !EXPECTED_RED.contains(&name) {
        if let Err(error) = verdict {
            panic!("{name}: {error}");
        }
    } else {
        assert!(verdict.is_err(), "{name} is listed EXPECTED_RED but meets its requirement on this tree ({:?}): take it off the list", run.outcome);
    }
    super::contract_observed::check(name, run, required, at);
    cadence_matrix(name, run, required);
}

/// THE CADENCE MATRIX (design section h, "Diversity"): a row recorded through `record_latched` on a
/// case not driven by explicit worker steps is recorded again with the worker at every callback,
/// every 5 ms, every third callback and every 50 ms with lane overflow. At each cadence the row's
/// requirement holds, or the start departs to a refusal or an Estimated start (the admission order:
/// what the commit step's drain holds; overflow holes); an Exact that departs from the row lies
/// within one frame of the truth, and every start decides. Each departure is printed.
/// The admission order's placements under an exclusion (design section h): a row refused where its
/// later observation shares the commit step's drain is placed by the stamps (E1) at a cadence whose
/// commit drain ends before it ("Late return at 14": the 13-drained-alone row's frame).
const ADMISSION_ORDER: &[(&str, u64)] = &[("Late return at 14, drained with 14", 42_048)];

fn cadence_matrix(name: &str, run: &Run, required: Required) {
    let Some((latch_at, t)) = run.latched else { return };
    if matches!(run.stream.case.cadence, Cadence::Steps(_)) {
        return;
    }
    for cadence in [Cadence::EveryCallback, Cadence::Every5Ms, Cadence::EveryThird, Cadence::Every50MsOverflow] {
        if cadence == run.stream.case.cadence {
            continue;
        }
        let mut case = run.stream.case.clone();
        case.cadence = cadence.clone();
        let again = record_latched(&case, latch_at, t);
        if meets(required, again.outcome).is_ok() {
            continue;
        }
        println!("cadence matrix \"{name}\" at {cadence:?}: {:?} where the row requires {required:?} (truth {:?})", again.outcome, again.truth);
        match again.outcome {
            Outcome::Exact(got) => {
                let admitted = ADMISSION_ORDER.contains(&(name, got));
                assert!(
                    admitted || again.truth.is_some_and(|truth| got.abs_diff(truth) <= 1),
                    "{name} at {cadence:?}: a different Exact {got}, truth {:?}",
                    again.truth
                )
            }
            Outcome::Pending => panic!("{name} at {cadence:?}: never decided"),
            Outcome::Approximate(_) | Outcome::Refused(_) => {}
        }
    }
}

/// THE PUBLISHED CROSS-CHECK: what the take's reader published (the pump's own mapping, through
/// the production path) is the placement the module-level shadow committed on the same drains, at
/// the same step: the frame, the approximate basis, or the refusal's own text.
fn published_is_the_shadow(name: &str, run: &Run) {
    use crate::record::start::mapping::{REFUSED, refusal_text};
    use crate::record::start::observed::Placement;
    let placed = run.stream.shadow.placed;
    let same = match (run.outcome, placed) {
        (Outcome::Pending, None) => true,
        (Outcome::Exact(got), Some((Placement::Exact(frame), _))) => got == frame,
        (Outcome::Approximate(got), Some((Placement::Estimated { frame, .. }, _))) => got == frame,
        (Outcome::Refused(text), Some((Placement::Refused(refusal), _))) => refusal_text(REFUSED + refusal.index()) == Some(text),
        _ => false,
    };
    assert!(same, "{name}: published {:?}, the shadow placed {placed:?}", run.outcome);
    if let Some((_, at)) = placed {
        assert_eq!(run.resolved_at, Some(at), "{name}: published at another step than the shadow placed");
    }
}

/// `n` milliseconds in ns.
pub(super) const fn ms(n: u64) -> u64 {
    n * 1_000_000
}

/// Every row's case is a stream at 4096 frames and 48 kHz unless named.
pub(super) fn base(latch: u64) -> Case {
    Case::new(4_096, 48_000, latch, &[])
}

#[test]
fn the_placement_switch_is_on_and_lists_no_expected_red_rows() {
    let switch = PLACEMENT_FROM_OBSERVATIONS;
    assert!(switch, "placement is observed");
    // The 93 design rows and the ordinal ruling's three controls main failed are green now.
    assert!(EXPECTED_RED.is_empty(), "no row is expected red");
    assert_eq!(NOT_YET_EXPRESSIBLE.len(), 6, "rows owed to later commits (the five the switch made expressible are rows)");
    // Every reason has its own text (evicted and dropped share one, told apart by the sub-code),
    // none of them main's single refusal text.
    let reasons = [Unstable, Changed, NotCaptured, NoAudio, NoTiming, CapacityStore, CapacityEvicted, CapacityDropped];
    let mut texts: Vec<&str> = reasons.iter().map(|reason| reason.error().expect("every reason has a text")).collect();
    assert_eq!(texts[6], texts[7], "evicted and dropped share a text");
    assert!(texts.iter().all(|text| !text.contains("could not be mapped")));
    texts.sort_unstable();
    texts.dedup();
    assert_eq!(texts.len(), 7, "seven distinct texts");
}
