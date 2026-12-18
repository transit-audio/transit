//! Feeds the rig's stamps straight into an observation history, without a pump: the module-level
//! tests of `record::start::observed` (no worker, no lane; a lost publication is an ordinal hole).
use super::displaced::Case;
use crate::device_clock::{ClockKey, Direction, Observation};
use crate::record::start::observed::{Admission, History};

pub(super) const KEY: ClockKey = ClockKey { generation: 76, domain: 176, direction: Direction::Input };

/// Callback `k`'s observation and delivery time, as the rig's stream would publish it.
pub(super) fn observation(case: &Case, k: u64) -> (u64, Observation) {
    let (due, stamp) = case.stamp(k);
    let frames = u32::try_from(case.frames(k)).unwrap();
    let rate = u32::try_from(case.rate).unwrap();
    (due, Observation { key: KEY, first_frame: case.base_frame + case.first_frame(k), frames, nominal_rate: rate, stamp })
}

/// A history of `case` fed with callbacks `0..callbacks` (lost publications skipped).
pub(super) fn fed(case: &Case, callbacks: u64) -> History {
    let mut history = History::new(KEY, u32::try_from(case.rate).unwrap());
    feed(&mut history, case, 0..callbacks);
    history
}

/// Push callbacks `range` of `case`; returns each pushed callback's admission.
pub(super) fn feed(history: &mut History, case: &Case, range: std::ops::Range<u64>) -> Vec<(u64, Admission)> {
    let mut admissions = Vec::new();
    for k in range {
        if case.dropped.is_some_and(|dropped| dropped(k)) {
            continue;
        }
        admissions.push((k, history.push(observation(case, k).1)));
    }
    admissions
}
