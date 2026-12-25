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
//! whose delay to Main output (`d`) differs from its last block's, closes its write segment (the
//! segment rule, the maintainer's ruling of 2026-12-17): an unproven stretch of its APPLICATIONS
//! (render ordinals at the stage, never source ordinals) opens ([`confirm`]) from its first
//! application whose output had not been presented when the path changed (`r = P - d(old)`, `P`
//! the presentation frontier) or this block's first, and never below the segment's first. A real
//! End is cut at the application before it, the run is broken, and one omission is counted (by
//! reason). The stretch closes at the first block that renders wholly on a steady path (the block
//! before it ended steady, and nothing changed in it): a real Start is cut at its first
//! application. Reports inside are delivered unheard, so the stretch keeps its previous automation.
//! One change is a zero-length break with no boundary at all (the coordinator's carve-out of
//! 2026-12-16): the strip's output edge restarting from an empty line at a longer delay, when the
//! delay grew by exactly that much ([`StampWriter::settle`] states the condition and what stays a
//! real break).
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
    /// This block: the strip wrote, its first APPLICATION (render ordinal at the stage).
    k0: Option<i64>,
    /// The play the fields below belong to.
    play: u64,
    /// The output edge's delay the block before.
    eff: Option<usize>,
    /// The delay from the stage to Main output the block before (`q = r + d` for its
    /// applications), and whether its path ended steady.
    last_after: Option<i64>,
    prev_ok: bool,
    /// The first APPLICATION of the track's current segment in the play: its first written one,
    /// then the first of each segment opened since. Every application from here on was made under
    /// `last_after`, but for those below a zero-length break (`restarted`).
    start: Option<i64>,
    /// An unproven stretch is open.
    open: bool,
    /// This block: the output edge restarted from an idle line at a longer delay, by this many
    /// samples (the idle restart, below).
    restart: Option<usize>,
    /// The strip's own latency the block before (an idle restart is taken only while it holds).
    own: Option<usize>,
    /// A zero-length break (an empty line's restart) in the current segment: its first application
    /// `c` and the delay before it. Kept only while the applications below `c` may still be
    /// unpresented (`P - d < c`), so a discontinuity then closes the segment at the last
    /// application confirmed heard under the delay each was made with.
    restarted: Option<(i64, i64)>,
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
    /// member (`main` less the member's fader offset), and which VCAs have live members at all. An
    /// inactive VCA controls no member (ADR 0058 decision 6, amended 2026-12-14), so it has none.
    pub(super) fn settle_vcas(&mut self, s: &Session, main: i64) {
        for (i, t) in s.tracks.iter().enumerate() {
            let Some(v) = s.active_vca_of(t).filter(|_| !t.inactive).map(|v| v.id) else { continue };
            let Some(delta) = self.buses.2.get(i).filter(|p| p.id == t.id && p.edge != Edge::Absent).map(|p| p.delta) else { continue };
            let (r, moved) = reach(&self.buses.2, s, i, false);
            if let Some(j) = s.tracks.iter().position(|x| x.id == v)
                && let Some(p) = self.buses.path(j, v)
            {
                p.members |= if r == Reach::Moving || moved { 3 } else { 1 };
            }
            if r == Reach::Steady && !moved {
                let d = main.saturating_sub(i64::try_from(delta).unwrap_or(i64::MAX));
                self.buses.set_after(v, |a| a.min(d));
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
            let Path { id, k0, restart, start, edge, delta, .. } = self.buses.2[i];
            if k0.is_none() && start.is_none() {
                continue;
            }
            let held = i64::try_from(storage(&self.buses.2, s, i)).unwrap_or(i64::MAX);
            self.buses.2[i].horizon = self.buses.2[i].horizon.max(held);
            let (r, moved) = reach(&self.buses.2, s, i, true);
            if let Some(r0) = k0 {
                // The strip's delay to Main output is Main's arrival less its fader offset.
                let d = after.saturating_sub(i64::try_from(delta).unwrap_or(i64::MAX));
                self.settle(i, id, (r, moved, restart), r0, d);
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

    /// One writing track's block (the segment rule): `r` where its path stands at the block's end,
    /// whether it moved during the block, its own edge's idle restart (by how much its delay grew);
    /// `r0` the block's first APPLICATION (render ordinal at the stage) and `d` the delay from the
    /// stage to Main output (`q = r + d`). Everything is counted in applications, never in source
    /// ordinals (a latency rise makes the stage read earlier source ordinals again).
    ///
    /// - A latency change or storage movement closes the segment at the last application confirmed
    ///   heard before it (the newest `r` with `r + d(r) < P`, `d(r)` the delay it was made under,
    ///   never below the segment's first) and opens the next at the first application wholly after
    ///   the path is steady again (the first block steady with the block before it steady): the gap
    ///   is announced once.
    /// - A restart of an EMPTY line (the coordinator's carve-out from C3, 2026-12-16: nothing of an
    ///   earlier block resident; the tap starts at its new delay with no crossfade; the delay grew by
    ///   exactly the edge's growth; the strip's own latency held) is a ZERO-length break: no
    ///   application is missing, so it writes no boundary at all (a break with no gap needs none);
    ///   only `(c, d_before)` is kept while the applications below `c` may still be unpresented.
    ///   What stays a real break: a live line's change, a restart whose growth differs from the
    ///   delay's, a restart with no earlier block, a second restart while the first is kept, and a
    ///   change of the strip's own latency.
    fn settle(&mut self, i: usize, id: TrackId, (r, moved, restart): (Reach, bool, Option<usize>), r0: i64, d: i64) {
        if !self.confirm.on {
            return;
        }
        let frontier = self.confirm.frontier();
        let Some(p) = self.buses.path(i, id) else { return };
        // Every application below the break is presented or discarded by now: nothing to keep.
        if p.restarted.is_some_and(|(c, _)| p.last_after.is_some_and(|a| frontier.saturating_sub(a) >= c)) {
            p.restarted = None;
        }
        let zero = restart.is_some_and(|j| p.restarted.is_none() && p.last_after.is_some_and(|a| d - a == i64::try_from(j).unwrap_or(i64::MAX)));
        let changed = moved || (restart.is_some() && !zero) || p.last_after.is_some_and(|a| a != d && !zero);
        let ok = r == Reach::Steady && !changed;
        // (open: from, the closing End's application and output ordinal; close: the Start's).
        let mut open = None;
        let mut close = None;
        if !ok && !p.open {
            p.open = true;
            // The last application confirmed heard is the one below `from`: under the current delay
            // `a`, `P - a`; below a kept zero-length break at `c`, those were made under `a0`.
            let from = match (p.start, p.last_after) {
                (Some(b), Some(a)) => {
                    let heard = match p.restarted {
                        Some((c, a0)) if frontier.saturating_sub(a) < c => c.min(frontier.saturating_sub(a0)),
                        _ => frontier.saturating_sub(a),
                    };
                    r0.min(heard).max(b)
                }
                _ => r0,
            };
            let at = |x: i64, a: i64| p.restarted.filter(|z| x < z.0).map_or(a, |z| z.1);
            let end = p.start.filter(|b| from > *b).and(p.last_after).map(|a| (from - 1, from - 1 + at(from - 1, a)));
            open = Some((from, end, if r == Reach::Unrouted { Reason::Unrouted } else { Reason::Unsettled }));
            p.restarted = None;
        } else if ok && p.open && p.prev_ok {
            p.open = false;
            p.start = Some(r0);
            p.restarted = None;
            close = Some((r0, r0.saturating_add(d)));
        } else if zero && ok && !p.open {
            p.restarted = p.last_after.map(|a| (r0, a));
        }
        p.prev_ok = r == Reach::Steady;
        p.last_after = Some(d);
        p.start.get_or_insert(r0);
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
