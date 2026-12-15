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
use super::displaced::Case;
use super::displaced_stream::{Outcome, Run, TICK};
use Reason::*;

/// Off while a recording start is placed by the input clock map. The commit that gives placement
/// its authority from observed input timing turns it on: every row then asserts its requirement,
/// including the reasons and decision times below.
pub(super) const PLACEMENT_FROM_OBSERVATIONS: bool = false;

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
    /// Placed approximately at the start's duplex input ordinal.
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

pub(super) const fn refused(reason: Reason) -> Required {
    Required::Refused(reason)
}

/// The rows main fails by assertion (main's outcome for each is in the result note's ledger).
pub(super) const EXPECTED_RED: &[&str] = &[
    "#587 literal, continued",
    "#587 literal, continued, duplex",
    "#587 literal, nothing after",
    "#587 literal, nothing after, duplex",
    "#587 literal, nothing after, paired-WASAPI shape",
    "#810 5.8 ms control",
    "#810 fresh open 1024, alternating",
    "#810 fresh open 4096, bursty",
    "#810 gap-after-one",
    "#810 gap-after-three",
    "#810 gap-after-two",
    "A-gap-return",
    "ALSA backend time restart, 500 ms after",
    "ALSA backend time restart, in the rejected block",
    "B-skew",
    "B1 dropout",
    "B2 biased alternation",
    "B2 ramp",
    "B2 sawtooth",
    "B3 large",
    "B3 small",
    "B4 age-out, decided before the return",
    "B4 age-out, return already admitted",
    "B4 capacity",
    "B4 pinning",
    "C plateau",
    "C-drift",
    "C-step",
    "Common -20 ms",
    "Concealed gap",
    "Containing block dropped",
    "Containing block invalid",
    "Deadline-edge reversal, F1 small plateau, 14 in the deadline's step",
    "Deadline-edge reversal, F1 small plateau, 14 one step after",
    "Dense clean gaps, 2.1 ms, 100 ms later",
    "Dense clean gaps, 2.1 ms, at the resumption",
    "Dense clean gaps, 20 ms, 100 ms later",
    "Dense clean gaps, 20 ms, at the resumption",
    "Dip during the hold",
    "Displaced before Invalid at 12",
    "Dropped then displaced",
    "Drops around a transition",
    "E5-hole",
    "E5-invalid",
    "F1 reversal before commitment",
    "F1 reversal before commitment, worker every 50 ms",
    "F1 small plateau",
    "F2 transition across an unsupported group",
    "F3a abrupt step",
    "F3b dropout, latch at resumption",
    "F4 asymmetric startup",
    "F5b never returning",
    "F5b, later latch",
    "F5c host recovers, backend does not",
    "F6a paired WASAPI, capture stall",
    "F6d zero T, eligible, never admitted",
    "F6f ordinal beyond the admitted block, never admitted",
    "F6g nonzero T, refused, ordinal never admitted",
    "F7 host-only persistent step",
    "Five displaced",
    "Full-fit bypass",
    "Gap with latency change",
    "Hard reset",
    "Healthy ±1.5 at 256",
    "Healthy ±1.5 at 4096",
    "Interval counterexample",
    "Invalid then displaced",
    "Latch inside a dropout",
    "Late return at 13",
    "Late return at 14, drained with 14",
    "Late small return at 13",
    "Long unestablished start",
    "Nested transitions, middle of 11",
    "Nested transitions, middle of 16",
    "Original four displaced",
    "Original four displaced, paired-WASAPI shape",
    "R2 long plateau",
    "R2 plateau reversing",
    "R3 early",
    "R3 early, later latch",
    "R3 settling reset",
    "R3 settling reset, later latch",
    "Reset then displaced",
    "Round-4 A, 1024",
    "Round-4 A, 4096",
    "Round-4 B",
    "Round-4 B, second form",
    "Singleton alternation",
    "Singleton step control",
    "T2 actual bursty",
    "T2 undeclared",
    "Three displaced",
    "Two carrying pairs",
    // The ordinal ruling's controls (main places each by its ordinal, unchecked).
    "All invalid, eligible duplex, zero T, declared break before the ordinal",
    "All invalid, eligible duplex, zero T, hole before the ordinal",
    "All invalid, paired WASAPI, zero T",
];

/// Rows of the design's fixture table that this rig cannot express before the switch, with the
/// commit that expresses them.
pub(super) const NOT_YET_EXPRESSIBLE: &[(&str, &str)] = &[
    ("Trace-injected 20 ms", "commit 8: a Focusrite trace replay into the rig, with the all-512-point least-squares reference"),
    ("Trace-injected 2.1 ms", "commit 8: a Focusrite trace replay into the rig, with the all-512-point least-squares reference"),
    ("Trace dense-only detection", "commit 8: its positions come from the detection replay's logged list"),
    ("Trace union", "commit 8: its positions come from the detection replay's logged list"),
    ("Ambiguous-cause controls", "stack B: one per backend, through each backend's own stamp builder"),
    ("Store overflow", "commit 8: 65 unsettled intervals forced into the store of a test build"),
    ("F6e paired-WASAPI startup", "commit 12: the transport's bounded wait for the output clock (record.rs gives paired WASAPI no ordinal)"),
    ("Multiple armed tracks", "commits 12 and 13: the recorder's per-input placement and its named refusals"),
    ("Stop while pending", "commit 12: a placement decided during the writer's finalization"),
    ("Teardown while pending", "commit 12: the recorder's cancellation path"),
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
        (Required::Ordinal(frame), Outcome::Approximate(got)) if got == frame => Ok(()),
        (Required::Refused(reason), Outcome::Refused(error)) => pending_reason_tightening(reason, error),
        _ => Err(format!("{outcome:?} does not meet {required:?}")),
    }
}

/// Check one row: the oracle's truth, then the requirement (red rows: still red on main).
pub(super) fn row(name: &'static str, run: &Run, truth: Option<u64>, required: Required) {
    row_at(name, run, truth, required, None);
}

/// As [`row`], with the host time at which the row says the decision commits.
pub(super) fn row_at(name: &'static str, run: &Run, truth: Option<u64>, required: Required, at: Option<u64>) {
    eprintln!(
        "contract row \"{name}\": outcome {:?}, required {required:?}, truth {:?}, resolved at {:?}, ordinal {:?}, lost {:?}, pump history cross-checked at {} steps (commit step {})",
        run.outcome, run.truth, run.resolved_at, run.ordinal, run.stream.lost, run.stream.cross_checked, run.stream.commit_checked
    );
    assert_eq!(run.truth, truth, "{name}: the rig's true line disagrees with the row's truth");
    let verdict = meets(required, run.outcome).and_then(|()| pending_timing_tightening(at, run.resolved_at));
    if PLACEMENT_FROM_OBSERVATIONS || !EXPECTED_RED.contains(&name) {
        if let Err(error) = verdict {
            panic!("{name}: {error}");
        }
    } else {
        assert!(verdict.is_err(), "{name} is listed EXPECTED_RED but meets its requirement on this tree ({:?}): take it off the list", run.outcome);
    }
    super::contract_observed::check(name, run, required, at);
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
fn the_placement_switch_is_off_and_lists_its_expected_red_and_inexpressible_rows() {
    let switch = PLACEMENT_FROM_OBSERVATIONS;
    assert!(!switch, "the switch turns on only with observed placement");
    let mut names: Vec<&str> = EXPECTED_RED.to_vec();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), EXPECTED_RED.len(), "each expected-red row is listed once");
    // 93 of the 139 design rows, and three of the ordinal ruling's five duplex rows.
    assert_eq!(EXPECTED_RED.len(), 96, "expected-red rows on main");
    assert_eq!(NOT_YET_EXPRESSIBLE.len(), 11, "rows owed to later commits");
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
