//! The contract rows against the observed decision at MODULE LEVEL (build plan commit 9): every
//! row's stream also feeds a shadow history on the pump's own drains (`displaced_stream::Shadow`)
//! and `decide` runs after each drain from the first step that sees the start. Each row's
//! committed decision is held to its requirement with its exact reason and, where the row names
//! one, its decision time. The rows whose final outcome `decide` cannot give yet are listed in
//! [`OBSERVED_OWED`] with the reason; each listed row asserts that it still differs.
use super::contract::{Reason, Required};
use super::displaced_stream::{Run, TICK};
use crate::record::start::observed::{Capacity, Decision, Refusal};

const ORDINAL: &str = "commit 12: the duplex ordinal arm and its history check are the mapping's; decide alone refuses or is not exact";
const ZERO_T: &str = "commit 12: a zero T never reaches decide; the mapping's zero-T branch decides it";
const LANE: &str = "the first service follows a 128-entry lane overflow that loses the admission run the required Changed rests on; decide refuses on the lost evidence (the diversity rule's hole refusal): rig or requirement to be ruled";
const DENSE_REACH: &str = "ruling needed: at 256 frames the dense rule as written detects up to about 13 observations past the step, which touches a start's nine-candidate region 52 ms later, so decide gives Unstable where the table says Changed";

/// Rows whose final outcome is not `decide`'s alone yet, with why.
pub(super) const OBSERVED_OWED: &[(&str, &str)] = &[
    ("#587 literal, continued, duplex", ORDINAL),
    ("#587 literal, nothing after, duplex", ORDINAL),
    ("B4 age-out, return already admitted", LANE),
    ("B4 pinning", LANE),
    ("Dense clean gaps, 2.1 ms, 100 ms later", DENSE_REACH),
    ("Dense clean gaps, 20 ms, 100 ms later", DENSE_REACH),
    ("F1 reversal before commitment, duplex", ORDINAL),
    ("F6b eligible duplex", ORDINAL),
    ("F6c injected zero T without an ordinal", ZERO_T),
    ("F6d zero T, eligible", ZERO_T),
    ("F6d zero T, eligible, never admitted", ZERO_T),
    ("F6f ordinal beyond the admitted block", ZERO_T),
    ("F6f ordinal beyond the admitted block, never admitted", ZERO_T),
    ("F6g nonzero T, refused, ordinal ahead", ORDINAL),
    ("Original four displaced, duplex", ORDINAL),
];

fn reason_of(refusal: Refusal) -> Reason {
    match refusal {
        Refusal::Unstable(_) => Reason::Unstable,
        Refusal::Changed => Reason::Changed,
        Refusal::NotCaptured => Reason::NotCaptured,
        Refusal::NoAudio => Reason::NoAudio,
        Refusal::NoTiming => Reason::NoTiming,
        Refusal::Capacity(Capacity::Store) => Reason::CapacityStore,
        Refusal::Capacity(Capacity::Evicted) => Reason::CapacityEvicted,
        Refusal::Capacity(Capacity::Dropped) => Reason::CapacityDropped,
    }
}

/// Whether the committed decision meets the row's requirement (reason and time included).
fn verdict(required: Required, decided: Option<(Decision, u64)>, at: Option<u64>) -> Result<(), String> {
    let Some((decision, when)) = decided else {
        return Err("no committed decision".into());
    };
    let outcome = match (required, decision) {
        (Required::Exact { frame, within }, Decision::Exact { frame: got, .. })
        | (Required::Stamps { frame, within, .. }, Decision::Exact { frame: got, .. })
            if got.abs_diff(frame) <= within =>
        {
            Ok(())
        }
        (Required::Refused(reason), Decision::Refused(refusal)) if reason_of(refusal) == reason => Ok(()),
        (Required::Ordinal(_), _) => Err(format!("the ordinal arm is the mapping's (commit 12); decide gives {decision:?}")),
        _ => Err(format!("{decision:?} does not meet {required:?}")),
    };
    outcome.and_then(|()| match at {
        Some(at) if when.abs_diff(at) > TICK => Err(format!("decided at {when}, the row requires about {at}")),
        _ => Ok(()),
    })
}

/// Hold `run`'s module-level decision to `required`.
pub(super) fn check(name: &str, run: &Run, required: Required, at: Option<u64>) {
    let decided = run.stream.shadow.decided;
    let verdict = verdict(required, decided, at);
    let owed = OBSERVED_OWED.iter().find(|(row, _)| *row == name);
    let records: Vec<(u64, u64, u8)> = run.stream.shadow.history.store().records().iter().map(|r| (r.start_frame, r.end_frame, r.found_by)).collect();
    eprintln!(
        "observed row \"{name}\": decide {decided:?}, required {required:?}, records {records:?}, {}",
        match (&verdict, owed) {
            (Ok(()), _) => "MEETS".to_string(),
            (Err(e), Some((_, why))) => format!("OWED ({why}): {e}"),
            (Err(e), None) => format!("DIFFERS: {e}"),
        }
    );
    match (verdict, owed) {
        (Ok(()), Some(_)) => panic!("{name}: listed in OBSERVED_OWED but decide meets its requirement: take it off the list"),
        (Err(e), None) => panic!("{name}: the observed decision {e}"),
        _ => {}
    }
}

#[test]
fn the_observed_owed_list_names_each_row_once() {
    let mut names: Vec<&str> = OBSERVED_OWED.iter().map(|(name, _)| *name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), OBSERVED_OWED.len());
    assert_eq!(OBSERVED_OWED.len(), 15);
    println!("contract rows with their final outcome from decide: {} of 139; owed {}", 139 - OBSERVED_OWED.len(), OBSERVED_OWED.len());
}
