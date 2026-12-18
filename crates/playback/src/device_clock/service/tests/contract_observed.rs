//! The contract rows against the observed placement at MODULE LEVEL: every row's stream also
//! feeds a shadow history on the pump's own drains (`displaced_stream::Shadow`), and the start's
//! placement (`observed::Start`: the observed decision, then the eligible duplex ordinal after the
//! history check, and a zero `T`) runs after each drain from the first step that sees the start.
//! Each row's committed placement is held to its requirement with its exact reason and, where the
//! row names one, its decision time. A row whose final outcome the module cannot give is listed in
//! [`OBSERVED_OWED`] with the reason; each listed row asserts that it still differs.
use super::contract::{Reason, Required};
use super::displaced_stream::{Run, TICK};
use crate::record::start::observed::{Basis, Capacity, Placement, Refusal};

/// Rows whose final outcome is not the module's yet, with why (none: every row is the module's).
pub(super) const OBSERVED_OWED: &[(&str, &str)] = &[];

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

/// Whether the committed placement meets the row's requirement (reason and time included).
fn verdict(required: Required, placed: Option<(Placement, u64)>, at: Option<u64>) -> Result<(), String> {
    let Some((placement, when)) = placed else {
        return Err("no committed placement".into());
    };
    let outcome = match (required, placement) {
        (Required::Exact { frame, within }, Placement::Exact(got)) | (Required::Stamps { frame, within, .. }, Placement::Exact(got))
            if got.abs_diff(frame) <= within =>
        {
            Ok(())
        }
        (Required::Estimated { frame, within }, Placement::Estimated { frame: got, basis: Basis::Observed }) if got.abs_diff(frame) <= within => {
            Ok(())
        }
        (Required::Ordinal(frame), Placement::Estimated { frame: got, basis: Basis::DuplexOrdinal }) if got == frame => Ok(()),
        (Required::Refused(reason), Placement::Refused(refusal)) if reason_of(refusal) == reason => Ok(()),
        _ => Err(format!("{placement:?} does not meet {required:?}")),
    };
    outcome.and_then(|()| match at {
        Some(at) if when.abs_diff(at) > TICK => Err(format!("decided at {when}, the row requires about {at}")),
        _ => Ok(()),
    })
}

/// Hold `run`'s module-level placement to `required`.
pub(super) fn check(name: &str, run: &Run, required: Required, at: Option<u64>) {
    let (decided, placed) = (run.stream.shadow.decided, run.stream.shadow.placed);
    let verdict = verdict(required, placed, at);
    let owed = OBSERVED_OWED.iter().find(|(row, _)| *row == name);
    let records: Vec<(u64, u64, u8)> = run.stream.shadow.history.store().records().iter().map(|r| (r.start_frame, r.end_frame, r.found_by)).collect();
    eprintln!(
        "observed row \"{name}\": decide {decided:?}, placed {placed:?}, required {required:?}, records {records:?}, {}",
        match (&verdict, owed) {
            (Ok(()), _) => "MEETS".to_string(),
            (Err(e), Some((_, why))) => format!("OWED ({why}): {e}"),
            (Err(e), None) => format!("DIFFERS: {e}"),
        }
    );
    match (verdict, owed) {
        (Ok(()), Some(_)) => panic!("{name}: listed in OBSERVED_OWED but the module meets its requirement: take it off the list"),
        (Err(e), None) => panic!("{name}: the observed placement {e}"),
        _ => {}
    }
}

#[test]
fn the_observed_owed_list_names_each_row_once() {
    let mut names: Vec<&str> = OBSERVED_OWED.iter().map(|(name, _)| *name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), OBSERVED_OWED.len());
    assert_eq!(OBSERVED_OWED.len(), 0);
    // 139 design rows and the ordinal ruling's five duplex rows.
    println!("contract rows with their final outcome from the module: {} of 144; owed {}", 144 - OBSERVED_OWED.len(), OBSERVED_OWED.len());
}
