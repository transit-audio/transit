//! Calls a hosted plug-in was handed with more frames than it was prepared for (its host splits
//! each to the maximum). Never expected: the engine renders no longer block. Counted on the audio
//! side with one relaxed add; reported by the instance's main-thread service: the first time at
//! once, then at most once per [`QUIET_TICKS`] service calls while the count keeps changing, so a
//! regression that repeats every block cannot flood the log.

use std::sync::atomic::{AtomicU64, Ordering};

/// Service calls after a report before the next one may be made.
pub const QUIET_TICKS: u64 = 1000;

#[derive(Debug, Default)]
pub struct Oversize {
    count: AtomicU64,
    /// The count last reported (main thread only).
    reported: AtomicU64,
    /// Service calls since the last report (main thread only).
    since: AtomicU64,
}

impl Oversize {
    /// Audio side: one more split call. Allocation- and lock-free.
    pub fn count(&self) {
        self.count.fetch_add(1, Ordering::Relaxed);
    }

    /// Main thread, once per service call: the total to report now, if one is due.
    pub fn due(&self) -> Option<u64> {
        let since = self.since.fetch_add(1, Ordering::Relaxed).saturating_add(1);
        let count = self.count.load(Ordering::Relaxed);
        let reported = self.reported.load(Ordering::Relaxed);
        if count == reported || (reported > 0 && since < QUIET_TICKS) {
            return None;
        }
        self.reported.store(count, Ordering::Relaxed);
        self.since.store(0, Ordering::Relaxed);
        Some(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_split_is_reported_at_once_and_later_ones_after_a_quiet_interval() {
        let o = Oversize::default();
        assert_eq!(o.due(), None, "nothing split");
        o.count();
        assert_eq!(o.due(), Some(1), "the first at once");
        assert_eq!(o.due(), None, "no change");
        // A split every service call: reported again only after QUIET_TICKS calls.
        let mut reports = Vec::new();
        for tick in 1..=2 * QUIET_TICKS {
            o.count();
            if let Some(n) = o.due() {
                reports.push((tick, n));
            }
        }
        assert_eq!(reports, vec![(QUIET_TICKS - 1, QUIET_TICKS), (2 * QUIET_TICKS - 1, 2 * QUIET_TICKS)]);
    }
}
