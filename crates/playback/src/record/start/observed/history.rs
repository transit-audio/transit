//! An input generation's observation history: the fixed-capacity ring, admission, the
//! non-evidence classes and the search keys (design section a line 2, section f).
use super::store::Store;
use super::{CAPACITY, MAX_ESTIMATE_BACKSTEP_NS, RATES};
use crate::device_clock::{ClockKey, Observation, Quality};

/// What an entry of the history is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// An admitted observation with valid timing: the only class that supports a placement.
    Evidence,
    /// An `Invalid` stamp without a declaration: an evidence boundary.
    Unusable,
    /// An `Invalid` stamp that declares a reset of acquisition: a segment boundary and the start
    /// of a new history scope.
    Declared,
    /// Frames the stream counted but never published (an ordinal hole): an evidence boundary.
    Hole,
    /// An observation that failed admission: an evidence boundary.
    Failed,
}

/// One entry of the ring: an admitted observation, or a non-evidence entry whose `host_ns` carries
/// the previous admitted host time and whose `first_frame` is its own ordinal when sane, else the
/// previous end, so both search keys are non-decreasing over the ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub first_frame: u64,
    pub host_ns: u64,
    pub backend_callback_ns: i64,
    pub backend_frame_ns: i64,
    pub frames: u32,
    pub uncertainty_us: u32,
    pub quality: Quality,
    pub class: Class,
    /// The observation's own ordinal and rate are well formed, whatever its stamp: its first frame
    /// is not before the previous entry's end, its end is representable, and its nominal rate is
    /// the generation's (within 8 to 768 kHz). False for a hole and for a substituted ordinal.
    pub ordinal_ok: bool,
}

impl Entry {
    pub(super) const EMPTY: Entry = Entry {
        first_frame: 0,
        host_ns: 0,
        backend_callback_ns: 0,
        backend_frame_ns: 0,
        frames: 0,
        uncertainty_us: 0,
        quality: Quality::Invalid,
        class: Class::Unusable,
        ordinal_ok: false,
    };
    fn marker(first_frame: u64, frames: u32, host_ns: u64, class: Class) -> Self {
        Self { first_frame, frames, host_ns, class, ..Self::EMPTY }
    }
    /// Whether this entry can carry a duplex ordinal's correspondence (design section b, the
    /// ordinal ruling): genuine delivered frames under a well-formed ordinal and rate, with valid
    /// timing or an `Invalid` stamp alone. Timestamp validity is not required: the ordinal is
    /// callback-relative. A declared break, a hole, a failed admission or a malformed ordinal or
    /// rate is not.
    pub(crate) fn carries_ordinal(&self) -> bool {
        self.ordinal_ok && matches!(self.class, Class::Evidence | Class::Unusable)
    }
    /// The exclusive end of this entry's frames (saturating: a hole wider than `u32` frames ends at
    /// the next entry's first frame, which the search keys use instead).
    pub(crate) fn end(&self) -> u64 {
        self.first_frame.saturating_add(u64::from(self.frames))
    }
    pub(crate) fn is_evidence(&self) -> bool {
        self.class == Class::Evidence
    }
}

/// Which comparison found an uncertain interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Found {
    FourPoint,
    Dense,
    Veto,
    Admission,
    Dispatch,
}

/// An uncertain interval: frames `[start_frame, end_frame)`, with host times for the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Interval {
    pub start_frame: u64,
    pub end_frame: u64,
    pub start_host: u64,
    pub end_host: u64,
    pub found_by: Found,
}

/// What admission did with one observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    /// Stored as evidence.
    Admitted,
    /// An `Invalid` stamp without a declaration.
    Unusable,
    /// An `Invalid` stamp that declares a reset: a new history scope.
    Declared,
    /// Failed a chronology or ordinal test; the backend chronology reference is kept.
    Failed,
    /// Failed because its backend callback time stepped back beyond the tolerance: rejected, and
    /// the backend chronology reference restarts for the next observation (chronology recovery).
    Recovered,
    /// Another generation's observation, or a block without frames: not stored.
    Ignored,
}

/// The backend chronology reference of the current history scope.
#[derive(Clone, Copy, Debug)]
pub(super) struct Backend {
    callback_ns: i64,
    frame_ns: i64,
    quality: Quality,
}

/// The observation history of one input generation. Allocated once by its owner; `push` never
/// allocates.
pub(crate) struct History {
    pub(super) key: ClockKey,
    pub(super) rate: u32,
    pub(super) entries: Box<[Entry]>,
    /// Entries ever stored; entry `seq` lives at `seq % CAPACITY` while `seq >= oldest()`.
    pub(super) pushed: u64,
    /// The sequence of the last declared break (0: the generation's start).
    pub(super) scope_start: u64,
    /// The last admitted host callback time (generation-wide: host stamps strictly increase).
    pub(super) host: Option<u64>,
    /// The exclusive end of the newest entry's frames.
    pub(super) next_frame: Option<u64>,
    /// The backend chronology reference: restarts at a declared break and on a callback backstep.
    pub(super) backend: Option<Backend>,
    /// The open run of consecutive admission failures: its first frame and host key.
    pub(super) failures: Option<(u64, u64)>,
    /// The paired capture time of the generation's first admitted observation, in ns.
    pub(super) first_capture_ns: Option<i128>,
    pub(super) seen_frames: bool,
    pub(super) ignored: u64,
    /// Detections so far and the newest interval (a diagnostic: the store keeps the intervals).
    pub(super) found: u64,
    pub(super) last_found: Option<Interval>,
    /// The coalesced admission-failure intervals so far and the newest (the admission stage alone).
    pub(super) admission_found: (u64, Option<Interval>),
    /// The four-point comparisons' state.
    pub(super) cmp: super::compare::Comparisons,
    /// The transition store: every interval, unioned, until settled for every later start.
    pub(super) store: Store,
    /// The sequences of the newest declared breaks (a ring of [`BREAKS`]), for a start's scope.
    pub(super) breaks: [u64; BREAKS],
    /// The first frame of each remembered declared break (beside [`History::breaks`]): the frames
    /// before it belong to the scope it closes.
    pub(super) break_frames: [u64; BREAKS],
    pub(super) break_count: usize,
    /// The rate is the generation's first observation's (a history made before the lane runs).
    adopt_rate: bool,
}

/// Declared breaks remembered per generation for [`History::scope_of`].
pub(crate) const BREAKS: usize = 16;

impl History {
    /// Allocates the ring once. A rate outside 8 kHz to 768 kHz admits nothing.
    pub(crate) fn new(key: ClockKey, rate: u32) -> Self {
        Self {
            key,
            rate,
            entries: vec![Entry::EMPTY; CAPACITY].into_boxed_slice(),
            pushed: 0,
            scope_start: 0,
            host: None,
            next_frame: None,
            backend: None,
            failures: None,
            first_capture_ns: None,
            seen_frames: false,
            ignored: 0,
            found: 0,
            last_found: None,
            admission_found: (0, None),
            cmp: super::compare::Comparisons::default(),
            store: Store::default(),
            breaks: [0; BREAKS],
            break_frames: [0; BREAKS],
            break_count: 0,
            adopt_rate: false,
        }
    }

    /// A history for an input lane, allocated before its device starts: the generation's nominal
    /// rate is taken from its first observation (every observation of a lane carries the lane's).
    pub(crate) fn for_lane(key: ClockKey) -> Self {
        Self { adopt_rate: true, ..Self::new(key, 0) }
    }

    /// A test history of one clean input generation: `block`-frame observations at `rate` whose
    /// last one ends at frame `frames` (the first starts at `frames % block`), each block's first
    /// frame captured at `opened_ns` plus its frames' nominal duration and delivered at its end,
    /// every stamp a valid backend estimate. Fed through [`History::push`], as the clock worker
    /// feeds it.
    #[cfg(any(test, feature = "test-hooks"))]
    pub(crate) fn clean_for_test(key: ClockKey, rate: u32, block: u32, opened_ns: u64, frames: u64) -> Self {
        let ns = |frames: u64| u64::try_from(u128::from(frames) * 1_000_000_000 / u128::from(rate)).unwrap_or(u64::MAX);
        let mut history = Self::new(key, rate);
        let mut first = frames % u64::from(block);
        while first < frames {
            let delivered = ns(first + u64::from(block));
            history.push(Observation {
                key,
                first_frame: first,
                frames: block,
                nominal_rate: rate,
                stamp: crate::device_clock::Stamp {
                    host_callback_ns: opened_ns + delivered,
                    backend_callback_ns: delivered as i64,
                    backend_frame_ns: ns(first) as i64,
                    quality: Quality::BackendEstimate,
                    offset_uncertainty_ns: None,
                    discontinuity: false,
                },
            });
            first += u64::from(block);
        }
        history
    }

    /// The transition store.
    #[cfg(test)]
    pub(crate) fn store(&self) -> &Store {
        &self.store
    }
    /// Test builds: force `n` unsettled records into the transition store, in the current history
    /// scope (the design's "Store overflow": unsettled intervals forced into one generation).
    #[cfg(test)]
    pub(crate) fn force_unsettled(&mut self, n: usize) {
        self.store.force_unsettled(n, self.scope_start);
    }
    /// Pin, before a step's drain, every record a pending start at host time `floor` onward can
    /// reference (design section f: pins before pruning, including the first drain).
    pub(crate) fn pin(&mut self, floor: u64) {
        self.store.pin(floor);
    }
    pub(crate) fn unpin(&mut self) {
        self.store.unpin();
    }
    /// The store was full with nothing prunable: every later decision is refused.
    pub(crate) fn overflowed(&self) -> bool {
        self.store.overflowed
    }
    /// The exclusive end of the newest entry's frames.
    pub(crate) fn next_frame(&self) -> Option<u64> {
        self.next_frame
    }
    /// The history scope (its declared break's sequence) of entry `seq`; None when the break that
    /// began it is older than the remembered ones.
    pub(crate) fn scope_of(&self, seq: u64) -> Option<u64> {
        let kept = self.break_count.min(BREAKS);
        let newest = (0..kept).map(|i| self.breaks[(self.break_count - 1 - i) % BREAKS]).find(|&b| b <= seq);
        match newest {
            Some(b) => Some(b),
            None if self.break_count <= BREAKS => Some(0),
            None => None,
        }
    }

    /// The history scope of the frames from `frame` on (an interval's first frame): the newest
    /// remembered declared break at or before it, 0 for the generation's own; `u64::MAX` (no start's
    /// scope) when the break that began it is older than the remembered ones. An interval is
    /// recorded in the scope of the observations it covers, never in the scope current when its
    /// comparison finished: a declared break can be admitted before the comparisons of the segment
    /// it closes are finalized (the review's C3).
    pub(crate) fn scope_at_frame(&self, frame: u64) -> u64 {
        let kept = self.break_count.min(BREAKS);
        let newest = (0..kept).map(|i| (self.break_count - 1 - i) % BREAKS).find(|&slot| self.break_frames[slot] <= frame);
        match newest {
            Some(slot) => self.breaks[slot],
            None if self.break_count <= BREAKS => 0,
            None => u64::MAX,
        }
    }

    pub(crate) fn key(&self) -> ClockKey {
        self.key
    }
    #[cfg(test)]
    pub(crate) fn rate(&self) -> u32 {
        self.rate
    }
    /// Entries ever stored (the next entry's sequence).
    #[cfg(test)]
    pub(crate) fn pushed(&self) -> u64 {
        self.pushed
    }
    /// The oldest sequence still in the ring.
    pub(crate) fn oldest(&self) -> u64 {
        self.pushed.saturating_sub(CAPACITY as u64)
    }
    /// The sequence of the current history scope's declared break (0: the generation's start).
    #[cfg(test)]
    pub(crate) fn scope_start(&self) -> u64 {
        self.scope_start
    }
    /// Whether any observation with frames has arrived (for `NoAudio` against `NoTiming`).
    pub(crate) fn seen_frames(&self) -> bool {
        self.seen_frames
    }
    /// The paired capture time of the generation's first admitted observation, in ns.
    pub(crate) fn first_capture_ns(&self) -> Option<i128> {
        self.first_capture_ns
    }
    /// Observations of another generation or without frames, never stored.
    #[cfg(test)]
    pub(crate) fn ignored(&self) -> u64 {
        self.ignored
    }
    /// How many intervals have been found, and the newest.
    #[cfg(test)]
    pub(crate) fn found(&self) -> (u64, Option<Interval>) {
        (self.found, self.last_found)
    }
    /// How many admission-failure intervals the admission stage has reported, and the newest.
    #[cfg(test)]
    pub(crate) fn admission_found(&self) -> (u64, Option<Interval>) {
        self.admission_found
    }
    /// Entry `seq`, unless it was never stored or has been evicted.
    pub(crate) fn entry(&self, seq: u64) -> Option<&Entry> {
        if seq < self.oldest() || seq >= self.pushed {
            return None;
        }
        self.entries.get((seq % CAPACITY as u64) as usize)
    }

    /// Admit one drained observation and run the comparisons it completes: bounded work (at most
    /// two entries stored; see [`History::compare`]).
    pub(crate) fn push(&mut self, o: Observation) -> Admission {
        trace!(
            "observation frames [{}, {}) host {} backend callback {:.3} ms capture {:.3} ms ({:?})",
            o.first_frame,
            o.first_frame + u64::from(o.frames),
            super::trace::host(o.stamp.host_callback_ns),
            o.stamp.backend_callback_ns as f64 / 1e6,
            o.stamp.backend_frame_ns as f64 / 1e6,
            o.stamp.quality
        );
        let admission = self.admit(o);
        trace!("  -> entry {}: {admission:?}", self.pushed.saturating_sub(1));
        if admission != Admission::Ignored {
            self.compare();
            let reach = self.pushed.saturating_sub(2 * super::SIDE as u64);
            self.store.dense_reach = if reach >= self.oldest() { self.entry(reach).map_or(0, |e| e.first_frame) } else { u64::MAX };
            self.store.prune(self.next_frame.unwrap_or(0), self.rate);
        }
        admission
    }

    fn admit(&mut self, o: Observation) -> Admission {
        if o.key != self.key || o.frames == 0 {
            self.ignored = self.ignored.saturating_add(1);
            return Admission::Ignored;
        }
        self.seen_frames = true;
        if std::mem::take(&mut self.adopt_rate) {
            self.rate = o.nominal_rate;
        }
        let end = o.first_frame.checked_add(u64::from(o.frames));
        let sane = end.is_some() && self.next_frame.is_none_or(|next| o.first_frame >= next);
        if let Some(next) = self.next_frame.filter(|&next| sane && o.first_frame > next) {
            let frames = u32::try_from(o.first_frame - next).unwrap_or(u32::MAX);
            let host = self.host.unwrap_or(0);
            self.keep(Entry::marker(next, frames, host, Class::Hole));
        }
        let first = if sane { o.first_frame } else { self.next_frame.unwrap_or(o.first_frame) };
        // Checked for every stamp, valid or not: the ordinal's admission rests on it.
        let ordinal_ok = sane && o.nominal_rate == self.rate && RATES.contains(&o.nominal_rate);
        let carried = self.host.unwrap_or(0);
        let stamp = o.stamp;
        if stamp.quality == Quality::Invalid {
            if stamp.discontinuity {
                // A declared reset ends any open failure run inside the scope it closes.
                self.close_failures(first, carried);
                self.scope_start = self.pushed;
                self.breaks[self.break_count % BREAKS] = self.pushed;
                self.break_frames[self.break_count % BREAKS] = first;
                self.break_count += 1;
                self.backend = None;
                self.keep(Entry { ordinal_ok, ..Entry::marker(first, o.frames, carried, Class::Declared) });
                return Admission::Declared;
            }
            self.keep(Entry { ordinal_ok, ..Entry::marker(first, o.frames, carried, Class::Unusable) });
            return Admission::Unusable;
        }
        match self.chronology(&o, sane) {
            Ok(()) => {
                self.close_failures(o.first_frame, stamp.host_callback_ns);
                if self.first_capture_ns.is_none() {
                    let paired = i128::from(stamp.host_callback_ns) + i128::from(stamp.backend_frame_ns) - i128::from(stamp.backend_callback_ns);
                    self.first_capture_ns = Some(paired);
                }
                self.host = Some(stamp.host_callback_ns);
                self.backend = Some(Backend { callback_ns: stamp.backend_callback_ns, frame_ns: stamp.backend_frame_ns, quality: stamp.quality });
                let uncertainty_us = stamp.offset_uncertainty_ns.map_or(u32::MAX, |ns| u32::try_from(ns / 1_000).unwrap_or(u32::MAX));
                self.keep(Entry {
                    first_frame: o.first_frame,
                    host_ns: stamp.host_callback_ns,
                    backend_callback_ns: stamp.backend_callback_ns,
                    backend_frame_ns: stamp.backend_frame_ns,
                    frames: o.frames,
                    uncertainty_us,
                    quality: stamp.quality,
                    class: Class::Evidence,
                    ordinal_ok,
                });
                Admission::Admitted
            }
            Err(recovered) => {
                if self.failures.is_none() {
                    self.failures = Some((first, carried));
                }
                if recovered {
                    self.backend = None;
                }
                self.keep(Entry { quality: stamp.quality, ordinal_ok, ..Entry::marker(first, o.frames, carried, Class::Failed) });
                if recovered { Admission::Recovered } else { Admission::Failed }
            }
        }
    }

    /// The admission tests of a valid stamp. `Err(true)` is a backend callback backstep beyond the
    /// tolerance: chronology recovery restarts the backend reference.
    fn chronology(&self, o: &Observation, sane: bool) -> Result<(), bool> {
        let stamp = o.stamp;
        if !sane || o.nominal_rate != self.rate || !RATES.contains(&o.nominal_rate) || stamp.backend_frame_ns > stamp.backend_callback_ns {
            return Err(false);
        }
        if self.host.is_some_and(|host| stamp.host_callback_ns <= host) {
            trace!(
                "  failed: host stamp {} not after the last ADMITTED host stamp {} (host stamps strictly increase)",
                super::trace::host(stamp.host_callback_ns),
                super::trace::host(self.host.unwrap_or(0))
            );
            return Err(false);
        }
        let Some(previous) = self.backend else {
            return Ok(());
        };
        let estimated = stamp.quality == Quality::BackendEstimate && previous.quality == Quality::BackendEstimate;
        let tolerance = if estimated { MAX_ESTIMATE_BACKSTEP_NS } else { 0 };
        let callback_backstep = i128::from(previous.callback_ns) - i128::from(stamp.backend_callback_ns);
        let frame_backstep = i128::from(previous.frame_ns) - i128::from(stamp.backend_frame_ns);
        if callback_backstep > tolerance {
            trace!("  failed: backend callback stepped back {callback_backstep} ns (tolerance {tolerance})");
            return Err(true);
        }
        if frame_backstep > tolerance {
            trace!("  failed: backend capture stepped back {frame_backstep} ns (tolerance {tolerance})");
            return Err(false);
        }
        Ok(())
    }

    /// Close the open run of admission failures at `frame` (the first readmitted observation or a
    /// declared break): one coalesced interval.
    fn close_failures(&mut self, frame: u64, host: u64) {
        if let Some((start_frame, start_host)) = self.failures.take() {
            let interval = Interval { start_frame, end_frame: frame, start_host, end_host: host, found_by: Found::Admission };
            self.admission_found = (self.admission_found.0 + 1, Some(interval));
            self.report(interval, true, false);
        }
    }

    /// Record `interval` in the store (unioned) and in the diagnostic. A `detection` is a new
    /// comparison's finding; otherwise it extends the open stretch. `open`: its end is not final.
    pub(super) fn report(&mut self, interval: Interval, detection: bool, open: bool) {
        if detection {
            self.found = self.found.saturating_add(1);
            self.last_found = Some(interval);
        } else if let Some(last) = self.last_found.as_mut() {
            last.end_frame = last.end_frame.max(interval.end_frame);
            last.end_host = last.end_host.max(interval.end_host);
        }
        let (scope, newest, rate) = (self.scope_at_frame(interval.start_frame), self.next_frame.unwrap_or(0), self.rate);
        self.store.union(interval, scope, detection, open, newest, rate);
    }

    fn keep(&mut self, entry: Entry) {
        let slot = (self.pushed % CAPACITY as u64) as usize;
        if let Some(place) = self.entries.get_mut(slot) {
            *place = entry;
        }
        self.pushed = self.pushed.saturating_add(1);
        if entry.class != Class::Evidence {
            self.store.supported_from = self.store.supported_from.max(entry.end());
        }
        self.next_frame = Some(self.next_frame.map_or(entry.end(), |next| next.max(entry.end())));
    }

    /// The first EVIDENCE entry with a host time at or after `t`: a binary search over the
    /// non-decreasing host keys, then forward over non-evidence entries.
    pub(crate) fn first_at_or_after(&self, t: u64) -> Option<u64> {
        let mut seq = self.partition(|e| e.host_ns < t);
        while seq < self.pushed {
            if self.entry(seq).is_some_and(Entry::is_evidence) {
                return Some(seq);
            }
            seq += 1;
        }
        None
    }

    /// The entry whose frames hold `frame`, by a binary search over the non-decreasing first
    /// frames.
    pub(crate) fn containing(&self, frame: u64) -> Option<u64> {
        let after = self.partition(|e| e.first_frame <= frame);
        let seq = after.checked_sub(1).filter(|&seq| seq >= self.oldest())?;
        let entry = self.entry(seq)?;
        let end = self.entry(seq + 1).map_or(entry.end(), |next| next.first_frame.max(entry.end()));
        (frame < end).then_some(seq)
    }

    /// The first sequence in the ring whose entry fails `below` (keys are non-decreasing).
    fn partition(&self, below: impl Fn(&Entry) -> bool) -> u64 {
        let (mut low, mut high) = (self.oldest(), self.pushed);
        while low < high {
            let middle = low + (high - low) / 2;
            if self.entry(middle).is_some_and(&below) {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low
    }
}
