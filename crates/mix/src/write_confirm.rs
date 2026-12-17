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
//! Every cut is bound, when it is held, to its original evidence: the block's sequence number and
//! the sample within it (a Locate's Start, whose output no block has rendered yet, to the first
//! block that renders it). It is made from that evidence only, never from a later block reading the
//! same ordinal again, and checked again at release: a cut inside a discarded interval, the
//! poisoned hull or an unproven stretch of its track is not made.
//!
//! - Unproven (C3 steps 4 and 6): a writing track whose path to Main changed, or has not settled,
//!   or does not reach Main at all ([`settle`]), cannot prove the presentation of its reports
//!   whose output had not been presented when that happened. Each such stretch of the track's
//!   source ordinals is an [`Unsure`] interval: its reports are delivered `unheard` (the old
//!   automation stays), the run is broken with a real End at the track's last presented read
//!   before it and a real Start at its first read on the settled path after it, and the omission
//!   is counted once per stretch, by reason (`unsettled`, `unrouted`).
//!
//! The held store releases each track's reports in the order of their source ordinals: a report is
//! held at its output ordinal or, when the track's delay after the stage fell, after the track's
//! last held report (its `order`), so a governing value is never delivered behind a later one.
//!
//! A fill that fails publishes none of the held reports: they are omitted and counted
//! ([`MixEngine::write_fill_failed`]). A store that is full takes nothing more: the report is counted
//! as dropped and breaks its run, as a full ring does. Evidence a cut needs that is no longer kept
//! breaks every run instead (counted as omitted). A discarded interval the table cannot hold is
//! never taken as presented: it widens the play's poisoned hull, which release consults as it does
//! the discards (reports in it arrive unheard, cuts in it are not made), and a reset freezes the
//! ending play's hull onto its held entries before the next play begins. No allocation, lock or wait: every store is made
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
/// Unproven intervals kept at once (past them, every later report of the play is unproven).
pub const UNSURE: usize = 64;
/// Tracks whose release may wait on a resident negative decision (step 4.7) in one release while
/// the other tracks' entries go on; past them the release stops as a whole (the global hold).
pub const WAITING: usize = 16;

/// The read segments of one block: where each starts (sample) and its first read position.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Segments {
    at: [(usize, Samples); SEGMENTS],
    n: usize,
    /// More segments than kept: the block cannot be cut inside past the last one kept.
    over: bool,
    /// Where a Start renewed the stages' runs inside the block, and the runs from there on (review
    /// of steps 4.2 and 4.2b, CR2: a cut carries the run of its own sample, not the block's last).
    renew: [(usize, Runs); SEGMENTS],
    nr: usize,
    /// More renewals than kept: no run is known past the last one kept.
    renew_over: bool,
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

    /// A Start at sample `i` renewed the runs: reports from `i` on carry `run`.
    pub(super) fn renew(&mut self, i: usize, run: Runs) {
        if let Some(e) = self.renew[..self.nr].last_mut().filter(|e| e.0 == i) {
            e.1 = run;
        } else if self.nr < SEGMENTS {
            self.renew[self.nr] = (i, run);
            self.nr += 1;
        } else {
            self.renew_over = true;
        }
    }

    /// The runs in force at sample `i` (`first`: at the block's first sample, before any renewal
    /// inside it), when known.
    fn run_at(&self, i: usize, first: Runs) -> Option<Runs> {
        let kept = &self.renew[..self.nr];
        if self.renew_over && kept.last().is_none_or(|e| e.0 <= i) {
            return None;
        }
        Some(kept.iter().rev().find(|e| e.0 <= i).map_or(first, |e| e.1))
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
    /// The run of each stage at its first sample ([`Runs`]); the renewals inside it are in `segs`.
    pub(super) run: Runs,
    pub(super) lanes: Lanes,
    /// When it was kept (set when it is kept): the newest of two blocks reading the same source
    /// ordinal is the later. Its generation in [`EvRef`].
    pub(super) seq: u64,
    /// The render ordinal of its first sample (where the stage applied it: `k0` plus the stage's
    /// offset) and the writer's play identity: with the stage and lane, its applications' [`AppId`].
    pub(super) r0: i64,
    pub(super) app_play: u64,
    /// Its slot in the evidence ring (set when it is kept).
    pub(super) slot: u32,
    /// The lanes (bits by their place in `lanes`) for which the writer made an End at its last
    /// sample (a jump or mapping break at the next block's start, a lane no longer named, the
    /// Stop's cached Ends): set when that End is held ([`Confirm::ended`]).
    pub(super) ended: u8,
    /// Per lane (by its place in `lanes`, review r11 item 4): the sample plus one of the last cut
    /// End (`[0]`) and cut Start (`[1]`) made from it (0: none): a cut is made once per application
    /// and lane, whichever cause asked for it first (review of steps 4.2 and 4.2b, CR5)
    /// ([`Confirm::cut_made`]).
    pub(super) cut: [[usize; 2]; 3],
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

    /// The cut record of `lane`'s side `start` (0: none, or `lane` not one of its lanes).
    fn made(&self, lane: StampLane, start: bool) -> usize {
        self.lanes.iter().position(|l| *l == Some(lane)).map_or(0, |p| self.cut[p][usize::from(start)])
    }

    /// Whether its reads cover source ordinal `k`.
    fn reads(&self, k: i64) -> bool {
        let k0 = self.k0.get();
        k >= k0 && k < k0.saturating_add(i64::try_from(self.frames).unwrap_or(i64::MAX))
    }

    /// Whether the reads go on without a boundary from sample `i` to the block's next sample (`i`
    /// not its last): the read advances by one. `None`: not known (a read not kept, or `i` its
    /// last sample: across blocks only [`Evidence::ended`] tells, CR4).
    fn continues(&self, i: usize) -> Option<bool> {
        if i + 1 >= self.frames {
            return None;
        }
        let (x, y) = (self.segs.read(i)?, self.segs.read(i + 1)?);
        Some(y == x.saturating_add(1))
    }

    /// `x` named by this block's application at its sample `i` (design b.3, `AppId`).
    fn name(&self, x: WriteStamp, i: usize) -> WriteStamp {
        let r = self.r0.saturating_add(i64::try_from(i).unwrap_or(i64::MAX));
        x.of_application(self.app_play, r, EvRef { slot: self.slot, generation: self.seq })
    }

    /// The report of `kind` for each of its lanes at output ordinal `q` (inside it), when its read
    /// there is kept.
    fn report(&self, kind: StampKind, q: i64, lane: StampLane) -> Option<WriteStamp> {
        let i = usize::try_from(q - self.q0()).ok()?;
        let x = self.segs.read(i)?;
        let k = self.k0.plus(i64::try_from(i).ok()?);
        let g = if lane == StampLane::Mute { 0.0 } else { self.glide.db(i) };
        let run = self.segs.run_at(i, self.run)?;
        let w = WriteStamp::new(kind, self.serial, self.track, lane, x, k).with_glide(g).floored(self.floor).mapped(self.map).reaching(self.after);
        // The cut names this block's own application at that sample (design b.5, I4).
        Some(WriteStamp { run: run[Stage::of(lane).index()], ..self.name(w, i) })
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
    /// The cut before an unproven stretch (an End at the track's last presented read) and after
    /// it (a Start at its first settled read), made from the evidence of the block reading the
    /// report's source ordinal when it is released.
    UnsureEnd,
    UnsureStart,
}

/// The same-sample rank of a held entry (design b.5): at one application of one lane, a Start (the
/// writer's or a cut) leaves first, then the Applied, the GlideEnd, the End (the writer's or a cut).
fn rank(h: &Held) -> u8 {
    match h.mark {
        Mark::CutStart | Mark::UnsureStart => 1,
        Mark::CutEnd | Mark::UnsureEnd => 4,
        Mark::Report => match h.x.kind {
            StampKind::Start => 1,
            StampKind::GlideEnd => 3,
            StampKind::End => 4,
            StampKind::Applied | StampKind::Took | StampKind::Stopped => 2,
        },
    }
}

#[derive(Clone, Copy)]
struct Held {
    x: WriteStamp,
    play: u64,
    /// The output ordinal it is decided at.
    q: i64,
    /// Where it is released among the held entries of its play: `q`, or later, so each track's
    /// entries go out in the order of their source ordinals.
    order: i64,
    mark: Mark,
    /// Frozen at its play's end: the play's poisoned hull covered it (never presented), or the
    /// play's unproven tail (`muted`) did.
    void: bool,
    /// A cut's original evidence: its `seq` and the sample within it (none: a report, or a Locate's
    /// Start no block has rendered yet).
    bind: Option<(u64, usize)>,
    /// A report, or a discard's cut Start: its track's storage moved while the application (for
    /// the Start, the discarded gap before it) was still resident in it (step 4.7), so a discarded
    /// occurrence does not prove it unheard: it is decided `unsettled`.
    shaken: bool,
}

impl Held {
    /// Step 4.7: the newest output ordinal whose application this entry decides unheard when
    /// discarded: a report's own; a discard's cut Start's, the gap's last (the gap's applications
    /// are carried by no report, only by the cut pair around them; the Start decides them).
    /// None: the entry decides nothing resident.
    fn decides(&self) -> Option<i64> {
        match self.mark {
            Mark::Report => Some(self.q),
            Mark::CutStart => Some(self.q.saturating_sub(1)),
            _ => None,
        }
    }
}

/// What a report the release made records once the ring has accepted its whole group (step 4.3).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Rec {
    None,
    /// The writer's End: its block's boundary is the writer's own (CR4, [`Confirm::ended`]).
    Ended,
    /// A cut of one side (`start`) made at sample `i` of the kept block `(slot, seq)` (CR5).
    Cut {
        slot: u32,
        seq: u64,
        start: bool,
        i: usize,
        lane: StampLane,
    },
}

/// A report the release made, in publication order, before the ring takes it by groups.
#[derive(Clone, Copy)]
struct Staged {
    x: WriteStamp,
    rec: Rec,
    done: bool,
}

/// Whether `x` belongs to a point group (Took and Stopped write no point: each leaves alone).
fn grouped(x: &WriteStamp) -> bool {
    !matches!(x.kind, StampKind::Took | StampKind::Stopped)
}

/// Why a writing track's stretch is unproven.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Reason {
    /// Its path to Main changed or has not settled.
    Unsettled,
    /// Its output does not reach Main.
    Unrouted,
}

/// A stretch `[from, to)` of a track's source ordinals in a play whose presentation could not be
/// established (`to` is `i64::MAX` while it is open).
#[derive(Clone, Copy, Default)]
struct Unsure {
    play: u64,
    track: TrackId,
    from: i64,
    to: i64,
    /// The presentation frontier when it opened: an occurrence below it was given to the device
    /// already and is never unproven (review of #614 r8, (a): a latency rise re-reads source
    /// ordinals whose earlier occurrences were presented).
    presented: i64,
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
    /// The hull `[from, to)` of the current play's discarded intervals the table could not hold:
    /// every output ordinal in it is taken as never presented. Widening never fails.
    poison: Option<(i64, i64)>,
    /// Evidence by block, a ring across the writing tracks of the current play.
    evidence: Vec<Evidence>,
    next_ev: usize,
    /// A cut could not be made (evidence no longer kept, a store full): every report released after
    /// it carries at least this run, so nothing continues a run across it.
    floor_run: u64,
    /// The unproven stretches of the writing tracks, and past the table's room the output ordinal of
    /// the play from which every report is unproven.
    unsure: [Unsure; UNSURE],
    nu: usize,
    muted: Option<(u64, i64)>,
    /// Omissions by reason (one per unproven stretch).
    unsettled: Arc<AtomicU64>,
    unrouted: Arc<AtomicU64>,
    /// The next evidence's `seq`.
    seq: u64,
    /// Held Locate Starts not bound to evidence yet (each new block of evidence binds those it
    /// renders; the scan runs only while there are some).
    unbound: usize,
    /// The reports one release made, before the ring takes them by groups (at most the ring's
    /// size: a release stops making reports when it is full and the rest wait).
    out: Vec<Staged>,
}

impl Confirm {
    /// The stores (control thread: allocates).
    pub(super) fn new(omitted: Arc<AtomicU64>, unsettled: Arc<AtomicU64>, unrouted: Arc<AtomicU64>) -> Confirm {
        Confirm {
            on: false,
            held: Vec::with_capacity(HELD),
            omitted,
            play: 0,
            presented: 0,
            rendered: 0,
            discards: [Discard::default(); DISCARDS],
            nd: 0,
            poison: None,
            evidence: Vec::with_capacity(EVIDENCE),
            next_ev: 0,
            floor_run: 0,
            unsure: [Unsure::default(); UNSURE],
            nu: 0,
            muted: None,
            unsettled,
            unrouted,
            seq: 0,
            unbound: 0,
            out: Vec::with_capacity(WRITE_STAMPS),
        }
    }

    /// Whether a cut of side `start` at sample `i` of the kept block `seq` was made in this release
    /// already (its group not yet taken by the ring: CR5 is recorded on acceptance).
    fn staged_cut(&self, seq: u64, start: bool, i: usize, lane: StampLane) -> bool {
        self.out.iter().any(|s| matches!(s.rec, Rec::Cut { seq: q, start: st, i: j, lane: l, .. } if q == seq && st == start && j == i && l == lane))
    }

    /// Holds `x` in order of play and output ordinal (after any held entry at the same place), and
    /// never before an earlier held report of its track; false when the store is full (nothing is
    /// published early). The Stopped report goes after every held report of the play.
    pub(super) fn hold(&mut self, x: WriteStamp) -> bool {
        let play = self.play;
        let (q, order) = if x.kind == StampKind::Stopped {
            let last = self.held.iter().rev().find(|e| e.play == play).map_or(i64::MIN, |e| e.order);
            (self.rendered, self.rendered.max(last))
        } else {
            let q = x.output.get();
            (q, q.max(self.last_order(play, x.track)))
        };
        self.insert(Held { x, play, q, order, mark: Mark::Report, void: false, bind: None, shaken: false })
    }

    /// The release place of the last held report of `track` in `play` (`i64::MIN`: none).
    fn last_order(&self, play: u64, track: TrackId) -> i64 {
        self.held.iter().rev().find(|e| e.play == play && e.mark == Mark::Report && e.x.track == track).map_or(i64::MIN, |e| e.order)
    }

    /// Holds `h` after every held entry at the same place or earlier; a cut goes before the reports
    /// of its own application (its track and `r`; a Locate's Start not yet bound to evidence, whose
    /// `r` is not known yet: its output ordinal) that rank after it (design b.5, same-sample rank: a
    /// cut Start before an Applied of that sample).
    fn insert(&mut self, h: Held) -> bool {
        if self.held.len() >= self.held.capacity() {
            return false;
        }
        let end = self.held.iter().rposition(|e| (e.play, e.order) <= (h.play, h.order)).map_or(0, |i| i + 1);
        let at = if h.mark == Mark::Report {
            end
        } else {
            let from = self.held[..end].iter().rposition(|e| (e.play, e.order) != (h.play, h.order)).map_or(0, |i| i + 1);
            let own = |e: &Held| if h.bind.is_some() { e.x.app.r == h.x.app.r } else { e.q == h.q };
            (from..end)
                .find(|&i| {
                    let e = &self.held[i];
                    e.mark == Mark::Report && e.x.track == h.x.track && own(e) && rank(e) > rank(&h)
                })
                .unwrap_or(end)
        };
        self.held.insert(at, h);
        true
    }

    /// Holds an unproven stretch's cut `h` (its track and application in `h.x`) just before the
    /// first held report of its track whose application comes after the cut's, or is the cut's and
    /// ranks after it (design b.4 claim 4 and b.5: each track's entries in `(play, r, rank)` order;
    /// an End after an Applied of the same sample, a Start before it), or after the track's last.
    fn insert_at_source(&mut self, mut h: Held) -> bool {
        if self.held.len() >= self.held.capacity() {
            return false;
        }
        let (r, rk) = (h.x.app.r, rank(&h));
        let first =
            self.held.iter().position(|e| e.play == h.play && e.mark == Mark::Report && e.x.track == h.x.track && (e.x.app.r, rank(e)) > (r, rk));
        match first {
            Some(i) => {
                h.order = self.held[i].order;
                self.held.insert(i, h);
                true
            }
            None => {
                h.order = h.q.max(self.last_order(h.play, h.x.track));
                self.insert(h)
            }
        }
    }

    /// Opens an unproven stretch of `track` from source ordinal `from` in the current play; past the
    /// table's room, every report of the play from the presentation frontier on is unproven.
    pub(super) fn open(&mut self, track: TrackId, from: i64) {
        if self.nu < UNSURE {
            self.unsure[self.nu] = Unsure { play: self.play, track, from, to: i64::MAX, presented: self.presented };
            self.nu += 1;
        } else if self.muted.is_none() {
            self.muted = Some((self.play, self.presented));
        }
    }

    /// Closes `track`'s open stretch of the current play at source ordinal `to`.
    pub(super) fn close(&mut self, track: TrackId, to: i64) {
        let play = self.play;
        if let Some(u) = self.unsure[..self.nu].iter_mut().find(|u| u.play == play && u.track == track && u.to == i64::MAX) {
            u.to = to.max(u.from);
        }
    }

    /// The cut End before an unproven stretch, at source ordinal `k` (output ordinal `q`).
    pub(super) fn hold_cut(&mut self, track: TrackId, k: i64, q: i64, start: bool) -> bool {
        let x = WriteStamp::new(if start { StampKind::Start } else { StampKind::End }, 0, track, StampLane::Volume, 0, SourceOrd::new(k));
        let mark = if start { Mark::UnsureStart } else { Mark::UnsureEnd };
        // Bound now to the block that read `k` (for the Start, the block just rendered), and named
        // by that block's application there (unbound: its source ordinal stands in, as for a report
        // made without a block; such a cut publishes nothing).
        // The block whose output holds `q` (a source ordinal read twice, after a latency rise, has
        // two applications: the cut names the one at `q`); else the newest reading `k`.
        let at_q =
            self.evidence.iter().filter(|e| e.play == self.play && e.track == track && e.reads(k) && e.covers(q)).max_by_key(|e| e.seq).copied();
        let found = at_q.or_else(|| self.evidence_reading(self.play, track, k)).and_then(|e| Some((e, usize::try_from(k - e.k0.get()).ok()?)));
        let bind = found.map(|(e, i)| (e.seq, i));
        let x = found.map_or(x, |(e, i)| e.name(x, i));
        self.insert_at_source(Held { x, play: self.play, q, order: q, mark, void: false, bind, shaken: false })
    }

    /// Counts one omission for `reason`.
    pub(super) fn count(&self, reason: Reason) {
        let c = if reason == Reason::Unsettled { &self.unsettled } else { &self.unrouted };
        c.fetch_add(1, Ordering::Relaxed);
    }

    /// Step 4.7: `track`'s storage moved (its path is not steady this block) while the reports
    /// still resident in it (`q + horizon` not yet rendered) were held: each is marked, so a
    /// discarded occurrence no longer decides it unheard (bounded by the held store).
    /// True when any report was marked.
    pub(super) fn shake(&mut self, track: TrackId, horizon: i64) -> bool {
        let (play, rendered) = (self.play, self.rendered);
        let mut any = false;
        for h in self.held.iter_mut().filter(|h| h.play == play && h.x.track == track) {
            if h.decides().is_some_and(|q| rendered < q.saturating_add(horizon)) {
                h.shaken = true;
                any = true;
            }
        }
        any
    }

    /// The presentation frontier of the current play.
    pub(super) fn frontier(&self) -> i64 {
        self.presented
    }

    /// Whether the report of `track` at source ordinal `k` (output ordinal `q`) of `play` is
    /// unproven.
    fn unproven(&self, play: u64, track: TrackId, k: i64, q: i64) -> bool {
        self.muted.is_some_and(|(p, from)| p == play && q >= from)
            || self.unsure[..self.nu].iter().any(|u| u.play == play && u.track == track && k >= u.from && k < u.to && q >= u.presented)
    }

    /// Where the next block's evidence will be kept ([`Confirm::note`]): its slot and generation;
    /// [`EvRef::NONE`] while no Player confirms presentation (nothing is kept).
    pub(super) fn next_ref(&self) -> EvRef {
        if !self.on {
            return EvRef::NONE;
        }
        let slot = if self.evidence.len() < self.evidence.capacity() { self.evidence.len() } else { self.next_ev };
        EvRef { slot: u32::try_from(slot).unwrap_or(u32::MAX), generation: self.seq + 1 }
    }

    /// The kept evidence `r` names (none: replaced since, or never kept).
    #[cfg(test)]
    pub(super) fn kept(&self, r: EvRef) -> Option<Evidence> {
        self.evidence.get(usize::try_from(r.slot).ok()?).filter(|e| e.seq == r.generation).copied()
    }

    /// The writer held its End `x`: when it ends the last application of the kept block it names,
    /// that block records the End for its lane (review of steps 4.2 and 4.2b, CR4: the boundary
    /// after a block is known published only when the writer made it; continuity of raw positions
    /// across blocks proves nothing after a re-anchor). O(1) and at most three lanes.
    pub(super) fn ended(&mut self, x: &WriteStamp) {
        let Some(e) = self.evidence.get_mut(usize::try_from(x.app.ev.slot).unwrap_or(usize::MAX)) else { return };
        let last = e.r0.saturating_add(i64::try_from(e.frames).unwrap_or(i64::MAX)).saturating_sub(1);
        if e.seq != x.app.ev.generation || x.app.r != last {
            return;
        }
        if let Some(p) = e.lanes.iter().position(|l| *l == Some(x.lane)) {
            e.ended |= 1 << p;
        }
    }

    /// A cut of side `start` was published from sample `i` of the kept block `(slot, seq)` (CR5).
    /// O(1).
    fn cut_made(&mut self, slot: u32, seq: u64, start: bool, i: usize, lane: StampLane) {
        if let Some(e) = self.evidence.get_mut(usize::try_from(slot).unwrap_or(usize::MAX)).filter(|e| e.seq == seq)
            && let Some(p) = e.lanes.iter().position(|l| *l == Some(lane))
        {
            e.cut[p][usize::from(start)] = i.saturating_add(1);
        }
    }

    /// A block's evidence (the oldest is replaced when the ring is full).
    pub(super) fn note(&mut self, ev: Evidence) {
        if !self.on {
            return;
        }
        let at = self.next_ref();
        self.seq += 1;
        let ev = Evidence { play: self.play, seq: self.seq, slot: at.slot, ..ev };
        if self.evidence.len() < self.evidence.capacity() {
            self.evidence.push(ev);
        } else {
            self.evidence[self.next_ev] = ev;
            self.next_ev = (self.next_ev + 1) % EVIDENCE;
        }
        // A held Locate Start whose output this block renders first is bound to it (bounded by the
        // held store; only while one is unbound).
        if self.unbound > 0 {
            let mut left = 0;
            for h in self.held.iter_mut().filter(|h| h.mark == Mark::CutStart && h.bind.is_none()) {
                if h.play == ev.play && h.x.track == ev.track && ev.covers(h.q) {
                    h.bind = usize::try_from(h.q - ev.q0()).ok().map(|i| (ev.seq, i));
                    if let Some((_, i)) = h.bind {
                        h.x = ev.name(h.x, i);
                    }
                } else {
                    left += 1;
                }
            }
            self.unbound = left;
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
            // Not recorded, so never taken as presented: the play's poisoned hull covers it.
            self.poison = Some(self.poison.map_or((from, to), |(f, t)| (f.min(from), t.max(to))));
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
            // Or the track's first output of the play lies in the interval (a discard from the play's
            // start, or from before the track wrote): no read before it to end, but its run after
            // the interval begins with a cut Start all the same.
            let first = !ev.covers(from - 1)
                && ev.q0() >= from
                && ev.q0() < to
                && !self.evidence.iter().any(|e| e.play == ev.play && e.track == ev.track && (e.covers(from - 1) || e.q0() < ev.q0()));
            // Or its output ends before the interval and the track's next block (rendered right
            // after it) begins inside the interval: an idle line restarted at a longer delay between
            // them (the C3 carve-out), and the hole in the output holds nothing of the track's: its
            // last presented read is this block's last.
            let end = ev.q0() + i64::try_from(ev.frames).unwrap_or(0);
            let hole = end < from
                && self.evidence.iter().any(|e| {
                    e.play == ev.play
                        && e.track == ev.track
                        && e.r0 == ev.r0 + i64::try_from(ev.frames).unwrap_or(0)
                        && e.q0() > from - 1
                        && e.q0() < to
                });
            if !(ev.covers(from - 1) || first || hole)
                || !self.evidence.iter().any(|e| e.play == ev.play && e.track == ev.track && e.q0() + i64::try_from(e.frames).unwrap_or(0) > from)
            {
                continue;
            }
            let lane = ev.lanes[0].unwrap_or(StampLane::Volume);
            let qe = if hole { end - 1 } else { from - 1 };
            let base = WriteStamp { output: OutputOrd::new(qe), ..WriteStamp::new(StampKind::End, ev.serial, ev.track, lane, 0, ev.k0) };
            // Each cut is named by the application of the block it is bound to.
            let bind = usize::try_from(qe - ev.q0()).ok().map(|i| (ev.seq, i));
            let x = bind.map_or(base, |(_, i)| ev.name(base, i));
            if !first {
                ok &= self.insert(Held { x, play: self.play, q: qe, order: qe, mark: Mark::CutEnd, void: false, bind, shaken: false });
            }
            if to < i64::MAX {
                let x = WriteStamp { output: OutputOrd::new(to), kind: StampKind::Start, ..base };
                // The first block rendering `to`, when one already has (latency after the stage);
                // otherwise bound (and named) when it does.
                let first = self.evidence.iter().filter(|e| e.play == self.play && e.track == ev.track && e.covers(to)).min_by_key(|e| e.seq);
                let found = first.and_then(|e| Some((*e, usize::try_from(to - e.q0()).ok()?)));
                let bind = found.map(|(e, i)| (e.seq, i));
                let x = found.map_or(x, |(e, i)| e.name(x, i));
                self.unbound += usize::from(bind.is_none());
                ok &= self.insert(Held { x, play: self.play, q: to, order: to, mark: Mark::CutStart, void: false, bind, shaken: false });
            }
        }
        ok
    }

    /// Whether `q` of `play` lies in a discarded interval.
    fn discarded(&self, play: u64, q: i64) -> bool {
        self.discards[..self.nd].iter().any(|d| d.play == play && q >= d.from && q < d.to)
    }

    /// Whether `q` of `play` lies in the current play's poisoned hull.
    fn poisoned(&self, play: u64, q: i64) -> bool {
        play == self.play && self.poison.is_some_and(|(f, t)| q >= f && q < t)
    }

    /// At the play's end, before its storage serves the next play: the poisoned hull's decision is
    /// fixed on the held entries it covers, and the next play begins with none (bounded by the
    /// held store's capacity).
    fn freeze_poison(&mut self) {
        let play = self.play;
        if let Some((f, t)) = self.poison.take() {
            for h in self.held.iter_mut().filter(|h| h.play == play && h.q >= f && h.q < t) {
                h.void = true;
            }
        }
    }

    /// The same for the unproven tail past the stretch table's room: the ending play's `muted` is
    /// fixed on its held entries, and the next play begins with fresh overflow state (its own
    /// stretches may again find the table full of the old play's, and then mute itself).
    fn freeze_muted(&mut self) {
        let play = self.play;
        if let Some((_, from)) = self.muted.take().filter(|(p, _)| *p == play) {
            for h in self.held.iter_mut().filter(|h| h.play == play && h.q >= from) {
                h.void = true;
            }
        }
    }

    /// The kept evidence of sequence number `seq` (none: replaced since).
    fn evidence_seq(&self, seq: u64) -> Option<Evidence> {
        self.evidence.iter().find(|e| e.seq == seq).copied()
    }

    /// Whether report `x` of `play` may not be published as a cut: its output was discarded or
    /// poisoned, or its read lies in an unproven stretch of its track.
    fn blocked(&self, play: u64, x: &WriteStamp) -> bool {
        let q = x.output.get();
        self.discarded(play, q) || self.poisoned(play, q) || self.unproven(play, x.track, x.ordinal.get(), q)
    }

    /// The newest kept evidence of `track` in `play` reading source ordinal `k`.
    fn evidence_reading(&self, play: u64, track: TrackId, k: i64) -> Option<Evidence> {
        self.evidence.iter().filter(|e| e.play == play && e.track == track && e.reads(k)).max_by_key(|e| e.seq).copied()
    }

    /// Whether the writer itself already reported the boundary the cut `h` of `kind` would make
    /// (design b.5, coalescence of kinds: at most one Start and one End per `(track, stage, lane,
    /// r)`; the existing one wins, whichever arrived first). Two ways, both bounded:
    ///
    /// - held: a report of the same kind for the cut's application (its track and `r` once bound;
    ///   unbound, its output ordinal), anywhere in the held store, before or after the cut (a
    ///   report published in this release is still in the store until the release ends);
    /// - for an End, already published in an earlier release: inside the block, the track's reads
    ///   do not go on from the cut's read (`ev` at sample `i`) to the block's next sample (the
    ///   writer reports an End and a Start wherever they do not); at the block's last sample, the
    ///   writer recorded that it made that lane's End there ([`Evidence::ended`]; review of steps
    ///   4.2 and 4.2b, CR4: raw positions across blocks are no proof after a re-anchor).
    ///
    /// Per lane (review of steps 4.2 and 4.2b, CR3): with `lane`, only that lane's report stands for
    /// its boundary (one lane's End never discharges another's); without, any lane's (where the
    /// cut's evidence is gone and its lanes are not known).
    fn natural(&self, h: &Held, kind: StampKind, at: Option<(&Evidence, usize)>, lane: Option<StampLane>) -> bool {
        let own = |e: &Held| if h.bind.is_some() { e.x.app.r == h.x.app.r } else { e.q == h.q };
        let of = |e: &Held| lane.is_none_or(|l| e.x.lane == l);
        if self.held.iter().any(|e| e.play == h.play && e.mark == Mark::Report && e.x.track == h.x.track && e.x.kind == kind && own(e) && of(e)) {
            return true;
        }
        let Some((ev, i)) = at.filter(|_| kind == StampKind::End) else { return false };
        if i + 1 < ev.frames {
            // Inside the block: the writer reports an End wherever its own reads do not go on.
            return ev.continues(i) == Some(false);
        }
        // At its last sample: only an End the writer made there (CR4), for this lane; without a
        // lane (none is known here), any lane's.
        let bits = ev.lanes.iter().enumerate().filter(|(_, l)| l.is_some() && lane.is_none_or(|x| **l == Some(x))).fold(0u8, |b, (p, _)| b | 1 << p);
        ev.ended & bits != 0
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
        self.confirm.freeze_poison();
        self.confirm.freeze_muted();
        self.confirm.play += 1;
        self.confirm.presented = 0;
        self.confirm.rendered = 0;
    }

    /// A cut that could not be held or made: every run is broken from here on, and the loss is
    /// counted as an omission.
    pub(super) fn lost(&mut self) {
        self.confirm.omitted.fetch_add(1, Ordering::Relaxed);
        self.break_runs();
        self.confirm.floor_run = self.epoch;
    }

    /// Audio thread, at the end of a callback whose fill succeeded: every decided held entry goes
    /// to the ring in order; the first undecided one and everything after it wait. A resident
    /// negative decision (step 4.7) waits for its own track only: that track's entries after it
    /// wait with it, every other track's go on (per-track holds; past [`WAITING`] waiting tracks in
    /// one release, or at a `Stopped` report, the release stops there as a whole).
    pub(crate) fn release(&mut self) {
        let mut n = 0;
        // Step 4.7 at the held store's bound: past three quarters full, a resident negative decision
        // is not waited for: it is decided `unsettled` (counted once per release), never dropped.
        let pressed = self.confirm.held.len().saturating_mul(4) >= self.confirm.held.capacity().saturating_mul(3);
        let mut forced = false;
        // The tracks waiting in this release and the index of each one's first waiting entry.
        let mut waiting = [(TrackId(0), 0usize); WAITING];
        let mut nw = 0;
        while n < self.confirm.held.len() {
            // Room for what one entry makes (one report per lane at most): else the rest waits.
            if self.confirm.out.len() + 3 > self.confirm.out.capacity() {
                break;
            }
            let h = self.confirm.held[n];
            if waiting[..nw].iter().any(|w| w.0 == h.x.track) {
                n += 1;
                continue;
            }
            if nw > 0 && h.mark == Mark::Report && h.x.kind == StampKind::Stopped {
                break;
            }
            // Poisoned (a discard the table could not hold): never presented, as a discard.
            let poisoned = h.void || self.confirm.poisoned(h.play, h.q);
            let gone = poisoned || self.confirm.discarded(h.play, h.q);
            let unsure = h.mark == Mark::Report && h.x.kind != StampKind::Stopped && self.confirm.unproven(h.play, h.x.track, h.x.ordinal.get(), h.q);
            if !(gone || unsure || h.play < self.confirm.play || h.q < self.confirm.presented) {
                break;
            }
            // Step 4.7, negative finality: a report whose occurrence was discarded (a Locate) is
            // final only once the application has drained from its track's storage (`q` plus the
            // storage horizon rendered) or the play ended (a Stop clears the lines); until then it
            // waits, and if the storage moved while it was resident it is `unsettled`.
            // A discard's cut Start decides the gap before it (applications no report carries) the
            // same way: it waits while the gap is resident, and carries the announcement.
            let negative = (gone && !unsure && h.mark == Mark::Report && !matches!(h.x.kind, StampKind::Took | StampKind::Stopped))
                || (h.mark == Mark::CutStart && !poisoned);
            let resident = negative
                && h.play == self.confirm.play
                && h.decides().is_some_and(|q| self.confirm.rendered < q.saturating_add(self.buses.horizon(h.x.track)));
            if resident && !h.shaken && !pressed {
                if nw == WAITING {
                    break;
                }
                waiting[nw] = (h.x.track, n);
                nw += 1;
                n += 1;
                continue;
            }
            n += 1;
            if h.mark == Mark::CutStart && !poisoned {
                let unsettled = h.shaken || resident;
                if unsettled && !h.shaken {
                    forced = true;
                }
                if unsettled && h.shaken && self.buses.take_shook(h.x.track) {
                    self.confirm.count(Reason::Unsettled);
                }
                self.cut(Held { shaken: unsettled, ..h });
                continue;
            }
            match h.mark {
                Mark::Report => {
                    let unheard = (gone || unsure) && !matches!(h.x.kind, StampKind::Took | StampKind::Stopped);
                    let unsettled = negative && (h.shaken || resident);
                    if unsettled && !h.shaken {
                        forced = true;
                    }
                    if unsettled && h.shaken && self.buses.take_shook(h.x.track) {
                        self.confirm.count(Reason::Unsettled);
                    }
                    let rec = if h.x.kind == StampKind::End { Rec::Ended } else { Rec::None };
                    self.stage(WriteStamp { unheard, unsettled, ..h.x }, rec);
                }
                Mark::CutEnd | Mark::CutStart if !poisoned => self.cut(h),
                Mark::CutEnd | Mark::CutStart => {}
                // A cut whose own read was discarded is never heard: the stretch's reports stay
                // unheard and the run is already broken.
                Mark::UnsureEnd | Mark::UnsureStart if !gone => self.cut_at_source(h),
                Mark::UnsureEnd | Mark::UnsureStart => {}
            }
        }
        self.flush();
        if nw == 0 {
            self.confirm.held.drain(..n);
        } else {
            // Released: every entry before `n` but the waiting tracks' from their first waiting
            // entry on (in place, no allocation).
            let mut i = 0;
            self.confirm.held.retain(|e| {
                let keep = i >= n || waiting[..nw].iter().any(|w| w.0 == e.x.track && i >= w.1);
                i += 1;
                keep
            });
        }
        if forced {
            self.confirm.count(Reason::Unsettled);
        }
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
        // So is an unproven stretch of an ended play with nothing of its track held.
        let (held, mut k) = (&self.confirm.held, 0);
        for j in 0..self.confirm.nu {
            let u = self.confirm.unsure[j];
            if u.play == self.confirm.play || held.iter().any(|h| h.play == u.play && h.x.track == u.track) {
                self.confirm.unsure[k] = u;
                k += 1;
            }
        }
        self.confirm.nu = k;
        if self.confirm.muted.is_some_and(|(p, _)| p != self.confirm.play && !held.iter().any(|h| h.play == p)) {
            self.confirm.muted = None;
        }
    }

    /// An unproven stretch's cut, from the evidence it was bound to when held, for every lane the
    /// block wrote; none inside a discarded interval, the poisoned hull or an unproven stretch.
    /// Evidence no longer kept for its End or its Start: every run is broken and the loss counted.
    fn cut_at_source(&mut self, h: Held) {
        let kind = if h.mark == Mark::UnsureEnd { StampKind::End } else { StampKind::Start };
        let Some((ev, i)) = h.bind.and_then(|(s, i)| Some((self.confirm.evidence_seq(s)?, i))) else {
            // A required boundary whose evidence is gone (an End, or a Start bound to evidence
            // replaced since) is a loss: counted, and every run broken, unless the writer reported
            // that boundary itself. A Locate's Start that no block of its track rendered (the track
            // wrote nothing there) is no boundary at all.
            if (kind == StampKind::End || h.bind.is_some()) && !self.confirm.natural(&h, kind, None, None) {
                self.lost();
            }
            return;
        };
        let q = ev.q0().saturating_add(i64::try_from(i).unwrap_or(i64::MAX));
        let start = kind == StampKind::Start;
        for lane in ev.lanes.into_iter().flatten() {
            // Another cause's cut of this side was made at this application already for this lane
            // (CR5; per lane, review r11 item 4), in an earlier release or in this one.
            if ev.made(lane, start) == i.saturating_add(1) || self.confirm.staged_cut(ev.seq, start, i, lane) {
                continue;
            }
            // The writer's own boundary for this lane's application wins, whichever arrived first.
            if self.confirm.natural(&h, kind, Some((&ev, i)), Some(lane)) {
                continue;
            }
            match ev.report(kind, q, lane) {
                Some(x) if self.confirm.blocked(h.play, &x) => {}
                Some(x) => self.stage(x, Rec::Cut { slot: ev.slot, seq: ev.seq, start, i, lane }),
                None => {
                    self.lost();
                    return;
                }
            }
        }
    }

    /// One report the release made, kept for the ring in publication order (the release keeps room
    /// for it; past the store, it is counted and breaks every run, as a full ring does).
    fn stage(&mut self, x: WriteStamp, rec: Rec) {
        let x = WriteStamp { run: x.run.max(self.confirm.floor_run), ..x };
        if self.confirm.out.len() < self.confirm.out.capacity() {
            self.confirm.out.push(Staged { x, rec, done: false });
        } else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            self.break_runs();
            self.confirm.floor_run = self.epoch;
        }
    }

    /// Step 4.3 (design b.5, point groups): the release's reports go to the ring by groups. A group
    /// is the reports of one track, stage, lane and application in this release; each track's
    /// entries leave in `(r, rank)` order, so a group's reports follow one another on their lane
    /// (other lanes' and tracks' reports may lie between them: they go out after the group, each
    /// lane's order unchanged). `group_end` marks its last report. The ring takes a group whole or
    /// not at all: one it has no room for is counted as dropped, report by report, and breaks every
    /// run, as a full ring did. A group's records (CR4's End, CR5's cut) are set only once the ring
    /// took all of it. Bounded by the staged reports (at most the ring's size); no allocation.
    fn flush(&mut self) {
        let n = self.confirm.out.len();
        for j in 0..n {
            let s = self.confirm.out[j];
            if s.done {
                continue;
            }
            let member = |y: &WriteStamp| grouped(y) && y.track == s.x.track && y.lane == s.x.lane;
            let (mut last, mut size) = (j, 1usize);
            if grouped(&s.x) {
                for k in j + 1..n {
                    let y = self.confirm.out[k].x;
                    if !member(&y) {
                        continue;
                    }
                    if (y.app.play, y.app.r) != (s.x.app.play, s.x.app.r) {
                        break;
                    }
                    (last, size) = (k, size + 1);
                }
            }
            let fits = self.tx.slots() >= size;
            if !fits {
                self.dropped.fetch_add(size as u64, Ordering::Relaxed);
                self.break_runs();
                self.confirm.floor_run = self.epoch;
            }
            for k in j..=last {
                let y = self.confirm.out[k];
                if k != j && !member(&y.x) {
                    continue;
                }
                self.confirm.out[k].done = true;
                if fits {
                    let x = WriteStamp { run: y.x.run.max(self.confirm.floor_run), group_end: k == last, ..y.x };
                    // The room was counted for the whole group: never refused.
                    let _ = self.tx.push(x);
                }
            }
            if fits {
                for k in j..=last {
                    let y = self.confirm.out[k];
                    if k != j && !member(&y.x) {
                        continue;
                    }
                    match y.rec {
                        Rec::None => {}
                        Rec::Ended => self.confirm.ended(&y.x),
                        Rec::Cut { slot, seq, start, i, lane } => self.confirm.cut_made(slot, seq, start, i, lane),
                    }
                }
            }
        }
        self.confirm.out.clear();
    }

    /// A cut at a discarded interval's edge, from the evidence it was bound to (the block holding
    /// it), for every lane the block wrote; none inside a discarded interval, the poisoned hull or an
    /// unproven stretch. A Start or an End where the writer already reported one (a material jump at
    /// the same read), held before or after the cut or already published, is not made twice
    /// ([`Confirm::natural`]). Evidence no longer kept (an End's, or a bound Start's): every run is
    /// broken and the loss counted.
    fn cut(&mut self, h: Held) {
        let kind = if h.mark == Mark::CutEnd { StampKind::End } else { StampKind::Start };
        let Some((ev, i)) = h.bind.and_then(|(s, i)| Some((self.confirm.evidence_seq(s)?, i))) else {
            // A required boundary whose evidence is gone (an End, or a Start bound to evidence
            // replaced since) is a loss: counted, and every run broken, unless the writer reported
            // that boundary itself. A Locate's Start that no block of its track rendered (the track
            // wrote nothing there) is no boundary at all.
            if (kind == StampKind::End || h.bind.is_some()) && !self.confirm.natural(&h, kind, None, None) {
                self.lost();
            }
            return;
        };
        let q = ev.q0().saturating_add(i64::try_from(i).unwrap_or(i64::MAX));
        let start = kind == StampKind::Start;
        for lane in ev.lanes.into_iter().flatten() {
            // Another cause's cut of this side was made at this application already for this lane
            // (an unproven stretch's, an earlier discard's from the same frontier): one per
            // application and lane (CR5; per lane, review r11 item 4), in an earlier release or
            // this one.
            if ev.made(lane, start) == i.saturating_add(1) || self.confirm.staged_cut(ev.seq, start, i, lane) {
                continue;
            }
            // The writer's own boundary for this lane's application wins (one lane's never stands
            // for another's: CR3).
            if self.confirm.natural(&h, kind, Some((&ev, i)), Some(lane)) {
                continue;
            }
            match ev.report(kind, q, lane) {
                // A discard's cut inside an unproven stretch of its track: the stretch keeps its
                // old automation, so no point is cut into it (nor into what was never presented).
                Some(x) if self.confirm.blocked(h.play, &x) => {}
                Some(x) => {
                    // Step 4.7: a Start whose gap's storage moved while it was resident announces
                    // the gap before it as unproven.
                    let rec = Rec::Cut { slot: ev.slot, seq: ev.seq, start, i, lane };
                    self.stage(WriteStamp { unsettled: h.mark == Mark::CutStart && h.shaken, ..x }, rec);
                }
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

/// The store sizes, measured (#614, the bounded design's storage: "establish the actual memory
/// budget with measurements"): each preallocated store of the confirmation and the report ring, in
/// entries and bytes, printed for the build log. `size_of` is the same in every build profile.
#[cfg(test)]
mod store_sizes {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn the_confirmation_stores_are_measured() {
        let rows = [
            ("report ring (WRITE_STAMPS)", WRITE_STAMPS, size_of::<WriteStamp>()),
            ("held reports (HELD)", HELD, size_of::<Held>()),
            ("staged reports of a release (WRITE_STAMPS)", WRITE_STAMPS, size_of::<Staged>()),
            ("evidence blocks (EVIDENCE)", EVIDENCE, size_of::<Evidence>()),
            ("discarded intervals (DISCARDS)", DISCARDS, size_of::<Discard>()),
            ("unproven stretches (UNSURE)", UNSURE, size_of::<Unsure>()),
            ("path table, per session track", 1, size_of::<super::super::settle::Path>()),
        ];
        let mut total = 0;
        for (name, n, each) in rows {
            eprintln!("STORE {name}: {n} x {each} bytes = {} bytes", n * each);
            assert!(each > 0);
            total += n * each;
        }
        eprintln!("STORE total (one track): {total} bytes");
    }
}
