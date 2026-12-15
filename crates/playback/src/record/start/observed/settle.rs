//! Settlement (design section a line 8, E5): a start after an interval in its history scope is
//! placed only once its SETTLING SECOND is met: the nominal second of acquisition immediately
//! before the ESTIMATED start, frames `[F̂ - R, F̂)`, lies wholly after the final exclusive end of
//! every such interval, holds no evidence boundary (hole, unusable stamp, admission failure, a
//! declared break) and no pending dispatch candidate. Counted in captured frames at the nominal
//! rate, never in elapsed worker time.
use super::history::{Found, History};
use super::store::Record;

/// The settling second of a start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Settling {
    /// No interval of the scope lies before the region: nothing to settle.
    NotNeeded,
    /// Met: the supported span before `F̂` begins at frame `since` (logged with E5).
    Settled { since: u64 },
    /// Not met: settling restarts at frame `since` (an interval's end, or the first frame after
    /// interrupted evidence); an open stretch before the region counts as not final.
    Short { since: u64 },
    /// A pending dispatch candidate lies in the settling second: it may still clear.
    Dispatch,
    /// The entries of the settling second have been evicted from the ring.
    Evicted,
}

impl History {
    /// The settling second of a start estimated at frame `f_hat`, whose region begins at frame
    /// `region_start`, in history scope `scope`. Bounded: one pass over at most `RECORDS` records
    /// and over the entries of one nominal second (a binary search, then at most `CAPACITY`).
    /// Excursion records are not read here: [`History::excursion_at`] reads them.
    pub(crate) fn settling(&self, f_hat: u64, region_start: u64, scope: u64) -> Settling {
        self.settling_of(f_hat, region_start, scope, |r| !r.excursion_only())
    }

    /// [`History::settling`] over the records `counted` selects.
    pub(crate) fn settling_of(&self, f_hat: u64, region_start: u64, scope: u64, counted: impl Fn(&Record) -> bool) -> Settling {
        let rate = u64::from(self.rate);
        let mut since = None::<u64>;
        let mut open = false;
        for record in self.store.records().iter().filter(|r| r.scope == scope && r.start_frame < region_start && counted(r)) {
            since = Some(since.map_or(record.end_frame, |s| s.max(record.end_frame)));
            open |= !record.final_end();
        }
        let Some(mut since) = since else {
            return Settling::NotNeeded;
        };
        let second = f_hat.saturating_sub(rate);
        let oldest = self.entry(self.oldest()).map_or(u64::MAX, |e| e.first_frame);
        if self.oldest() > 0 && second < oldest {
            return Settling::Evicted;
        }
        // Interrupted evidence inside the second restarts it after the interruption.
        let mut seq = self.containing(second).unwrap_or(self.oldest());
        while let Some(entry) = self.entry(seq) {
            if entry.first_frame >= f_hat {
                break;
            }
            if !entry.is_evidence() {
                let end = self.entry(seq + 1).map_or(entry.end(), |next| next.first_frame.max(entry.end()));
                since = since.max(end);
            }
            seq += 1;
        }
        if let Some(stretch) = self.cmp.stretch.filter(|st| st.dispatch)
            && let Some(extent) = self.stretch_interval(stretch.first, stretch.last, Found::Dispatch)
            && extent.end_frame >= second
            && extent.start_frame < f_hat
        {
            return Settling::Dispatch;
        }
        if open || since > second || f_hat < rate {
            return Settling::Short { since };
        }
        Settling::Settled { since }
    }
}
