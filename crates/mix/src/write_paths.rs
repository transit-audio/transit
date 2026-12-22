//! The path table of confirmed writes (#614 design d.1): for every writing stage of a plan, every
//! exact path from the stage to a presented terminal, its class, its key reach and its storage,
//! made with the plan on the control thread and carried in the writer's per-plan storage
//! ([`crate::write_stamp::BusRuns`]).
//!
//! - **Paths** (design a.3). From the stage's strip, its output (edge 0) and its post-fader sends
//!   (edge `1 + i`), with the pre-fader sends too for the gate stage; an edge into a bus continues
//!   at every reader of that bus (an aux or folder reading it, active, not a taken output), and
//!   from a reader over every edge of it; a path ends at Main (with the active masters' chain) or
//!   at a hardware output the sink plan resolved. Not paths: an unresolved hardware name, a
//!   feedback edge the render drops (an edge into a bus some reader of which renders no later
//!   than the writer), a taken instrument output, a hardware insert's send, a sidechain key.
//! - **Identity is exact content**, never a hash: a path's hop list (track, edge index, pre or
//!   post, target) and, for Main, the ordered identities of the active masters. The interner
//!   ([`PathInterner`]) keeps the ids of the previous table only, so it never holds more than two
//!   plans' paths; ids grow and are never reused, so a path that disappears and returns is new.
//! - **Enumeration is decided before it is visited** (design d.1, JUDGE2 item 7): one reverse pass
//!   over the render order computes, per track, the number of terminal paths (saturating past
//!   [`PATH_ENUM`]), the longest and the shortest in hops, and whether a key consumer is reached.
//!   A stage over [`PATH_ENUM`] paths or [`DEPTH`] hops overflows WITHOUT a walk; otherwise the walk
//!   descends only into readers that reach a terminal, so every hop visited belongs to a path it
//!   emits.
//! - **Classes** (design d.1 and e), structural only: [`Class::Applicable`] when the stage has a
//!   path (an overflowed stage has paths and is applicable); [`Class::KeyOnly`] when it has none
//!   and reaches a key consumer whose insert is not bypassed; [`Class::NoConsequence`] otherwise.
//!   Nothing at run time enters a class (no send level, gate, crossfade or skip), so a route that
//!   is temporarily uncertain is a path, and its stage is never classified as without consequence.
//! - **Storage** (design e, revision 5, static inputs of the drainage pin): every node reachable
//!   from the stage through any edge (open or closed, to a terminal or not: readers with no
//!   output included) and the links between them.
//!
//! Nothing reads the table for a decision yet: the pivot (design k, commit 4) is its first reader.
#![cfg_attr(not(test), allow(dead_code))]

use super::*;
use std::collections::HashMap;

/// The most paths a stage enumerates; more is an enumeration overflow (`U`, design b.1 step 2).
pub(crate) const PATH_ENUM: usize = 32;
/// The most hops a path has; longer is an enumeration overflow.
pub(crate) const DEPTH: usize = 16;
/// The most send hops a supported path has (design a.4); more is unsupported.
pub(crate) const SEND_HOPS: usize = 4;

/// A writing stage (design a.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum StageKind {
    /// A strip's fader (Volume, Trim).
    Fader,
    /// A strip's gate (Mute): the fader's paths and the pre-fader sends'.
    Gate,
    /// A master's level stage (Volume).
    Master,
    /// A VCA's lane (Volume), applied in every live member's fader.
    Vca,
}

/// The stage a lane drives on a track of `kind`, or `None` where the render does not read the lane
/// (inert: a master's Trim and Mute, a VCA's Trim and Mute; design a.2) or it is no stage lane.
pub(crate) fn stage_of(kind: TrackKind, lane: &AutoParam) -> Option<StageKind> {
    let trim = matches!(lane, AutoParam::Plugin { slot: u8::MAX, .. });
    match kind {
        TrackKind::Master => matches!(lane, AutoParam::Volume).then_some(StageKind::Master),
        TrackKind::Vca => matches!(lane, AutoParam::Volume).then_some(StageKind::Vca),
        TrackKind::Audio | TrackKind::Instrument | TrackKind::Midi | TrackKind::Aux | TrackKind::Folder => match lane {
            AutoParam::Volume => Some(StageKind::Fader),
            AutoParam::Mute => Some(StageKind::Gate),
            _ if trim => Some(StageKind::Fader),
            _ => None,
        },
    }
}

/// Where a hop delivers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Target {
    Bus(BusId),
    /// A resolved hardware output (a same-stream output or a live cue), by its path name.
    Sink(String),
    Main,
}

/// One hop: the edge of a track and where it delivers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Hop {
    pub(crate) track: TrackId,
    /// 0: the output; `1 + i`: send `i`.
    pub(crate) edge: u16,
    pub(crate) pre: bool,
    pub(crate) to: Target,
}

/// A path's exact content: its hops and, ending at Main, the ordered active masters.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PathContent {
    pub(crate) hops: Vec<Hop>,
    pub(crate) masters: Vec<TrackId>,
}

/// A path's identity across plans (never reused).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct PathId(pub(crate) u64);

/// A send edge's identity: its generation changes when its target or its pre/post setting does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct EdgeId {
    pub(crate) track: TrackId,
    pub(crate) edge: u16,
    pub(crate) generation: u64,
}

/// A stage's structural class (design d.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// At least one path (A).
    Applicable,
    /// No path and no key consumer (N).
    NoConsequence,
    /// No path; a key consumer is reached (F).
    KeyOnly,
}

/// One stage's row.
#[derive(Clone, Debug)]
pub(crate) struct StageRow {
    pub(crate) track: TrackId,
    pub(crate) stage: StageKind,
    pub(crate) class: Class,
    /// A key consumer is reached (beside paths, it is ignored).
    pub(crate) keyed: bool,
    /// More than [`PATH_ENUM`] paths or a path longer than [`DEPTH`]: nothing was enumerated.
    pub(crate) overflow: bool,
    /// Its paths, sorted (empty on overflow).
    pub(crate) paths: Box<[PathId]>,
    /// A VCA's live members' fader stages (indexes into [`WritePaths::stages`]).
    pub(crate) members: Box<[u32]>,
    /// The nodes its material can be stored in (its own strip first) and the links between them
    /// (indexes into `storage`).
    pub(crate) storage: Box<[TrackId]>,
    pub(crate) links: Box<[(u16, u16)]>,
}

/// One path's row.
#[derive(Clone, Debug)]
pub(crate) struct PathRow {
    pub(crate) id: PathId,
    pub(crate) content: PathContent,
    /// Its send hops, in order.
    pub(crate) sends: Box<[EdgeId]>,
    /// More than [`SEND_HOPS`] send hops: its occurrences are uncertain (design a.4).
    pub(crate) unsupported: bool,
}

/// A plan's path table.
#[derive(Default)]
pub(crate) struct WritePaths {
    pub(crate) stages: Box<[StageRow]>,
    /// Every path of every stage, by id (sorted).
    pub(crate) paths: Box<[PathRow]>,
    /// Hops the walks visited making this table (bounded work, asserted by tests).
    pub(crate) visits: usize,
}

impl WritePaths {
    /// The row of `track`'s `stage`.
    pub(crate) fn stage(&self, track: TrackId, stage: StageKind) -> Option<&StageRow> {
        self.stages.iter().find(|r| r.track == track && r.stage == stage)
    }

    /// The row of path `id`.
    pub(crate) fn path(&self, id: PathId) -> Option<&PathRow> {
        self.paths.binary_search_by_key(&id, |p| p.id).ok().and_then(|i| self.paths.get(i))
    }
}

/// Path and edge identities across plans: the previous table's only (design a.3: at most two
/// plans' worth while a table is made). Control thread.
#[derive(Default)]
pub(crate) struct PathInterner {
    paths: HashMap<PathContent, PathId>,
    edges: HashMap<(TrackId, u16), (Route, bool, u64)>,
    next: u64,
}

impl PathInterner {
    /// Entries kept (the last table's paths).
    pub(crate) fn len(&self) -> usize {
        self.paths.len()
    }

    fn fresh(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
}

/// What a track's edge leads to, as the render executes it.
enum Dest {
    Terminal(Target),
    Bus(BusId),
    Nowhere,
}

/// The routing of a session as the render executes it, per track index.
struct Graph<'a> {
    s: &'a Session,
    /// Each track's render row (`None`: not rendered).
    row: Vec<Option<usize>>,
    /// The render rows in order.
    rows: &'a [usize],
    /// Whether a hardware output name resolves to a sink (the resolved name).
    sink: &'a dyn Fn(&str) -> Option<String>,
    /// Per track: a post-fader and a pre-fader key is taken from it; per bus: a key is taken.
    key_strip: Vec<(bool, bool)>,
    key_bus: Vec<BusId>,
    masters: Vec<TrackId>,
}

/// Per track: terminal paths (saturating), longest and shortest in hops, key reach.
#[derive(Clone, Copy, Default)]
struct Reach {
    paths: usize,
    longest: usize,
    shortest: usize,
    key: bool,
}

impl<'a> Graph<'a> {
    fn new(s: &'a Session, rows: &'a [usize], sink: &'a dyn Fn(&str) -> Option<String>, keys: &[KeySpec]) -> Graph<'a> {
        let mut row = vec![None; s.tracks.len()];
        for (r, &i) in rows.iter().enumerate() {
            if let Some(x) = row.get_mut(i) {
                *x = Some(r);
            }
        }
        let mut key_strip = vec![(false, false); s.tracks.len()];
        let mut key_bus = Vec::new();
        for k in keys {
            // A key whose insert is bypassed is no consumer (design Q4).
            let bypassed = s.track(k.id).and_then(|t| t.mixer.inserts.get(usize::from(k.slot))).and_then(Option::as_ref).is_some_and(|i| i.bypass);
            if bypassed {
                continue;
            }
            match k.from {
                KeyEnd::Strip(r) => {
                    if let Some(x) = rows.get(usize::from(r)).and_then(|&i| key_strip.get_mut(i)) {
                        if k.pre { x.1 = true } else { x.0 = true }
                    }
                }
                KeyEnd::Bus(b) => key_bus.push(b),
            }
        }
        let masters = s.tracks.iter().filter(|t| t.kind == TrackKind::Master && !t.inactive).map(|t| t.id).collect();
        Graph { s, row, rows, sink, key_strip, key_bus, masters }
    }

    /// Track `i`'s edges: (edge index, pre-fader, route).
    fn edges(&self, i: usize) -> impl Iterator<Item = (u16, bool, &'a Route)> + 'a {
        let t = self.s.tracks.get(i);
        let out = t.map(|t| (0u16, false, &t.mixer.output));
        let sends = t
            .into_iter()
            .flat_map(|t| t.mixer.sends.iter().enumerate())
            .filter_map(|(k, x)| x.as_ref().map(|x| (u16::try_from(k + 1).unwrap_or(u16::MAX), x.pre_fader, &x.target)));
        out.into_iter().chain(sends)
    }

    /// Where track `i`'s edge to `r` leads. An edge into a bus some reader of which renders no
    /// later than `i` is the render's dropped feedback edge.
    fn dest(&self, i: usize, r: &Route) -> Dest {
        let Some(at) = self.row.get(i).copied().flatten() else { return Dest::Nowhere };
        match r {
            Route::Main => Dest::Terminal(Target::Main),
            Route::Hardware(name) => (self.sink)(name).map_or(Dest::Nowhere, |n| Dest::Terminal(Target::Sink(n))),
            Route::Bus(b) => {
                let first = self
                    .s
                    .tracks
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| is_aux(t) && t.mixer.input == Route::Bus(*b))
                    .filter_map(|(j, _)| self.row.get(j).copied().flatten())
                    .min();
                if first.is_some_and(|f| f <= at) { Dest::Nowhere } else { Dest::Bus(*b) }
            }
            Route::None => Dest::Nowhere,
        }
    }

    /// The readers a bus's material continues at, in render order.
    fn readers(&self, b: BusId) -> impl Iterator<Item = usize> + '_ {
        self.rows.iter().copied().filter(move |&j| {
            self.s.tracks.get(j).is_some_and(|t| is_aux(t) && !t.inactive && t.audio_from.is_none() && t.mixer.input == Route::Bus(b))
        })
    }

    /// One reverse pass over the render order: every track's [`Reach`].
    fn reach(&self) -> Vec<Reach> {
        let mut dp = vec![Reach::default(); self.s.tracks.len()];
        for &i in self.rows.iter().rev() {
            let mut x = Reach { key: self.key_strip.get(i).is_some_and(|k| k.0 || k.1), shortest: usize::MAX, ..Reach::default() };
            for (_, _, r) in self.edges(i) {
                let e = self.through(i, r, &dp);
                x.paths = (x.paths + e.paths).min(PATH_ENUM + 1);
                if e.paths > 0 {
                    x.longest = x.longest.max(e.longest);
                    x.shortest = x.shortest.min(e.shortest);
                }
                x.key |= e.key;
            }
            if let Some(d) = dp.get_mut(i) {
                *d = x;
            }
        }
        dp
    }

    /// What one edge of `i` reaches, from the readers' [`Reach`] already computed.
    fn through(&self, i: usize, r: &Route, dp: &[Reach]) -> Reach {
        match self.dest(i, r) {
            Dest::Terminal(_) => Reach { paths: 1, longest: 1, shortest: 1, key: false },
            Dest::Nowhere => Reach::default(),
            Dest::Bus(b) => {
                let mut x = Reach { key: self.key_bus.contains(&b), shortest: usize::MAX, ..Reach::default() };
                for j in self.readers(b) {
                    let d = dp.get(j).copied().unwrap_or_default();
                    x.paths = (x.paths + d.paths).min(PATH_ENUM + 1);
                    if d.paths > 0 {
                        x.longest = x.longest.max(d.longest.saturating_add(1)).min(DEPTH + 1);
                        x.shortest = x.shortest.min(d.shortest.saturating_add(1));
                    }
                    x.key |= d.key;
                }
                x
            }
        }
    }

    /// The first hops of `i`'s `stage`: the output and post-fader sends, and for the gate stage
    /// the pre-fader sends too.
    fn first(&self, i: usize, stage: StageKind) -> impl Iterator<Item = (u16, bool, &'a Route)> + 'a {
        self.edges(i).filter(move |(_, pre, _)| !*pre || stage == StageKind::Gate)
    }
}

/// The table's bytes for `s` at most, with checked arithmetic and without allocating (it is
/// charged to `PlanLimits::prepared_bytes` before anything of a plan is allocated): every track a
/// fader and a gate stage of [`PATH_ENUM`] paths (each path at most one hop per bus plus one, and
/// at most [`DEPTH`], its content held twice: the table and the interner) with storage of every
/// track; a Master or VCA one stage and one path. Inactive tracks are counted too, so the charge
/// never depends on what is live.
pub(crate) fn bytes(s: &Session) -> Option<usize> {
    // A taken output's bus is never a hop (its reader is no continuing reader), so the charge does
    // not depend on which taken outputs are parked.
    let buses = s.busses.iter().filter(|b| !transit_model::audio_from::is_output_bus(b.id)).count();
    let hops = buses.checked_add(1)?.min(DEPTH);
    let content = size_of::<PathContent>().checked_add(hops.checked_mul(size_of::<Hop>())?)?;
    let path = size_of::<PathRow>()
        .checked_add(size_of::<(PathContent, PathId)>())?
        .checked_add(content.checked_mul(2)?)?
        .checked_add(SEND_HOPS.checked_mul(size_of::<EdgeId>())?)?
        .checked_add(size_of::<PathId>())?;
    let storage = s.tracks.len().checked_mul(size_of::<TrackId>() + size_of::<(u16, u16)>() + size_of::<u32>())?;
    let stage = size_of::<StageRow>().checked_add(storage)?;
    let strip = stage.checked_add(PATH_ENUM.checked_mul(path)?)?.checked_mul(2)?;
    s.tracks.iter().try_fold(0usize, |total, t| match t.kind {
        TrackKind::Master | TrackKind::Vca => total.checked_add(stage)?.checked_add(path),
        _ => total.checked_add(strip),
    })
}

/// Makes a plan's table (control thread, allocates): `rows` the render order, `sink` resolving a
/// hardware output name, `keys` the plan's keyed inserts; identities from `interner`, which then
/// keeps this table's.
pub(crate) fn build(s: &Session, rows: &[usize], sink: &dyn Fn(&str) -> Option<String>, keys: &[KeySpec], interner: &mut PathInterner) -> WritePaths {
    let g = Graph::new(s, rows, sink, keys);
    let dp = g.reach();
    let mut ids: HashMap<PathContent, PathId> = HashMap::new();
    let mut edges: HashMap<(TrackId, u16), (Route, bool, u64)> = HashMap::new();
    let mut paths: Vec<PathRow> = Vec::new();
    let mut stages = Vec::new();
    let mut visits = 0usize;
    let mut fader_of = HashMap::new();
    for &i in rows {
        let Some(t) = s.tracks.get(i).filter(|t| live(t)) else { continue };
        for stage in [StageKind::Fader, StageKind::Gate] {
            let reach: Vec<Reach> = g.first(i, stage).map(|(_, _, r)| g.through(i, r, &dp)).collect();
            let count = reach.iter().map(|x| x.paths).sum::<usize>();
            let longest = reach.iter().filter(|x| x.paths > 0).map(|x| x.longest).max().unwrap_or(0);
            let own_key = g.key_strip.get(i).is_some_and(|k| k.0);
            let keyed = own_key || g.first(i, stage).any(|(_, _, r)| matches!(g.dest(i, r), Dest::Bus(_)) && g.through(i, r, &dp).key);
            let overflow = count > PATH_ENUM || longest > DEPTH;
            let mut mine = Vec::new();
            if !overflow {
                let mut walk = Walk { g: &g, dp: &dp, hops: Vec::new(), out: Vec::new(), visits: 0 };
                for (edge, pre, r) in g.first(i, stage) {
                    walk.hop(i, edge, pre, r);
                }
                visits += walk.visits;
                for content in walk.out {
                    let id = intern(&content, &mut ids, interner);
                    if !paths.iter().any(|p| p.id == id) {
                        let sends: Box<[EdgeId]> = content.hops.iter().filter(|h| h.edge > 0).map(|h| edge_id(s, h, &mut edges, interner)).collect();
                        paths.push(PathRow { id, unsupported: sends.len() > SEND_HOPS, sends, content });
                    }
                    mine.push(id);
                }
                mine.sort_unstable();
                mine.dedup();
            }
            let class = if count > 0 {
                Class::Applicable
            } else if keyed {
                Class::KeyOnly
            } else {
                Class::NoConsequence
            };
            let (storage, links) = storage(&g, i, stage);
            if stage == StageKind::Fader {
                fader_of.insert(t.id, stages.len());
            }
            stages.push(StageRow { track: t.id, stage, class, keyed, overflow, paths: mine.into(), members: Box::new([]), storage, links });
        }
    }
    // Masters: one path each, Main after the masters that follow it. VCAs: their live members (none
    // while the VCA is inactive: it controls nothing).
    for (n, m) in g.masters.iter().enumerate() {
        let content = PathContent { hops: Vec::new(), masters: g.masters.get(n..).map(<[TrackId]>::to_vec).unwrap_or_default() };
        let id = intern(&content, &mut ids, interner);
        if !paths.iter().any(|p| p.id == id) {
            paths.push(PathRow { id, content, sends: Box::new([]), unsupported: false });
        }
        stages.push(StageRow {
            track: *m,
            stage: StageKind::Master,
            class: Class::Applicable,
            keyed: false,
            overflow: false,
            paths: Box::new([id]),
            members: Box::new([]),
            storage: Box::new([*m]),
            links: Box::new([]),
        });
    }
    for v in s.tracks.iter().filter(|t| t.kind == TrackKind::Vca) {
        let members: Vec<u32> = s
            .tracks
            .iter()
            .filter(|t| !v.inactive && !t.inactive && t.mixer.vca == Some(v.id.0))
            .filter_map(|t| fader_of.get(&t.id).and_then(|&k| u32::try_from(k).ok()))
            .collect();
        let of = |c: Class| members.iter().any(|&k| stages.get(k as usize).is_some_and(|r: &StageRow| r.class == c));
        let class = if of(Class::Applicable) {
            Class::Applicable
        } else if of(Class::KeyOnly) {
            Class::KeyOnly
        } else {
            Class::NoConsequence
        };
        let keyed = members.iter().any(|&k| stages.get(k as usize).is_some_and(|r| r.keyed));
        let overflow = members.iter().any(|&k| stages.get(k as usize).is_some_and(|r| r.overflow));
        stages.push(StageRow {
            track: v.id,
            stage: StageKind::Vca,
            class,
            keyed,
            overflow,
            paths: Box::new([]),
            members: members.into(),
            storage: Box::new([v.id]),
            links: Box::new([]),
        });
    }
    paths.sort_unstable_by_key(|p| p.id);
    interner.paths = ids;
    interner.edges = edges;
    WritePaths { stages: stages.into(), paths: paths.into(), visits }
}

/// The id of `content`: this table's, else the previous table's, else a new one.
fn intern(content: &PathContent, ids: &mut HashMap<PathContent, PathId>, interner: &mut PathInterner) -> PathId {
    if let Some(id) = ids.get(content) {
        return *id;
    }
    let id = match interner.paths.get(content) {
        Some(id) => *id,
        None => PathId(interner.fresh()),
    };
    ids.insert(content.clone(), id);
    id
}

/// A send hop's identity: the previous table's generation while its target and pre/post setting
/// are unchanged.
fn edge_id(s: &Session, h: &Hop, edges: &mut HashMap<(TrackId, u16), (Route, bool, u64)>, interner: &mut PathInterner) -> EdgeId {
    let route = s
        .track(h.track)
        .and_then(|t| t.mixer.sends.get(usize::from(h.edge) - 1))
        .and_then(Option::as_ref)
        .map(|x| x.target.clone())
        .unwrap_or_default();
    let key = (h.track, h.edge);
    let generation = match (edges.get(&key), interner.edges.get(&key)) {
        (Some(e), _) => e.2,
        (None, Some(e)) if e.0 == route && e.1 == h.pre => e.2,
        _ => interner.fresh(),
    };
    edges.insert(key, (route, h.pre, generation));
    EdgeId { track: h.track, edge: h.edge, generation }
}

/// The depth-first enumeration of a stage's paths: it descends only into readers with terminal
/// paths, so every hop it visits is a hop of a path it emits.
struct Walk<'g, 'a> {
    g: &'g Graph<'a>,
    dp: &'g [Reach],
    hops: Vec<Hop>,
    out: Vec<PathContent>,
    visits: usize,
}

impl Walk<'_, '_> {
    fn hop(&mut self, i: usize, edge: u16, pre: bool, r: &Route) {
        let Some(track) = self.g.s.tracks.get(i).map(|t| t.id) else { return };
        let to = match self.g.dest(i, r) {
            Dest::Nowhere => return,
            Dest::Bus(b) => {
                if self.g.through(i, r, self.dp).paths == 0 {
                    return;
                }
                Target::Bus(b)
            }
            Dest::Terminal(t) => t,
        };
        self.visits += 1;
        self.hops.push(Hop { track, edge, pre, to: to.clone() });
        match to {
            Target::Main => self.out.push(PathContent { hops: self.hops.clone(), masters: self.g.masters.clone() }),
            Target::Sink(_) => self.out.push(PathContent { hops: self.hops.clone(), masters: Vec::new() }),
            Target::Bus(b) => {
                let readers: Vec<usize> = self.g.readers(b).filter(|&j| self.dp.get(j).is_some_and(|d| d.paths > 0)).collect();
                for j in readers {
                    let edges: Vec<(u16, bool, &Route)> = self.g.edges(j).collect();
                    for (e, p, r) in edges {
                        self.hop(j, e, p, r);
                    }
                }
            }
        }
        self.hops.pop();
    }
}

/// A stage's storage: every node reachable from its strip through any of its first hops and then
/// any edge, whether or not it reaches a terminal, and the links between them.
fn storage(g: &Graph<'_>, i: usize, stage: StageKind) -> (Box<[TrackId]>, Box<[(u16, u16)]>) {
    let mut nodes = vec![i];
    let mut links = Vec::new();
    let mut k = 0;
    while let Some(&n) = nodes.get(k) {
        let edges: Vec<(u16, bool, &Route)> = if k == 0 { g.first(n, stage).collect() } else { g.edges(n).collect() };
        for (_, _, r) in edges {
            let Dest::Bus(b) = g.dest(n, r) else { continue };
            for j in g.readers(b) {
                let at = match nodes.iter().position(|&x| x == j) {
                    Some(p) => p,
                    None => {
                        nodes.push(j);
                        nodes.len() - 1
                    }
                };
                let link = (u16::try_from(k).unwrap_or(u16::MAX), u16::try_from(at).unwrap_or(u16::MAX));
                if !links.contains(&link) {
                    links.push(link);
                }
            }
        }
        k += 1;
    }
    let ids = nodes.iter().filter_map(|&n| g.s.tracks.get(n).map(|t| t.id)).collect();
    (ids, links.into())
}

#[cfg(test)]
#[path = "write_paths_tests.rs"]
mod tests;
