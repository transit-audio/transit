//! The generation's transition store (design section a line 8, section f): every uncertain
//! interval, unioned with those it overlaps or abuts, kept until it is settled for every later
//! start and no pending start pins it. Fixed capacity; full with nothing prunable fails closed.
use super::history::{Found, Interval};

/// Records kept per input generation.
pub(crate) const RECORDS: usize = 64;

/// One unioned interval: frames `[start_frame, end_frame)` of one history scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Record {
    pub start_frame: u64,
    pub end_frame: u64,
    pub start_host: u64,
    pub end_host: u64,
    /// The sequence of the declared break that began the record's history scope.
    pub scope: u64,
    /// Which comparisons found its members (a bit per [`Found`]).
    pub found_by: u8,
    /// How many detections were unioned into it (extensions of an open stretch are not counted).
    pub members: u16,
    /// It holds a four-point stretch whose end is not final yet.
    pub open: bool,
    /// Its first frame is only a veto interval's start: the veto across missing evidence applies to
    /// later starts only (the asymmetric veto), so it does not reach back through that edge.
    pub veto_start: bool,
}

impl Record {
    const EMPTY: Record =
        Record { start_frame: 0, end_frame: 0, start_host: 0, end_host: 0, scope: 0, found_by: 0, members: 0, open: false, veto_start: false };

    /// Whether the record's end is final (no open stretch inside it).
    pub(crate) fn final_end(&self) -> bool {
        !self.open
    }
    /// Whether one of its members was found by `found`.
    pub(crate) fn found(&self, found: Found) -> bool {
        self.found_by & bit(found) != 0
    }
    /// Whether frames `[start, end]` (inclusive: an abutting range or an empty split interval at an
    /// edge counts) intersect or abut the record.
    pub(crate) fn touches(&self, start: u64, end: u64) -> bool {
        self.start_frame <= end && self.end_frame >= start
    }
    /// Whether the record touches a start's region `[start, end]` ([`Record::touches`]), except
    /// that a region ending exactly at a veto-only first frame lies before the veto's missing
    /// evidence: a later veto never supplies an earlier start's touching contradiction.
    pub(crate) fn touches_region(&self, start: u64, end: u64) -> bool {
        let reaches = if self.veto_start { self.start_frame < end } else { self.start_frame <= end };
        reaches && self.end_frame >= start
    }
}

fn bit(found: Found) -> u8 {
    1 << (found as u8)
}

/// The store: records ordered by start frame, disjoint and not abutting within a scope.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Store {
    records: [Record; RECORDS],
    len: usize,
    /// Full with nothing prunable: every later decision in the generation is refused.
    pub overflowed: bool,
    /// The pending start's pin: no record whose host extent ends after this is pruned.
    pin_floor: Option<u64>,
    /// The end frame of the newest evidence boundary: the live supported span starts there.
    pub supported_from: u64,
    /// The first frame a future dense comparison can still reach (eighteen observations back): a
    /// record ending there or later still suppresses it, so it is kept.
    pub dense_reach: u64,
}

impl Default for Store {
    fn default() -> Self {
        Self { records: [Record::EMPTY; RECORDS], len: 0, overflowed: false, pin_floor: None, supported_from: 0, dense_reach: u64::MAX }
    }
}

impl Store {
    pub(crate) fn records(&self) -> &[Record] {
        &self.records[..self.len]
    }

    /// Union `interval` (of scope `scope`) into the records it overlaps or abuts, or insert it.
    /// `detection` counts it as a new member; `open` marks a stretch whose end is not final.
    /// `newest_end` and `rate` let a full store prune what is settled for every later start.
    /// Bounded: one pass over at most [`RECORDS`] records.
    pub(crate) fn union(&mut self, interval: Interval, scope: u64, detection: bool, open: bool, newest_end: u64, rate: u32) {
        if self.overflowed {
            return;
        }
        let mut merged = Record {
            start_frame: interval.start_frame,
            end_frame: interval.end_frame.max(interval.start_frame),
            start_host: interval.start_host,
            end_host: interval.end_host.max(interval.start_host),
            scope,
            found_by: bit(interval.found_by),
            members: u16::from(detection),
            open,
            veto_start: interval.found_by == Found::Veto,
        };
        let mut first = None;
        let mut count = 0;
        for (i, record) in self.records[..self.len].iter().enumerate() {
            if record.scope == scope && record.touches(merged.start_frame, merged.end_frame) {
                // The first frame stays veto-only while every member starting there is a veto.
                if record.start_frame < merged.start_frame {
                    merged.veto_start = record.veto_start;
                } else if record.start_frame == merged.start_frame {
                    merged.veto_start &= record.veto_start;
                }
                merged.start_frame = merged.start_frame.min(record.start_frame);
                merged.end_frame = merged.end_frame.max(record.end_frame);
                merged.start_host = merged.start_host.min(record.start_host);
                merged.end_host = merged.end_host.max(record.end_host);
                merged.found_by |= record.found_by;
                merged.members = merged.members.saturating_add(record.members);
                merged.open |= record.open;
                first.get_or_insert(i);
                count += 1;
            }
        }
        if let Some(first) = first {
            self.records[first] = merged;
            self.remove(first + 1, count - 1);
            return;
        }
        if self.len == RECORDS {
            self.prune(newest_end, rate);
        }
        if self.len == RECORDS {
            self.overflowed = true;
            return;
        }
        let at = self.records[..self.len].iter().position(|r| r.start_frame > merged.start_frame).unwrap_or(self.len);
        self.records.copy_within(at..self.len, at + 1);
        self.records[at] = merged;
        self.len += 1;
    }

    /// The open stretch's end is final: no record is open any more.
    pub(crate) fn close_open(&mut self) {
        for record in &mut self.records[..self.len] {
            record.open = false;
        }
    }

    /// Pin every record whose host extent ends after `floor` (a pending start's region and settling
    /// second), and every record created while the pin holds. Taken before a step's drain.
    pub(crate) fn pin(&mut self, floor: u64) {
        self.pin_floor = Some(floor);
    }
    pub(crate) fn unpin(&mut self) {
        self.pin_floor = None;
    }
    /// Test builds: the floor pinned before the last drain (None: unpinned).
    #[cfg(test)]
    pub(crate) fn pin_floor(&self) -> Option<u64> {
        self.pin_floor
    }

    /// Remove every record SETTLED FOR EVERY LATER START (its end final, and the live continuous
    /// supported span after it, from the later of its end and the end of the newest evidence
    /// boundary, at least one nominal second of frames) that no pending start pins.
    pub(crate) fn prune(&mut self, newest_end: u64, rate: u32) {
        let supported_from = self.supported_from;
        let floor = self.pin_floor;
        let mut kept = 0;
        for i in 0..self.len {
            let record = self.records[i];
            let span_from = record.end_frame.max(supported_from);
            let settled = record.final_end() && span_from.saturating_add(u64::from(rate)) <= newest_end && record.end_frame < self.dense_reach;
            let pinned = floor.is_some_and(|floor| record.end_host > floor);
            if !settled || pinned {
                self.records[kept] = record;
                kept += 1;
            }
        }
        self.len = kept;
    }

    fn remove(&mut self, at: usize, count: usize) {
        if count == 0 {
            return;
        }
        self.records.copy_within(at + count..self.len, at);
        self.len -= count;
    }

    /// Test builds: force `n` unsettled records into the store (the design's "Store overflow").
    #[cfg(test)]
    pub(crate) fn force_unsettled(&mut self, n: usize, scope: u64) {
        for i in 0..n {
            let frame = 1_000_000_000_000 + 10 * i as u64;
            let interval =
                Interval { start_frame: frame, end_frame: frame + 1, start_host: u64::MAX - 1, end_host: u64::MAX, found_by: Found::FourPoint };
            self.union(interval, scope, true, true, 0, 1);
        }
    }
}
