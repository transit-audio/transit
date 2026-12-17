//! Settledness of each writing track's path to Main, and invalidation when it changes (the #614
//! judgment's C3, steps 1, 4, 6 and 7; the maintainer's concession of 2026-12-14: "Accept explicitly
//! reported automation omissions when presentation cannot be established during path transitions.
//! Preserve the existing automation in those regions and break the written run cleanly.").
//!
//! The one applicable path a strip's application is proven through is its output edge into Main,
//! or into a bus whose reading aux (or folder) goes on, edge by edge, to Main. Each block, every
//! strip's output edge is observed as it was left by the routing pass: **steady** when it reads at
//! the delay its route's summing point asks for (Main's arrival, or the bus's, less the strip's own
//! latency), is not crossfading and read at the same delay the block before; **moving** otherwise (a
//! crossfade, a longer delay still waiting for history, a clamp); **unrouted** when its route is
//! no output, a hardware output, or a bus nothing reads. A writing strip's path is steady when
//! every edge on it is; a master's level stage has no edge (its delay is the inserts of the later
//! masters); a VCA's lane is proven through its least delayed steady member (with no live member
//! its ride reaches no audible path: its own position, nothing to prove, the coordinator's ruling
//! of 2026-12-14).
//!
//! While a Player confirms presentation, a writing track whose path is not steady this block, or
//! whose delay after the stage (`D_after`) differs from its last block's, opens an unproven stretch
//! of its source ordinals ([`confirm`]): from its first read whose output had not been presented
//! when the path changed (`k = P - D_after(old)`, `P` the presentation frontier) or this block's
//! first read, and never below the first read of the track's current run (the reads before it were
//! made under an earlier delay). A real End is cut at the read before it, the run is broken, and one omission is
//! counted (by reason). The stretch closes at the first block that renders wholly on a steady path
//! (the block before it ended steady, and nothing changed in it): a real Start is cut at its first
//! read. Reports inside are delivered unheard, so the stretch keeps its previous automation.
//! One change opens nothing (the coordinator's carve-out of 2026-12-16): the strip's output edge
//! restarting from an idle line at a longer delay, when the delay after the stage grew by exactly
//! that much ([`StampWriter::settle`] states the condition and what stays unproven).
//!
//! Real-time safety: the path table is made with each plan on the control thread (one entry per
//! track of its session, in [`BusRuns`]); the audio thread only rewrites entries. The work per block
//! is one pass over the strips, then for each writing track a walk along its route (at most one hop
//! per track, each hop a scan of the session's tracks for the bus's reader): bounded by the plan's
//! track count; no allocation, lock or wait.

use super::confirm::Reason;
use super::*;

/// A strip's output edge this block.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum Edge {
    /// Not rendered this block.
    #[default]
    Absent,
    /// Its route reaches no summing point this design proves (no output, a hardware output, a bus
    /// no strip reads, a loop's dropped feedback).
    Unrouted,
    /// Crossfading, waiting for history or clamped at the block's end.
    Moving,
    /// Steady at the block's end, but read at another delay than the block before (it moved during
    /// the block).
    Changed,
    Steady,
}

/// Where a writing track's path to Main stands this block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Reach {
    Steady,
    Moving,
    Unrouted,
}

/// One track's path state: this block's observation and, across the blocks of a play, what an
/// unproven stretch is decided from.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Path {
    pub(super) id: TrackId,
    /// This block: the strip's output edge, its fader offset (`Δ`), and for a VCA whether it has a
    /// live member (1) and a moving one (2).
    pub(super) edge: Edge,
    pub(super) delta: usize,
    pub(super) members: u8,
    /// This block: the strip wrote, its first read.
    k0: Option<i64>,
    /// The play the fields below belong to.
    play: u64,
    /// The output edge's delay the block before.
    eff: Option<usize>,
    /// The delay after the stage the block before, and whether its path ended steady.
    last_after: Option<i64>,
    prev_ok: bool,
    /// The first read of the track's current run in the play: its first written read, then the
    /// first read of each stretch's close. Every read from here on was made under `last_after`
    /// (a change of the delay after the stage opens a stretch), and every read before it lies in a
    /// stretch already opened or was presented when that stretch opened (review B1).
    start: Option<i64>,
    /// An unproven stretch is open.
    open: bool,
    /// This block: the output edge restarted from an idle line at a longer delay, by this many
    /// samples (the idle restart, below).
    restart: Option<usize>,
    /// The strip's own latency the block before (an idle restart is taken only while it holds).
    own: Option<usize>,
    /// An idle restart taken as steady in the current run: its first read and the delay after the
    /// stage before it. The reads of the run below that read were made under that delay.
    before: Option<(i64, i64)>,
    /// This block: the history the strip's live delay lines hold (how long an application stays
    /// resident in them; 0 when idle).
    store: usize,
    /// Across the play: the longest the track's storage along its path held (its own lines and
    /// each bus line after it), never lowered in a play: an application whose output ordinal is `q`
    /// has left that storage once `q + horizon` is rendered.
    horizon: i64,
    /// S2' (the segment rule): the end of the last discarded interval for which this track's
    /// storage moving was counted as one omission (one count per discard and track; no per-entry
    /// state).
    counted: i64,
}

impl Path {
    /// Track `id`'s entry (control thread, with the plan).
    pub(super) fn of(id: TrackId) -> Path {
        Path { id, ..Path::default() }
    }

    /// This block's observation cleared, and the play's fields begun again at a new play.
    fn begin(&mut self, play: u64) {
        self.edge = Edge::Absent;
        self.members = 0;
        self.k0 = None;
        self.restart = None;
        if self.play != play {
            *self = Path { id: self.id, play, prev_ok: true, ..Path::default() };
        }
    }
}

impl BusRuns {
    /// Audio thread, at a block's start: every track's observation cleared.
    pub(super) fn begin_paths(&mut self, play: u64) {
        for p in self.2.iter_mut() {
            p.begin(play);
        }
    }

    /// The path entry of track index `i`, when it is `id`'s (the storage was made from this
    /// session).
    fn path(&mut self, i: usize, id: TrackId) -> Option<&mut Path> {
        self.2.get_mut(i).filter(|p| p.id == id)
    }

    /// Audio thread, in the strip pass: the strip of track `id` (index `i`) wrote, its first read
    /// `k0`.
    pub(super) fn note_writing(&mut self, i: usize, id: TrackId, k0: i64) {
        if let Some(p) = self.path(i, id) {
            p.k0 = Some(k0);
        }
    }

    /// Audio thread, in the strip pass: strip `st` of track `t` (index `i`) left its output edge
    /// so this block.
    pub(super) fn note_edge(&mut self, i: usize, t: &Track, st: &Strip, at: &ReportAt<'_>, delta: usize) {
        let target = match &t.mixer.output {
            Route::Main => Some(at.main_arrival.saturating_sub(st.pdc_out)),
            Route::Bus(b) => at.busses.bus(*b).filter(|x| st.pdc_pos < x.reader).map(|x| x.arrival.saturating_sub(st.pdc_out)),
            _ => None,
        };
        let Some(p) = self.path(i, t.id) else { return };
        let e = st.edges[0];
        let changed = p.eff.is_some_and(|d| d != e.eff);
        // The idle restart: the post-fader line (the output edge's) was idle before this block and
        // was written this block (`fresh`: its write zeroed the ring first), so nothing of an
        // earlier block was resident in it; the tap started at its new, longer delay with no
        // crossfade, and the strip's own latency held.
        let own = p.own.replace(st.pdc_out);
        p.restart = p
            .eff
            .filter(|d| changed && st.tap.live && st.tap.fresh && e.eff > *d && e.from == e.eff && own.is_none_or(|o| o == st.pdc_out))
            .map(|d| e.eff - d);
        p.eff = Some(e.eff);
        p.delta = delta;
        // What its lines hold: the history a live line was written with (at most its ring: a
        // replacement line takes over at most that much); an idle line holds nothing.
        let held = |l: &DelayLine| if l.live { l.written } else { 0 };
        p.store = held(&st.tap).max(held(&st.tap_pre));
        p.edge = match target {
            None => Edge::Unrouted,
            Some(d) if e.from == e.eff && e.eff == d => {
                if changed {
                    Edge::Changed
                } else {
                    Edge::Steady
                }
            }
            Some(_) => Edge::Moving,
        };
    }
}

/// Where the path of track index `i` stands at the block's end, and whether an edge on it moved
/// during the block: its edges walked to Main, one hop per track at most. With `restart`, the
/// track's own edge's idle restart is not a movement here (its writer decides it against the delay
/// after the stage); every other edge's change is.
fn reach(paths: &[Path], s: &Session, i: usize, restart: bool) -> (Reach, bool) {
    let mut moved = false;
    let mut cur = i;
    for _ in 0..=s.tracks.len() {
        let (Some(p), Some(t)) = (paths.get(cur), s.tracks.get(cur)) else { return (Reach::Unrouted, moved) };
        if p.id != t.id {
            return (Reach::Unrouted, moved);
        }
        match p.edge {
            Edge::Absent | Edge::Unrouted => return (Reach::Unrouted, moved),
            Edge::Moving => return (Reach::Moving, true),
            Edge::Changed => moved |= !(restart && cur == i && p.restart.is_some()),
            Edge::Steady => {}
        }
        match &t.mixer.output {
            Route::Main => return (Reach::Steady, moved),
            Route::Bus(b) => {
                let reader = s.tracks.iter().position(|r| {
                    matches!(r.kind, TrackKind::Aux | TrackKind::Folder) && r.audio_from.is_none() && !r.inactive && r.mixer.input == Route::Bus(*b)
                });
                match reader {
                    Some(j) => cur = j,
                    None => return (Reach::Unrouted, moved),
                }
            }
            _ => return (Reach::Unrouted, moved),
        }
    }
    (Reach::Unrouted, moved)
}

/// The history the delay lines hold along track index `i`'s route to Main (its own and each
/// bus reader's after it, one hop per track at most): how long an application can stay resident.
fn storage(paths: &[Path], s: &Session, i: usize) -> usize {
    let mut sum = 0usize;
    let mut cur = i;
    for _ in 0..=s.tracks.len() {
        let (Some(p), Some(t)) = (paths.get(cur), s.tracks.get(cur)) else { break };
        if p.id != t.id {
            break;
        }
        sum = sum.saturating_add(p.store);
        let Route::Bus(b) = &t.mixer.output else { break };
        match s.tracks.iter().position(|r| {
            matches!(r.kind, TrackKind::Aux | TrackKind::Folder) && r.audio_from.is_none() && !r.inactive && r.mixer.input == Route::Bus(*b)
        }) {
            Some(j) => cur = j,
            None => break,
        }
    }
    sum
}

impl StampWriter {
    /// Audio thread, after the strip pass: each VCA's delay through its least delayed steady live
    /// member (`main` less the member's fader offset), and which VCAs have live members at all.
    pub(super) fn settle_vcas(&mut self, s: &Session, main: i64) {
        for (i, t) in s.tracks.iter().enumerate() {
            let Some(v) = t.mixer.vca.filter(|_| !t.inactive) else { continue };
            let Some(delta) = self.buses.2.get(i).filter(|p| p.id == t.id && p.edge != Edge::Absent).map(|p| p.delta) else { continue };
            let (r, moved) = reach(&self.buses.2, s, i, false);
            if let Some(j) = s.tracks.iter().position(|x| x.id == TrackId(v))
                && let Some(p) = self.buses.path(j, TrackId(v))
            {
                p.members |= if r == Reach::Moving || moved { 3 } else { 1 };
            }
            if r == Reach::Steady && !moved {
                let d = main.saturating_sub(i64::try_from(delta).unwrap_or(i64::MAX));
                self.buses.set_after(TrackId(v), |a| a.min(d));
            }
        }
    }

    /// Audio thread, after the strip pass: each writing strip's path (its delay after the stage
    /// `after`) decides whether an unproven stretch of it opens or closes.
    /// Each track that wrote in the play has its storage horizon raised to its path's lines; a track
    /// that did not write this block but whose path moved may count one omission for discarded
    /// audio still in its lines (S2', [`StampWriter::storage_moved`]; a writing track's is counted
    /// by [`StampWriter::settle`]).
    pub(super) fn settle_strips(&mut self, s: &Session, after: i64) {
        for i in 0..self.buses.2.len() {
            let Path { id, k0, restart, start, edge, .. } = self.buses.2[i];
            if k0.is_none() && start.is_none() {
                continue;
            }
            let held = i64::try_from(storage(&self.buses.2, s, i)).unwrap_or(i64::MAX);
            self.buses.2[i].horizon = self.buses.2[i].horizon.max(held);
            let (r, moved) = reach(&self.buses.2, s, i, true);
            if let Some(k0) = k0 {
                self.settle(i, id, (r, moved, restart), k0, after);
            } else if self.confirm.on && edge != Edge::Absent && (r == Reach::Moving || moved) {
                self.storage_moved(i);
            }
        }
    }

    /// S2' (the segment rule): track index `i`'s storage moved. When discarded audio of the current
    /// play may still be in its lines (the last discard's end plus the longest its storage held,
    /// not yet rendered), it may be replayed at a presented output: ONE `unsettled` omission is
    /// counted for it, once per discard and track. Nothing is held and no entry is marked.
    fn storage_moved(&mut self, i: usize) {
        let Some(to) = self.confirm.last_discard() else { return };
        let rendered = self.confirm.rendered_now();
        let Some(p) = self.buses.2.get_mut(i) else { return };
        if p.counted < to && rendered < to.saturating_add(p.horizon) {
            p.counted = to;
            self.confirm.count(Reason::Unsettled);
        }
    }

    /// Audio thread: the same for a master (its stage has no edge: steady) or a VCA (steady through
    /// a member, or with none; moving or unrouted when its live members have no steady path).
    pub(super) fn settle_bus(&mut self, i: usize, t: &Track, figure: bool, k0: i64, after: i64) {
        let members = self.buses.2.get(i).filter(|p| p.id == t.id).map_or(0, |p| p.members);
        let r = match t.kind {
            TrackKind::Vca if !figure && members & 2 != 0 => Reach::Moving,
            TrackKind::Vca if !figure && members != 0 => Reach::Unrouted,
            _ => Reach::Steady,
        };
        self.settle(i, t.id, (r, false, None), k0, after);
    }

    /// One writing track's block: `r` where its path stands at the block's end, whether it moved
    /// during the block, and its own edge's idle restart (by how much its delay grew).
    ///
    /// The idle restart (the coordinator's carve-out from C3, 2026-12-16): the output edge's line
    /// was idle before this block (nothing of an earlier block resident in it), the tap started at
    /// its new delay with no crossfade, and the delay after the stage grew by exactly the edge's
    /// growth (no other term on the path changed). Every application is then heard once, the ones
    /// before at the old delay and the ones from this block at the new one: nothing is unproven,
    /// and no stretch opens. What stays unproven: a live line's delay change (a crossfade, signal
    /// in flight), a restart whose growth differs from the delay after the stage's (another term
    /// moved), a restart with no earlier block to compare with, a second restart in one run, and a
    /// change of the strip's own latency.
    fn settle(&mut self, i: usize, id: TrackId, (r, moved, restart): (Reach, bool, Option<usize>), k0: i64, after: i64) {
        if !self.confirm.on {
            return;
        }
        let frontier = self.confirm.frontier();
        let Some(p) = self.buses.path(i, id) else { return };
        let absorbed = restart.is_some_and(|j| p.before.is_none() && p.last_after.is_some_and(|a| after - a == i64::try_from(j).unwrap_or(i64::MAX)));
        let changed = moved || (restart.is_some() && !absorbed) || p.last_after.is_some_and(|a| a != after && !absorbed);
        let ok = r == Reach::Steady && !changed;
        // (open: from, the cut End's read and output ordinal; close: the Start's).
        let mut open = None;
        let mut close = None;
        if !ok && !p.open {
            p.open = true;
            // `P - D_after` holds for the reads of the current run only (they were made under
            // `last_after`): the stretch never starts below the run's first read. Below an idle
            // restart taken in the run, the reads were made under the delay before it.
            let from = match (p.start, p.last_after, p.before) {
                (Some(b), Some(_), Some((k1, a0))) if frontier.saturating_sub(a0) < k1 => frontier.saturating_sub(a0).max(b),
                (Some(_), Some(a), Some((k1, _))) => k0.min(frontier.saturating_sub(a)).max(k1),
                (Some(b), Some(a), None) => k0.min(frontier.saturating_sub(a)).max(b),
                _ => k0,
            };
            let at = |k: i64, a: i64| p.before.filter(|x| k < x.0).map_or(a, |x| x.1);
            // The cut End at the run's last presented read: below `from`, or, where the stage
            // stepped back to reads the old mapping already presented (a latency rise: `from` is
            // the new block's first read, below the frontier's), below the frontier's read (review
            // of #614 r8, (a): those reads were heard; the run does not end early).
            // (With an idle restart taken in the run the onset arms above keep their own End.)
            let end = p.start.filter(|b| from > *b).and(p.last_after).map(|a| {
                let top = if p.before.is_none() { frontier.saturating_sub(a) } else { from };
                let k = from.max(top) - 1;
                (k, k + at(k, a))
            });
            open = Some((from, end, if r == Reach::Unrouted { Reason::Unrouted } else { Reason::Unsettled }));
            p.before = None;
        } else if ok && p.open && p.prev_ok {
            p.open = false;
            p.start = Some(k0);
            p.before = None;
            close = Some((k0, k0.saturating_add(after)));
        }
        if absorbed && !p.open && close.is_none() {
            p.before = p.last_after.map(|a| (k0, a));
        }
        p.prev_ok = r == Reach::Steady;
        p.last_after = Some(after);
        p.start.get_or_insert(k0);
        // S2': the storage moved (an edge on the path moved, or the delay after the stage changed
        // other than by an idle restart): discarded audio still in it is announced once.
        if r == Reach::Moving || changed {
            self.storage_moved(i);
        }
        if let Some((from, end, reason)) = open {
            self.confirm.open(id, from);
            self.confirm.count(reason);
            if let Some((k, q)) = end
                && !self.confirm.hold_cut(id, k, q, false)
            {
                self.lost();
            }
            self.break_track(id);
        }
        if let Some((k, q)) = close {
            self.confirm.close(id, k);
            if !self.confirm.hold_cut(id, k, q, true) {
                self.lost();
            }
        }
    }
}
