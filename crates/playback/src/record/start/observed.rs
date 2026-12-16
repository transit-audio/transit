//! A recording start placed from an input generation's OBSERVED timing (ADR 0076, the accepted
//! design "record start observed placement", S-D: declared breaks only).
//!
//! The clock worker keeps every observation of an input generation from its first callback in a
//! fixed-capacity history, independently of the clock fitter. Admission, the comparisons that
//! find changes of the stamps' level, the uncertain intervals they produce and the decision of a
//! start's frame are pure functions over that history: no thread, no lock, no allocation after
//! [`History::new`], bounded work per call.
//!
//! The clock worker keeps the history (`device_clock/service.rs`, `Pump`) and the start's mapping
//! (`mapping.rs`) places every recording start through [`Start`]: placement has its authority from
//! observed input timing.
//!
//! Split by concern: [`history`] (storage, admission, search keys), [`phase`] (exact phase
//! arithmetic), [`compare`] (four-point comparisons and dispatch candidates), [`dense`] (the dense
//! comparison of nine observations per side), [`veto`] (the comparison across missing evidence),
//! [`store`] (the transition store: unioned intervals, pins, pruning), [`settle`] (the settling
//! second), [`decide`] (the decision of a start's frame), [`place`] (the start's placement: the
//! observed decision, then the eligible duplex ordinal after the history check, and a zero `T`).

mod compare;
#[cfg(test)]
mod compare_tests;
mod decide;
mod dense;
mod excursion;
mod history;
#[cfg(test)]
mod history_tests;
mod phase;
mod place;
#[cfg(test)]
pub(crate) mod replay;
mod settle;
mod store;
#[cfg(test)]
mod store_tests;
mod veto;

pub(crate) use decide::{Refusal, W_NS, WAIT_NS};
pub(crate) use dense::SIDE;
pub(crate) use history::{Class, Found, History};
pub(crate) use place::{Basis, Ordinal, Placement, Start};
// The rest of the module's surface is read by its tests and the rig's fixtures only.
#[cfg(test)]
pub(crate) use compare::{Group, Outcome, Split};
#[cfg(test)]
pub(crate) use decide::measured_strictly;
#[cfg(test)]
pub(crate) use decide::{Capacity, Cause, Decision, Verdict};
#[cfg(test)]
pub(crate) use excursion::Judgment;
#[cfg(test)]
pub(crate) use excursion::measured_without_excursions;
#[cfg(test)]
pub(crate) use history::{Admission, Entry};
#[cfg(test)]
pub(crate) use place::OrdinalCheck;
#[cfg(test)]
pub(crate) use settle::Settling;
#[cfg(test)]
pub(crate) use store::{RECORDS, Record};

/// Entries kept per input generation (one boxed slice, allocated in [`History::new`]): 2.73 s at
/// 16 frames and 192 kHz. A start whose evidence has been evicted is refused (`Capacity`).
pub(crate) const CAPACITY: usize = 32_768;
/// Test builds: the decision gives three outcomes, Exact, Estimated or Unplaced (the maintainer's
/// ruling of 2026-12-16): the switch the three-outcome expectations are held under.
#[cfg(test)]
pub(crate) const THREE_OUTCOMES: bool = false;
/// Estimated stamps may step back by this much without an admission failure: the fitter's
/// `MAX_ESTIMATE_BACKSTEP_NS` (`device_clock.rs`), restated here rather than imported so the
/// placement history never depends on the fitter's policy.
pub(crate) const MAX_ESTIMATE_BACKSTEP_NS: i128 = 2_000_000;
/// The nominal rates an input generation may run at.
pub(crate) const RATES: std::ops::RangeInclusive<u32> = 8_000..=768_000;
