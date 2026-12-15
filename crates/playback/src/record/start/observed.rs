//! A recording start placed from an input generation's OBSERVED timing (ADR 0076, the accepted
//! design "record start observed placement", S-D: declared breaks only).
//!
//! The clock worker keeps every observation of an input generation from its first callback in a
//! fixed-capacity history, independently of the clock fitter. Admission, the comparisons that
//! find changes of the stamps' level, the uncertain intervals they produce and the decision of a
//! start's frame are pure functions over that history: no thread, no lock, no allocation after
//! [`History::new`], bounded work per call.
//!
//! Nothing in production calls this module yet: the clock worker is wired to it by a later change
//! (the dormant tap, then the switch of authority). Until then it is exercised by tests only.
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

pub(crate) use compare::{Cleared, Comparisons, Group, Outcome, Split, Stretch};
pub(crate) use decide::{Approximation, Capacity, Cause, Decision, K, Refusal, W_NS, WAIT_NS, Wait, decide, frame_of};
pub(crate) use dense::{DenseResult, DenseSide, SIDE, dense};
pub(crate) use history::{Admission, Class, Entry, Found, History, Interval};
pub(crate) use phase::{L_NS, Phase, S_NS, Scale, Slope};
pub(crate) use place::{Basis, Ordinal, OrdinalCheck, Placement, Start};
pub(crate) use settle::Settling;
pub(crate) use store::{RECORDS, Record, Store};
pub(crate) use veto::Veto;

/// Entries kept per input generation (one boxed slice, allocated in [`History::new`]): 2.73 s at
/// 16 frames and 192 kHz. A start whose evidence has been evicted is refused (`Capacity`).
pub(crate) const CAPACITY: usize = 32_768;
/// Estimated stamps may step back by this much without an admission failure: the fitter's
/// `MAX_ESTIMATE_BACKSTEP_NS` (`device_clock.rs`), restated here rather than imported so the
/// placement history never depends on the fitter's policy.
pub(crate) const MAX_ESTIMATE_BACKSTEP_NS: i128 = 2_000_000;
/// The nominal rates an input generation may run at.
pub(crate) const RATES: std::ops::RangeInclusive<u32> = 8_000..=768_000;
