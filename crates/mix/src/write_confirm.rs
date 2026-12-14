//! Confirmed writes (ADR 0058 P.8 with the bounded design of the #614 judgment, rule C3 with its
//! C1 fast path): a written automation point is committed only after an applicable occurrence of
//! its application is confirmed presented.
//!
//! While a Player confirms presentation ([`MixEngine::confirm_write_stamps`]), the writer's reports
//! do not go to the ring when the block renders: they are held in a preallocated store ordered by
//! their play and output ordinal `q` (the Main output render ordinal carrying the application,
//! [`WriteStamp::output`]) and released, in order, at the end of a device callback whose fill
//! succeeded ([`MixEngine::release_write_stamps`]), once each is decided:
//!
//! - Presented: `q` lies below the presentation frontier the Player hands over as it consumes
//!   frames ([`MixEngine::presented_to`]: the render ordinal after the last output frame given to
//!   the device). Frames already given to the device are presented, even if the device still holds
//!   them.
//! - Discarded: `q` lies in an interval the Player proved was never presented: what was rendered
//!   past the frontier when the converter restarts ([`MixEngine::discard_unpresented`], a Locate or
//!   a re-anchor; delay lines run on, so an application whose `q` lies beyond what was rendered
//!   survives), and everything past the frontier when the play ends at a reset (a Stop clears the
//!   delay lines). Such a report is delivered `unheard`: it keeps its governing state (value,
//!   glide, release, `Took`) and writes no point. Each writing track whose reads ran into the
//!   interval is cut there with real values: an End at its read at `q = from - 1` and a Start at its
//!   read at `q = to`, made from the evidence the writer keeps per block ([`Evidence`]). A proven
//!   discard is no omission: nothing is counted or announced.
//!
//! A fill that fails publishes none of the held reports: they are omitted and counted
//! ([`MixEngine::write_fill_failed`]). A store that is full takes nothing more: the report is counted
//! as dropped and breaks its run, as a full ring does. Evidence a cut needs that is no longer kept
//! breaks every run instead (counted as omitted). No allocation, lock or wait: every store is made
//! with the writer on the control thread; the work is bounded by the stores' capacities.

use super::*;

/// Reports the held store keeps (sized by measurement with the rest of the stores).
pub const HELD: usize = 4096;
/// Blocks of evidence kept, across the writing tracks.
pub const EVIDENCE: usize = 2048;
/// Read segments kept per block of evidence; a block with more cannot be cut inside.
pub const SEGMENTS: usize = 8;
/// Discarded intervals kept at once.
pub const DISCARDS: usize = 32;

/// The read segments of one block: where each starts (sample) and its first read position.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Segments {
    at: [(usize, Samples); SEGMENTS],
    n: usize,
    /// More segments than kept: the block cannot be cut inside past the last one kept.
    over: bool,
}

impl Segments {
    /// The segment starting at sample `i` reads `x` there.
    pub(super) fn note(&mut self, i: usize, x: Samples) {
        if self.n < SEGMENTS {
            self.at[self.n] = (i, x);
            self.n += 1;
        } else {
            self.over = true;
        }
    }

    /// The read at sample `i`, when kept.
    fn read(&self, i: usize) -> Option<Samples> {
        let j = self.at[..self.n].iter().rposition(|(s, _)| *s <= i)?;
        if self.over && j + 1 == self.n {
            return None;
        }
        let (s, x) = self.at[j];
        Some(x.saturating_add(i64::try_from(i - s).unwrap_or(i64::MAX)))
    }
}

/// What one block of a writing track was read and written under: enough to make a report at any of
/// its samples with real values.
#[derive(Clone, Copy)]
pub(super) struct Evidence {
    /// The play it belongs to (set when it is kept).
    pub(super) play: u64,
    pub(super) track: TrackId,
    /// The source ordinal of its first sample, and the delay from source to Main output.
    pub(super) k0: SourceOrd,
    pub(super) after: i64,
    pub(super) frames: usize,
    pub(super) segs: Segments,
    pub(super) glide: Glide,
    pub(super) serial: u64,
    pub(super) map: u64,
    pub(super) floor: SourceOrd,
    pub(super) run: u64,
    pub(super) lanes: Lanes,
}

impl Evidence {
    /// The output ordinal of its first sample.
    fn q0(&self) -> i64 {
        self.k0.get().saturating_add(self.after)
    }

    /// Whether its output covers `q`.
    fn covers(&self, q: i64) -> bool {
        let q0 = self.q0();
        q >= q0 && q < q0.saturating_add(i64::try_from(self.frames).unwrap_or(i64::MAX))
    }

    /// The report of `kind` for each of its lanes at output ordinal `q` (inside it), when its read
    /// there is kept.
    fn report(&self, kind: StampKind, q: i64, lane: StampLane) -> Option<WriteStamp> {
        let i = usize::try_from(q - self.q0()).ok()?;
        let x = self.segs.read(i)?;
        let k = self.k0.plus(i64::try_from(i).ok()?);
        let g = if lane == StampLane::Mute { 0.0 } else { self.glide.db(i) };
        let w = WriteStamp::new(kind, self.serial, self.track, lane, x, k).with_glide(g).floored(self.floor).mapped(self.map).reaching(self.after);
        Some(WriteStamp { run: self.run, ..w })
    }
}

/// What a held entry is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mark {
    /// A report the writer made.
    Report,
    /// A cut at a discarded interval's edge: an End (before it) or a Start (after it), made from
    /// the evidence when it is released.
    CutEnd,
    CutStart,
}

#[derive(Clone, Copy)]
struct Held {
    x: WriteStamp,
    play: u64,
    q: i64,
    mark: Mark,
}

/// A discarded interval of output ordinals of one play.
#[derive(Clone, Copy, Default)]
struct Discard {
    play: u64,
    from: i64,
    to: i64,
}

/// The held reports of the writer and what decides them.
pub(crate) struct Confirm {
    /// A Player confirms presentation: reports are held until it does.
    pub(super) on: bool,
    held: Vec<Held>,
    omitted: Arc<AtomicU64>,
    /// The play (one run of render ordinals from 0) the next report belongs to: raised at a reset.
    play: u64,
    /// The presentation frontier of the current play: every output ordinal below it was given to
    /// the device.
    presented: i64,
    /// The render ordinal after the last block rendered in the current play.
    rendered: i64,
    discards: [Discard; DISCARDS],
    nd: usize,
    /// Evidence by block, a ring across the writing tracks of the current play.
    evidence: Vec<Evidence>,
    next_ev: usize,
    /// A cut could not be made (evidence no longer kept, a store full): every report released after
    /// it carries at least this run, so nothing continues a run across it.
    floor_run: u64,
}

impl Confirm {
    /// The stores (control thread: allocates).
    pub(super) fn new(omitted: Arc<AtomicU64>) -> Confirm {
        Confirm {
            on: false,
            held: Vec::with_capacity(HELD),
            omitted,
            play: 0,
            presented: 0,
            rendered: 0,
            discards: [Discard::default(); DISCARDS],
            nd: 0,
            evidence: Vec::with_capacity(EVIDENCE),
            next_ev: 0,
            floor_run: 0,
        }
    }

    /// Holds `x` in order of play and output ordinal (after any held entry at the same place);
    /// false when the store is full (nothing is published early).
    pub(super) fn hold(&mut self, x: WriteStamp) -> bool {
        let q = if x.kind == StampKind::Stopped { self.rendered } else { x.output.get() };
        self.insert(Held { x, play: self.play, q, mark: Mark::Report })
    }

    fn insert(&mut self, h: Held) -> bool {
        if self.held.len() >= self.held.capacity() {
            return false;
        }
        let at = self.held.iter().rposition(|e| (e.play, e.q) <= (h.play, h.q)).map_or(0, |i| i + 1);
        self.held.insert(at, h);
        true
    }

    /// A block's evidence (the oldest is replaced when the ring is full).
    pub(super) fn note(&mut self, ev: Evidence) {
        if !self.on {
            return;
        }
        let ev = Evidence { play: self.play, ..ev };
        if self.evidence.len() < self.evidence.capacity() {
            self.evidence.push(ev);
        } else {
            self.evidence[self.next_ev] = ev;
            self.next_ev = (self.next_ev + 1) % EVIDENCE;
        }
    }

    /// The render ordinal after the block just rendered.
    pub(super) fn rendered_to(&mut self, end: i64) {
        self.rendered = self.rendered.max(end);
    }

    /// Output ordinals below `end` of the current play were given to the device.
    pub(super) fn presented_to(&mut self, end: i64) {
        self.presented = self.presented.max(end);
    }

    /// The output ordinals in `[from, to)` of the current play will never be presented: the cuts of
    /// every writing track whose reads ran into them are held for the release.
    fn discard(&mut self, from: i64, to: i64) -> bool {
        if from >= to {
            return true;
        }
        if self.nd >= DISCARDS {
            return false;
        }
        self.discards[self.nd] = Discard { play: self.play, from, to };
        self.nd += 1;
        let mut ok = true;
        for j in 0..self.evidence.len() {
            let ev = self.evidence[j];
            if ev.play != self.play {
                continue;
            }
            // The block holding the track's last presented read, when its reads ran on into the
            // interval (the track wrote there): a cut, End before and Start after.
            if !ev.covers(from - 1)
                || !self.evidence.iter().any(|e| e.play == ev.play && e.track == ev.track && e.q0() + i64::try_from(e.frames).unwrap_or(0) > from)
            {
                continue;
            }
            let lane = ev.lanes[0].unwrap_or(StampLane::Volume);
            let x = WriteStamp { output: OutputOrd::new(from - 1), ..WriteStamp::new(StampKind::End, ev.serial, ev.track, lane, 0, ev.k0) };
            ok &= self.insert(Held { x, play: self.play, q: from - 1, mark: Mark::CutEnd });
            if to < i64::MAX {
                let x = WriteStamp { output: OutputOrd::new(to), kind: StampKind::Start, ..x };
                ok &= self.insert(Held { x, play: self.play, q: to, mark: Mark::CutStart });
            }
        }
        ok
    }

    /// Whether `q` of `play` lies in a discarded interval.
    fn discarded(&self, play: u64, q: i64) -> bool {
        self.discards[..self.nd].iter().any(|d| d.play == play && q >= d.from && q < d.to)
    }

    /// The kept evidence of `track` in `play` covering output ordinal `q`.
    fn evidence_at(&self, play: u64, track: TrackId, q: i64) -> Option<Evidence> {
        self.evidence.iter().find(|e| e.play == play && e.track == track && e.covers(q)).copied()
    }
}

impl StampWriter {
    /// Audio thread, at a converter restart (a Locate, a re-anchor): what was rendered past the
    /// presentation frontier is discarded; the play goes on (delay lines run on).
    pub(crate) fn discard_unpresented(&mut self) {
        let (from, to) = (self.confirm.presented, self.confirm.rendered);
        if self.confirm.on && !self.confirm.discard(from, to) {
            self.lost();
        }
    }

    /// Audio thread, at a reset (a Stop, a count-in entered while playing, the end of playback):
    /// everything past the frontier is discarded (the delay lines are cleared), and the next report
    /// belongs to a new play whose render ordinals begin at 0.
    pub(crate) fn end_play(&mut self) {
        if !self.confirm.on {
            return;
        }
        if !self.confirm.discard(self.confirm.presented, i64::MAX) {
            self.lost();
        }
        self.confirm.play += 1;
        self.confirm.presented = 0;
        self.confirm.rendered = 0;
    }

    /// A cut that could not be held or made: every run is broken from here on, and the loss is
    /// counted as an omission.
    fn lost(&mut self) {
        self.confirm.omitted.fetch_add(1, Ordering::Relaxed);
        self.break_runs();
        self.confirm.floor_run = self.epoch;
    }

    /// Audio thread, at the end of a callback whose fill succeeded: every decided held entry goes
    /// to the ring in order; the first undecided one and everything after it wait.
    pub(crate) fn release(&mut self) {
        let mut n = 0;
        while n < self.confirm.held.len() {
            let h = self.confirm.held[n];
            let gone = self.confirm.discarded(h.play, h.q);
            if !(gone || h.play < self.confirm.play || h.q < self.confirm.presented) {
                break;
            }
            n += 1;
            match h.mark {
                Mark::Report => {
                    let unheard = gone && !matches!(h.x.kind, StampKind::Took | StampKind::Stopped);
                    self.publish(WriteStamp { unheard, ..h.x });
                }
                Mark::CutEnd | Mark::CutStart => self.cut(h, n),
            }
        }
        self.confirm.held.drain(..n);
        // A discarded interval no held entry can fall in any more is forgotten.
        let (held, mut k) = (&self.confirm.held, 0);
        for j in 0..self.confirm.nd {
            let d = self.confirm.discards[j];
            let live = d.play == self.confirm.play || held.iter().any(|h| h.play == d.play && h.q < d.to);
            if live {
                self.confirm.discards[k] = d;
                k += 1;
            }
        }
        self.confirm.nd = k;
    }

    /// One report to the ring; one it cannot hold is counted and breaks every run.
    fn publish(&mut self, x: WriteStamp) {
        let x = WriteStamp { run: x.run.max(self.confirm.floor_run), ..x };
        if self.tx.push(x).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            self.break_runs();
            self.confirm.floor_run = self.epoch;
        }
    }

    /// A cut at a discarded interval's edge, from the evidence of the block holding it, for every
    /// lane the block wrote. A Start where the writer already reported one (a material jump at the
    /// same read) is not made twice. Evidence no longer kept: every run is broken and the loss
    /// counted.
    fn cut(&mut self, h: Held, next: usize) {
        let kind = if h.mark == Mark::CutEnd { StampKind::End } else { StampKind::Start };
        let natural = self.confirm.held[next..]
            .iter()
            .take_while(|e| (e.play, e.q) == (h.play, h.q))
            .any(|e| e.mark == Mark::Report && e.x.track == h.x.track && e.x.kind == kind);
        if natural {
            return;
        }
        let Some(ev) = self.confirm.evidence_at(h.play, h.x.track, h.q) else {
            if kind == StampKind::End {
                self.lost();
            }
            return;
        };
        for lane in ev.lanes.into_iter().flatten() {
            match ev.report(kind, h.q, lane) {
                Some(x) => self.publish(x),
                None => {
                    self.lost();
                    return;
                }
            }
        }
    }

    /// Audio thread: the fill failed, so nothing it rendered was presented: every held report is
    /// omitted and counted, and every run is broken.
    pub(crate) fn fill_failed(&mut self) {
        let n = self.confirm.held.len() as u64;
        self.confirm.held.clear();
        if n > 0 {
            self.confirm.omitted.fetch_add(n, Ordering::Relaxed);
            self.break_runs();
        }
    }
}

impl MixEngine {
    /// Control thread, before the engine goes to the audio thread: a Player confirms the
    /// presentation of what this engine renders, so its write reports are held until it does
    /// ([`MixEngine::release_write_stamps`]).
    pub fn confirm_write_stamps(&mut self, on: bool) {
        if let Some(w) = self.stamps.as_mut() {
            w.confirm.on = on;
        }
    }

    /// Audio thread: output render ordinals below `end` of the current play were given to the
    /// device (the Player, as it consumes frames).
    pub fn presented_to(&mut self, end: i64) {
        if let Some(w) = self.stamps.as_mut() {
            w.confirm.presented_to(end);
        }
    }

    /// Audio thread, before the converter restarts: what was rendered past the presentation
    /// frontier will never be presented.
    pub fn discard_unpresented(&mut self) {
        if let Some(w) = self.stamps.as_mut() {
            w.discard_unpresented();
        }
    }

    /// Audio thread, at the end of a device callback whose fill succeeded: the decided held write
    /// reports are published.
    pub fn release_write_stamps(&mut self) {
        if let Some(w) = self.stamps.as_mut() {
            w.release();
        }
    }

    /// Audio thread: the callback's fill failed: its held write reports are omitted and counted.
    pub fn write_fill_failed(&mut self) {
        if let Some(w) = self.stamps.as_mut() {
            w.fill_failed();
        }
    }
}
