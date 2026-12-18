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

/// Test builds only: one line of the decision trace (admission and the decision's internal values),
/// recorded while [`trace::start`] has enabled it on this thread. Expands to nothing otherwise.
macro_rules! trace {
    ($($arg:tt)*) => {
        #[cfg(test)]
        $crate::record::start::observed::trace::line(|| format!($($arg)*));
    };
}

/// Test builds only: the decision trace's recorder (thread-local, off unless started).
#[cfg(test)]
pub(crate) mod trace {
    use std::cell::RefCell;

    thread_local! {
        static LINES: RefCell<Option<(i128, Vec<String>)>> = const { RefCell::new(None) };
    }

    /// Record from now on, times printed in ms after host time `origin_ns`.
    pub(crate) fn start(origin_ns: u64) {
        LINES.with(|lines| *lines.borrow_mut() = Some((i128::from(origin_ns), Vec::new())));
    }
    /// Stop recording; the lines recorded since [`start`].
    pub(crate) fn take() -> Vec<String> {
        LINES.with(|lines| lines.borrow_mut().take().map(|(_, lines)| lines).unwrap_or_default())
    }
    pub(crate) fn line(text: impl FnOnce() -> String) {
        if LINES.with(|lines| lines.borrow().is_none()) {
            return;
        }
        // Formatted outside the borrow: the text reads the origin.
        let text = text();
        LINES.with(|lines| {
            if let Some((_, lines)) = lines.borrow_mut().as_mut() {
                lines.push(text);
            }
        });
    }
    /// A scaled value kept `times` over (a phase, or a doubled level), as ms after the origin.
    pub(crate) fn at(r: i128, value: i128, times: i128) -> String {
        let origin = LINES.with(|lines| lines.borrow().as_ref().map_or(0, |(origin, _)| *origin));
        format!("{:.3} ms", (value as f64 / (times * r) as f64 - origin as f64) / 1e6)
    }
    /// A scaled difference kept `times` over, as ms.
    pub(crate) fn dur(r: i128, value: i128, times: i128) -> String {
        format!("{:+.3} ms", value as f64 / (times * r) as f64 / 1e6)
    }
    /// A host time in ns, as ms after the origin.
    pub(crate) fn host(ns: impl Into<i128>) -> String {
        let origin = LINES.with(|lines| lines.borrow().as_ref().map_or(0, |(origin, _)| *origin));
        format!("{:.3} ms", (ns.into() - origin) as f64 / 1e6)
    }
}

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

pub(crate) use decide::{Refusal, W_NS, WAIT_NS};
pub(crate) use dense::SIDE;
pub(crate) use history::{Class, Found, History};
pub(crate) use place::{Basis, Ordinal, Placement, Start};
// The rest of the module's surface is read by its tests and the rig's fixtures only.
#[cfg(test)]
pub(crate) use compare::{Group, Outcome, Split};
#[cfg(test)]
pub(crate) use decide::{Capacity, Cause, Decision, Short, Verdict};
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
/// Estimated stamps may step back by this much without an admission failure: the fitter's
/// `MAX_ESTIMATE_BACKSTEP_NS` (`device_clock.rs`), restated here rather than imported so the
/// placement history never depends on the fitter's policy.
pub(crate) const MAX_ESTIMATE_BACKSTEP_NS: i128 = 2_000_000;
/// The nominal rates an input generation may run at.
pub(crate) const RATES: std::ops::RangeInclusive<u32> = 8_000..=768_000;
