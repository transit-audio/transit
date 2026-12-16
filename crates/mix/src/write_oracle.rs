//! The independent reference for confirmed writes across every path (#614, design section j.1).
//!
//! A brute-force model of the routing that executes, sample by sample, what the render does, and
//! moves TAGS instead of audio: each render sample of the writing stage carries the tag of the
//! application in force there (its render ordinal `r`), and every node passes tags exactly as it
//! passes samples: its insert's latency (counted in samples the node executed, so a frozen node
//! keeps what it holds), its post-fader and pre-fader lines read by each edge at the edge's delay
//! (a crossfade reads both taps and carries both tags, its final sample included), each send's own
//! factor (level times send gate; the strip factor is kept apart), the buses, the master chain and
//! the terminals. From the terminals and the presentation (the final frontier, the discarded
//! intervals, a Stop) it derives, per application: whether it was truly heard, whether it had any
//! consequence (a terminal sample, presented or not, or a key input), whether it was still stored
//! when a Stop cleared the lines, and, as two separate pieces of evidence (the judging round's
//! ruling on the oracle's uncertainty scope, rule (c)): legitimate movement (a scheduled change on
//! the stage's structural storage while the application was resident, or on an occurrence's own
//! route while it was in flight and not yet presented by the frontier in effect then) and a
//! surviving positive confirmation (a presented occurrence whose route never changed while it was
//! in flight), which an `unsettled` omission can never override. Capacity failures are never inferred
//! here: an implementation reports them, each with its kind and range, beside its own loss
//! counters, and [`check`] accepts an `unconfirmed` omission only where an event the
//! implementation counted covers the application.
//!
//! Independence: this module and its tests share no code with the implementation under test. It
//! uses nothing of `write_confirm`, `write_settle`, `write_stamp` or the path table (`write_paths`):
//! paths, delays after a stage, occurrence records, verdicts and horizons are never computed here.
//! It keeps `r` (the application) and `k = r - Δ(r)` (the source ordinal, where its point goes)
//! apart, from the scenario's own offset schedule.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

/// The render's crossfade length, the oracle's own figure (a test pins it to the render's).
pub const XFADE: i64 = 256;

/// Where an edge delivers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum To {
    /// A bus, read by every node whose input is it (each later in render order).
    Bus(usize),
    /// The main mix, presented after the master chain.
    Main,
    /// A same-stream hardware output or a live cue (presented at its own render ordinal).
    Sink(usize),
    /// A sidechain key input: a consequence, never presented.
    Key,
}

/// The writing stage: the fader (Volume, Trim) or its gate (Mute, which a pre-fader send's strip
/// factor also carries at the render sample it acts).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Fader,
    Gate,
}

/// A piecewise-constant schedule over render ordinals: `(from, value)`, sorted by `from`; the first
/// value also holds before its `from`.
pub type Sched = Vec<(i64, i64)>;

fn value(s: &Sched, n: i64) -> i64 {
    s.iter().rev().find(|x| x.0 <= n).or(s.first()).map_or(0, |x| x.1)
}

fn within(spans: &[(i64, i64)], n: i64) -> bool {
    spans.iter().any(|&(a, b)| a <= n && n < b)
}

/// One edge of a node: its output (not a send) or a send.
#[derive(Clone, Debug)]
pub struct Edge {
    pub to: To,
    pub send: bool,
    /// Reads the pre-fader line.
    pub pre: bool,
    /// The delay the edge's tap is asked for; at each change it crossfades from the old delay over
    /// [`XFADE`] samples, starting at the first block start (the scenario's `block`) at which any
    /// crossfade in progress has ended. A longer delay waits until the line holds the history it
    /// needs (since it last went live), so a tap never reads silence the line never held; a
    /// shorter one starts at once.
    pub delay: Sched,
    /// Render ordinals `[a, b)` where the send's own factor is exactly 0.
    pub closed: Vec<(i64, i64)>,
    /// Render ordinals `[a, b)` where the edge exists (an adoption adds or removes it); empty:
    /// always.
    pub exists: Vec<(i64, i64)>,
}

impl Edge {
    pub fn out(to: To, delay: i64) -> Edge {
        Edge { to, send: false, pre: false, delay: vec![(0, delay)], closed: Vec::new(), exists: Vec::new() }
    }

    pub fn send(to: To, delay: i64, pre: bool) -> Edge {
        Edge { to, send: true, pre, delay: vec![(0, delay)], closed: Vec::new(), exists: Vec::new() }
    }

    fn live(&self, n: i64) -> bool {
        self.exists.is_empty() || within(&self.exists, n)
    }
}

/// A strip in render order.
#[derive(Clone, Debug)]
pub struct Node {
    /// The bus it reads.
    pub input: Option<usize>,
    /// Its inserts' latency, in samples the node executes.
    pub latency: Sched,
    pub edges: Vec<Edge>,
    /// Render ordinals `[a, b)` where the node is skipped (recovery, the pool, the tail rule): it
    /// executes nothing, its contents stay where they are, its edges deliver nothing.
    pub frozen: Vec<(i64, i64)>,
    /// Each line's capacity (the longest delay a tap may read).
    pub cap: i64,
}

impl Node {
    pub fn new(input: Option<usize>, latency: i64, edges: Vec<Edge>) -> Node {
        Node { input, latency: vec![(0, latency)], edges, frozen: Vec::new(), cap: 2_048 }
    }
}

/// The render's block starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocks {
    /// A block starts at every multiple of the period.
    Every(i64),
    /// A block starts at each listed render ordinal (sorted); 0 is always a start.
    At(Vec<i64>),
}

impl Blocks {
    /// A block starts at render ordinal `n`.
    pub fn starts(&self, n: i64) -> bool {
        match self {
            Blocks::Every(b) => n % b == 0,
            Blocks::At(v) => n == 0 || v.binary_search(&n).is_ok(),
        }
    }

    /// The start of the block holding render ordinal `n`.
    pub fn start_of(&self, n: i64) -> i64 {
        match self {
            Blocks::Every(b) => n - n.rem_euclid(*b),
            Blocks::At(v) => v.iter().rev().find(|&&a| a <= n).copied().unwrap_or(0),
        }
    }
}

/// A scenario: the routing as executed, the writing stage and the presentation.
#[derive(Clone, Debug)]
pub struct Scenario {
    pub nodes: Vec<Node>,
    pub writer: usize,
    pub stage: Stage,
    /// The writing stage's offset `Δ` per render ordinal.
    pub delta: Sched,
    /// The master chain's latency on Main.
    pub master: i64,
    /// Applications `0..len` are tagged (the lane is written there).
    pub len: i64,
    /// Render ordinals executed (at least `len`; a Stop ends the render at `len`).
    pub end: i64,
    /// Output ordinals below it were given to the device.
    pub frontier: i64,
    /// Output ordinals `[a, b)` the converter discarded (Locates, re-anchors).
    pub discards: Vec<(i64, i64)>,
    /// The play ended with a Stop at `end`: every line and latent buffer is cleared and everything
    /// at or past the frontier is discarded.
    pub stop: bool,
    /// The render's block starts: a tap starts a crossfade, and a line's liveness is decided, only
    /// at a block's start, as the render steps them once per block. The engine's blocks are not a
    /// constant period (callback sizes under a converter, Locates, piece splits), so a schedule of
    /// starts is accepted as well as a period ([`Blocks::Every`]`(1)`: at any sample).
    pub blocks: Blocks,
    /// The presentation frontier in effect when the block at each render ordinal was rendered
    /// (the Player advances it between the blocks of one callback, as it consumes frames:
    /// `fill_inner` and `consumed`). Empty: each block's own start, which is what a Player at equal
    /// rates presents before it renders the next block; a converter's reach makes it lag. Never
    /// above `frontier`.
    pub presenting: Sched,
    /// The capacity-pressure variant (design j.2): the implementation runs with its tables shrunk,
    /// so capacity events may happen. At the default capacities none is permitted (review of #614
    /// paths, step 4.0: the oracle cannot know whether a table really filled, so a capacity event
    /// at default sizes is a violation of its own and excuses nothing).
    pub shrunk: bool,
}

impl Scenario {
    /// One writing node rendering `len` applications, presented through `frontier`, no discard.
    pub fn new(nodes: Vec<Node>, len: i64, frontier: i64) -> Scenario {
        Scenario {
            nodes,
            writer: 0,
            stage: Stage::Fader,
            delta: vec![(0, 0)],
            master: 0,
            len,
            end: len.max(frontier),
            frontier,
            discards: Vec::new(),
            stop: false,
            blocks: Blocks::Every(1),
            presenting: Vec::new(),
            shrunk: false,
        }
    }

    /// The output ordinal `q` was presented.
    pub fn presented(&self, q: i64) -> bool {
        q < self.frontier && !within(&self.discards, q)
    }

    /// The frontier in effect when the block holding render ordinal `n` was rendered.
    pub fn frontier_at(&self, n: i64) -> i64 {
        if self.presenting.is_empty() { self.blocks.start_of(n) } else { value(&self.presenting, n) }.min(self.frontier)
    }

    /// The exclusive end of the render block holding `c1 - 1`: the first block start at or after
    /// `c1` on the actual schedule (`c1` itself when it is one, or open). F1 (the judging round on
    /// block-granular uncertainty, codex-judge-614-f1-f2.md): steadiness is decided per block, so
    /// an executed unsteady term covers the whole of its last affected block.
    fn through_block(&self, c1: i64) -> i64 {
        if c1 == i64::MAX || self.blocks.starts(c1) {
            return c1;
        }
        match &self.blocks {
            Blocks::Every(b) => c1 - c1.rem_euclid(*b) + b,
            Blocks::At(v) => v.iter().copied().find(|&a| a >= c1).unwrap_or(self.end).max(c1),
        }
    }

    /// Every scheduled change: the node whose storage or reads it changes, the edge when it is one
    /// edge's (`None`: the node's, every route through it), and the `[from, to)` render ordinals in
    /// which a read changes (a crossfade spans its samples, a freeze its skipped samples and the
    /// one it resumes at; a latency change and an adoption adding or removing an edge are one
    /// sample). The executed node terms (a freeze, a latency change) are unsteady through the end
    /// of their last affected block ([`Scenario::through_block`], F1); an edge's nominal delay
    /// change and an adoption marker are not rounded (F1: a settled newborn path, an idle line
    /// that restarts at its delay without a crossfade, is steady).
    fn changes(&self) -> Vec<(usize, Option<usize>, i64, i64)> {
        let mut v = Vec::new();
        for (j, n) in self.nodes.iter().enumerate() {
            v.extend(n.latency.iter().skip(1).map(|x| (j, None, x.0, self.through_block(x.0 + 1))));
            // A skipped node is unsteady for every sample it is skipped, and at the sample it
            // resumes (design h.1), through the end of the block it resumes in (revision 5).
            v.extend(n.frozen.iter().map(|&(a, b)| (j, None, a, self.through_block(b.saturating_add(1)))));
            for (ei, e) in n.edges.iter().enumerate() {
                v.extend(e.delay.iter().skip(1).map(|x| (j, Some(ei), x.0, x.0 + XFADE)));
                for &(a, b) in &e.exists {
                    v.push((j, Some(ei), a, a.saturating_add(1)));
                    v.push((j, Some(ei), b, b.saturating_add(1)));
                }
            }
        }
        v
    }

    /// The stage's structural storage set: every node reachable from the writer over any edge into
    /// a bus (closed or open, existing now or only later), the writer included. Read from the
    /// scenario's routing alone, never from a horizon.
    fn storage(&self) -> Vec<bool> {
        let mut set = vec![false; self.nodes.len()];
        set[self.writer] = true;
        loop {
            let mut grew = false;
            for j in 0..self.nodes.len() {
                if !set[j] {
                    continue;
                }
                for e in &self.nodes[j].edges {
                    let To::Bus(b) = e.to else { continue };
                    for (k, n) in self.nodes.iter().enumerate() {
                        if n.input == Some(b) && !set[k] {
                            set[k] = true;
                            grew = true;
                        }
                    }
                }
            }
            if !grew {
                return set;
            }
        }
    }

    /// The element bit of each node's edges (node `j` itself is bit `j`).
    fn element_bits(&self) -> Vec<Vec<u64>> {
        let mut next = self.nodes.len();
        let bits = self
            .nodes
            .iter()
            .map(|n| {
                n.edges
                    .iter()
                    .map(|_| {
                        next += 1;
                        1u64 << (next - 1)
                    })
                    .collect()
            })
            .collect();
        assert!(next < 63, "the oracle's route masks hold 62 nodes and edges");
        bits
    }
}

/// What the model found for one application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub r: i64,
    /// Where its point goes: `r - Δ(r)`.
    pub k: i64,
    /// Every terminal sample that carried it: (terminal, output ordinal).
    pub reached: Vec<(To, i64)>,
    /// Every terminal sample of a Main or sink terminal that carried it, with the route it took
    /// there: (terminal, output ordinal, the route's nodes and edges as a mask of element bits:
    /// bit `j` for node `j`, then one bit per edge).
    pub occurrences: Vec<(To, i64, u64)>,
    /// Some presented terminal sample carried it.
    pub heard: bool,
    /// It reached a key input.
    pub keyed: bool,
    /// It was in a line or a latent buffer when a Stop cleared them.
    pub stored: bool,
    /// The last render ordinal at which some storage reachable from the stage could still hold it,
    /// counted structurally: what a send closed by its own factor would have stored is counted as
    /// if it were open (the design's storage set includes closed routes, e, h.2).
    pub resident: i64,
    /// Movement on the stage's storage (design e and h.2, the resident uncertainty range; h.3, an
    /// added path): a scheduled change on a node of the stage's structural storage set (every node
    /// reachable from the writer over any edge, closed or not, existing now or later) fell inside
    /// `[r, resident]`. Evidence for negative decisions only.
    pub moved: bool,
    /// Some occurrence's own route changed while it was in flight (design h.2, the path's stretch,
    /// frontier-aware): a change on a node or edge of its route ended after `r` and began while
    /// the occurrence was not yet presented by the frontier in effect at the change; or its tag was
    /// dropped at the input of a skipped node (that route was not steady at its block, a.6).
    pub stretched: bool,
    /// Legitimate uncertainty (`moved` or `stretched`): an `unsettled` omission may cite it, unless
    /// a positive proof survives ([`App::confirmed`]).
    pub uncertain: bool,
    /// A surviving positive proof (design b.1 step 3): some presented occurrence none of whose
    /// route's nodes and edges changed while it was in flight. Such an application must be
    /// written, whatever moved elsewhere on the stage (the judging round's ruling (c): resident
    /// uncertainty protects negative decisions only).
    pub confirmed: bool,
}

impl App {
    /// Any terminal sample (presented or not) or key input carried it.
    pub fn consequence(&self) -> bool {
        self.keyed || !self.reached.is_empty()
    }
}

/// A tag: the application and the route it took (element bits; [`SHADOW`] marks a tag a closed
/// send did not carry, kept only to count the storage it would occupy).
type Tags = Vec<(i64, u64)>;

/// A tag no send carried (its route passed a send closed by its own factor): storage only.
const SHADOW: u64 = 1 << 63;

fn join(dst: &mut Tags, src: &[(i64, u64)]) {
    for &t in src {
        if let Err(i) = dst.binary_search(&t) {
            dst.insert(i, t);
        }
    }
}

/// An edge tap's state: the delay it reads and the crossfade in progress, which started at its
/// node's executed sample `start` (the render counts a crossfade in the blocks its tap steps, so a
/// skipped node's crossfade stops and resumes); `moving` indexes its entry in the executed
/// crossfades until it ends.
#[derive(Clone, Copy)]
struct Tap {
    eff: i64,
    from: i64,
    start: i64,
    moving: Option<usize>,
}

/// Runs the scenario: one [`App`] per application `0..len`.
pub fn run(s: &Scenario) -> Vec<App> {
    let nn = s.nodes.len();
    let nb = s.nodes.iter().flat_map(|n| n.edges.iter()).filter_map(|e| if let To::Bus(b) = e.to { Some(b + 1) } else { None }).max().unwrap_or(0);
    let ebit = s.element_bits();
    let mut apps: Vec<App> = (0..s.len)
        .map(|r| App {
            r,
            k: r - value(&s.delta, r),
            reached: Vec::new(),
            occurrences: Vec::new(),
            heard: false,
            keyed: false,
            stored: false,
            resident: r,
            moved: false,
            stretched: false,
            uncertain: false,
            confirmed: false,
        })
        .collect();
    // Per node: executed samples so far, the insert's input history, the post and pre lines'
    // history (each in executed order), and each edge's tap.
    let mut execs = vec![0i64; nn];
    let mut exec_at: Vec<Vec<i64>> = vec![Vec::with_capacity(s.end as usize + 1); nn];
    let mut ins: Vec<Vec<Tags>> = vec![Vec::new(); nn];
    let mut post: Vec<Vec<Tags>> = vec![Vec::new(); nn];
    let mut pre: Vec<Vec<Tags>> = vec![Vec::new(); nn];
    let mut taps: Vec<Vec<Option<Tap>>> = s.nodes.iter().map(|n| vec![None; n.edges.len()]).collect();
    // Per node, the post-fader and the pre-fader line: the history index it has been live since.
    let mut live: Vec<[Option<i64>; 2]> = vec![[None, None]; nn];
    // Entries into storage: (tag, node, executed count at entry, samples it holds, carried by
    // every send on its way: not a shadow).
    let mut entries: Vec<(i64, usize, i64, i64, bool)> = Vec::new();
    let mut buses: Vec<Vec<Tags>> = vec![vec![Vec::new(); s.end as usize + 1]; nb];
    // Crossfades as executed: the node and edge, and `[from, to)` render ordinals from the
    // scheduled change to the end of its crossfade (a wait for history included).
    let mut moved: Vec<(usize, Option<usize>, i64, i64)> = Vec::new();
    let mut asked: Vec<Vec<Option<i64>>> = s.nodes.iter().map(|n| vec![None; n.edges.len()]).collect();
    // Applications dropped at a skipped node's input.
    let mut dropped = vec![false; s.len as usize];
    for n in 0..s.end {
        for (j, node) in s.nodes.iter().enumerate() {
            exec_at[j].push(execs[j]);
            if within(&node.frozen, n) {
                // A skipped node's routes are not steady (design a.6, participation): what reached
                // its input here is dropped, and its occurrence on those routes is uncertain.
                for &(t, m) in node.input.and_then(|b| buses.get(b)).map_or(&[][..], |b| &b[n as usize]) {
                    if m & SHADOW == 0
                        && let Some(d) = dropped.get_mut(t as usize)
                    {
                        *d = true;
                    }
                }
                continue;
            }
            execs[j] += 1;
            // This sample's index among the samples the node executed.
            let x = execs[j] - 1;
            let input: Tags =
                node.input.and_then(|b| buses.get(b)).map(|b| b[n as usize].iter().map(|&(t, m)| (t, m | 1 << j)).collect()).unwrap_or_default();
            let tagged = j == s.writer && n < s.len;
            let lat = value(&node.latency, n);
            if lat > 0 {
                for &(t, m) in &input {
                    entries.push((t, j, execs[j], lat, m & SHADOW == 0));
                }
            }
            ins[j].push(input);
            let i = ins[j].len() as i64 - 1;
            let mut out: Tags = if i - lat >= 0 { ins[j][(i - lat) as usize].clone() } else { Vec::new() };
            let pre_tags = out.clone();
            if tagged {
                join(&mut out, &[(n, 1 << j)]);
            }
            post[j].push(out);
            pre[j].push(pre_tags);
            // A line is written while an edge asks it for a delay or a tap still holds one, decided
            // at a block's start (the render decides it once per block, before its taps step: a
            // crossfade that ends inside a block keeps its line live to the next block's start); an
            // idle line is zeroed before its next write, and its taps start at their delay from
            // silence.
            for line in [false, true] {
                let want = if s.blocks.starts(n) {
                    node.edges.iter().enumerate().any(|(ei, e)| {
                        e.pre == line
                            && e.live(n)
                            && (value(&e.delay, n) > 0 || taps[j][ei].is_some_and(|t| t.eff > 0 || (x - t.start < XFADE && t.from > 0)))
                    })
                } else {
                    live[j][usize::from(line)].is_some()
                };
                let at = &mut live[j][usize::from(line)];
                match (want, *at) {
                    (true, None) => {
                        *at = Some(if line { pre[j].len() } else { post[j].len() } as i64 - 1);
                        for (ei, e) in node.edges.iter().enumerate() {
                            if e.pre == line {
                                taps[j][ei] = None;
                            }
                        }
                    }
                    (false, _) => *at = None,
                    (true, Some(_)) => {}
                }
                if want {
                    for &(t, m) in if line { &pre[j][pre[j].len() - 1] } else { &post[j][post[j].len() - 1] } {
                        entries.push((t, j, execs[j], node.cap, m & SHADOW == 0));
                    }
                }
            }
            for (ei, e) in node.edges.iter().enumerate() {
                if !e.live(n) {
                    taps[j][ei] = None;
                    continue;
                }
                let d = value(&e.delay, n);
                let hist = if e.pre { &pre[j] } else { &post[j] };
                let since = live[j][usize::from(e.pre)];
                let tap = taps[j][ei].get_or_insert(Tap { eff: d, from: d, start: x - XFADE, moving: None });
                let since_ask = asked[j][ei].get_or_insert(n);
                if d == tap.eff {
                    *since_ask = n;
                } else if s.blocks.starts(n) && x - tap.start >= XFADE && (d < tap.eff || since.is_some_and(|h| hist.len() as i64 - 1 - d >= h)) {
                    // From the first sample asking for the new delay (F1: the onset is the first
                    // unsteady sample, not the last one that still matched).
                    moved.push((j, Some(ei), since_ask.saturating_add(1), i64::MAX));
                    *tap = Tap { eff: d, from: tap.eff, start: x, moving: Some(moved.len() - 1) };
                }
                if let Some(m) = tap.moving.filter(|_| x - tap.start >= XFADE) {
                    // Through the end of the block the crossfade ends in (F1).
                    moved[m].3 = s.through_block(n);
                    tap.moving = None;
                }
                let read = |d: i64| -> Tags {
                    let at = hist.len() as i64 - 1 - d;
                    let held = d == 0 || since.is_some_and(|x| at >= x);
                    if at >= 0 && held { hist[at as usize].clone() } else { Vec::new() }
                };
                let done = x - tap.start;
                let mut got = Vec::new();
                if done < XFADE {
                    // The crossfade's gain `done / XFADE`: the old tap while below 1, the new one above 0.
                    join(&mut got, &read(tap.from));
                    if done > 0 {
                        join(&mut got, &read(tap.eff));
                    }
                } else {
                    got = read(tap.eff);
                }
                // A send closed by its own factor carries nothing: what it would have carried
                // goes on as a shadow, which only counts the storage it would occupy.
                let closed = e.send && within(&e.closed, n);
                if !closed && tagged && s.stage == Stage::Gate && e.pre && e.send {
                    // The strip factor of a pre-fader send carries the gate's application at `n`.
                    join(&mut got, &[(n, 1 << j)]);
                }
                let mut got: Tags = got.into_iter().map(|(t, m)| (t, m | ebit[j][ei] | if closed { SHADOW } else { 0 })).collect();
                got.sort_unstable();
                got.dedup();
                let mut last = None;
                for &(t, m) in got.iter().filter(|x| x.1 & SHADOW == 0) {
                    let Some(a) = apps.get_mut(t as usize) else { continue };
                    let q = match e.to {
                        To::Bus(_) => continue,
                        To::Main => n + s.master,
                        To::Sink(_) => n,
                        To::Key => {
                            a.keyed = true;
                            continue;
                        }
                    };
                    a.occurrences.push((e.to, q, m));
                    if last != Some(t) {
                        a.reached.push((e.to, q));
                        last = Some(t);
                    }
                }
                if let To::Bus(b) = e.to {
                    join(&mut buses[b][n as usize], &got);
                }
            }
        }
    }
    for (j, list) in exec_at.iter_mut().enumerate() {
        list.push(execs[j]);
    }
    // Storage lifetime: an entry at executed count `c` of node `j` holding `h` samples can still be
    // read until the node has executed `h` more; `until` is the first render ordinal after that.
    for &(t, j, c, h, real) in &entries {
        let Some(a) = apps.get_mut(t as usize) else { continue };
        let until = exec_at[j].iter().position(|&x| x >= c + h).map_or(i64::MAX, |p| p as i64);
        a.resident = a.resident.max(until.saturating_sub(1).min(s.end + h));
        if real && s.stop && until > s.end {
            a.stored = true;
        }
    }
    let mut changes = s.changes();
    changes.extend(moved);
    let storage = s.storage();
    let bit = |j: usize, e: Option<usize>| e.map_or(1 << j, |e| ebit[j][e]);
    for a in &mut apps {
        a.reached.sort_by_key(|x| (x.1, x.0));
        a.heard = a.reached.iter().any(|&(to, q)| to != To::Key && s.presented(q));
        a.moved = changes.iter().any(|&(j, _, c0, c1)| storage[j] && c0 <= a.resident && c1 > a.r);
        let r = a.r;
        let unsure = |q: i64, m: u64| changes.iter().any(|&(j, e, c0, c1)| bit(j, e) & m != 0 && c1 > r && q >= s.frontier_at(c0));
        a.stretched = dropped[r as usize] || a.occurrences.iter().any(|&(_, q, m)| unsure(q, m));
        a.confirmed = a.occurrences.iter().any(|&(_, q, m)| s.presented(q) && !unsure(q, m));
        a.uncertain = a.moved || a.stretched;
    }
    apps
}

/// Why an application was not written, as an implementation reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Omit {
    /// A proven discard: never presented (no count, no notice).
    Unheard,
    /// Announced: the path changed while it could carry the application.
    Unsettled,
    /// Announced: a capacity loss.
    Unconfirmed,
    /// Announced: only a sidechain key carried it (made by the pivot's key-only verdict).
    #[allow(dead_code)]
    KeyOnly,
    /// Today's single-path reason (no route to Main); the design retires it.
    Unrouted,
}

/// What kind of storage limit lost evidence (design j.1: hull widenings, edge-log evictions, arena
/// or evidence recycling, store drops).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capacity {
    Hull,
    EdgeLog,
    Arena,
    Evidence,
    Store,
}

/// A capacity event as the adapter reads it from the implementation's test hook: its kind and the
/// application range `[a, b)` it lost evidence for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: Capacity,
    pub range: (i64, i64),
}

/// What an implementation decided for one scenario, in its release order.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    /// Every application's decision, in release order: written (`None`) or the reason it was not.
    pub decided: Vec<(i64, Option<Omit>)>,
    /// Every lane point written: (application `r`, position).
    pub points: Vec<(i64, i64)>,
    /// Every run boundary published: (Start or End, application `r`); `true` is a Start.
    pub cuts: Vec<(bool, i64)>,
    /// The capacity events the implementation's test hook reported.
    pub capacity: Vec<Event>,
    /// The implementation's own loss counters per kind, as the adapter observed them after the
    /// scenario: the source of truth the events are held to (review of #614 paths: `unconfirmed`
    /// only for capacity events the adapter observes the implementation count).
    pub counted: Vec<(Capacity, u64)>,
}

/// One violated assertion of design section j.1, with its first counterexample.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Violation {
    /// (1) a point for an application neither truly heard nor provably without consequence.
    WrittenUnheard(i64),
    /// (1) a point away from its application's `k`.
    Misplaced { r: i64, at: i64, k: i64 },
    /// (3) two points for one application.
    Duplicate(i64),
    /// (4) the cuts differ from the written set's boundaries.
    Cuts { want: Vec<(bool, i64)>, got: Vec<(bool, i64)> },
    /// (5) applications released out of order.
    Order(i64),
    /// (2) a truly heard application neither written nor legitimately unproven, whether or not the
    /// implementation decided it.
    HeardNotWritten(i64),
    /// An application of the scenario the implementation never decided.
    Undecided(i64),
    /// An application decided more than once.
    DecidedTwice(i64),
    /// A "write" decision with no point, or a point with no "write" decision (`point` says which
    /// one exists).
    Unpaired { r: i64, point: bool },
    /// The capacity events of a kind differ in number from the implementation's counter of it.
    Uncounted { kind: Capacity, events: u64, counted: u64 },
    /// A capacity event's range is empty or reaches outside the scenario's applications.
    CapacityRange(i64, i64),
    /// A point or a decision for an application outside the scenario's `0..len`.
    NoSuchApplication(i64),
    /// Capacity events or loss counts in a scenario run at the default capacities.
    CapacityAtDefault { events: u64, counted: u64 },
    /// (6) an announced omission with neither a change in the passage window nor a capacity event.
    Unjustified(i64, Omit),
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Violation::WrittenUnheard(r) => write!(f, "a point was written for application {r}, which was never heard and had a consequence"),
            Violation::Misplaced { r, at, k } => write!(f, "application {r}'s point is at {at}, not at its source ordinal {k}"),
            Violation::Duplicate(r) => write!(f, "application {r} has more than one point"),
            Violation::Cuts { want, got } => write!(f, "the cuts {got:?} are not the written set's boundaries {want:?}"),
            Violation::Order(r) => write!(f, "application {r} was released out of order"),
            Violation::HeardNotWritten(r) => write!(f, "a truly heard application was not written: {r}"),
            Violation::Undecided(r) => write!(f, "application {r} was never decided"),
            Violation::DecidedTwice(r) => write!(f, "application {r} was decided more than once"),
            Violation::Unpaired { r, point: true } => write!(f, "application {r} has a point but no write decision"),
            Violation::Unpaired { r, point: false } => write!(f, "application {r} was decided written but has no point"),
            Violation::Uncounted { kind, events, counted } => {
                write!(f, "{events} capacity events of kind {kind:?} were reported, the implementation counted {counted}")
            }
            Violation::CapacityRange(a, b) => write!(f, "a capacity event's range [{a}, {b}) is not inside the applications"),
            Violation::CapacityAtDefault { events, counted } => {
                write!(f, "{events} capacity events and {counted} counted losses at the default capacities, where none is permitted")
            }
            Violation::NoSuchApplication(r) => write!(f, "a point or a decision names {r}, which is not an application of the scenario"),
            Violation::Unjustified(r, o) => {
                write!(f, "application {r} was omitted ({o:?}) with no change in its passage window and no capacity event")
            }
        }
    }
}

/// The written set's boundaries: an End at `a` where `a` is written and `a + 1` is not, a Start at
/// `a` where `a - 1` is not and `a` is (within the scenario's applications).
pub fn boundaries(len: i64, written: &[bool]) -> Vec<(bool, i64)> {
    let mut v = Vec::new();
    for a in 0..len {
        let w = written[a as usize];
        if a > 0 && w && !written[a as usize - 1] {
            v.push((true, a));
        }
        if a + 1 < len && w && !written[a as usize + 1] {
            v.push((false, a));
        }
    }
    v
}

/// Design section j.1's assertions for one scenario: every violation, (1), (3), (4) and (5) first.
/// Completeness is checked as strictly as correctness (review B2): every application `0..len` is
/// decided exactly once, a write decision and a point come together, and a truly heard application
/// that is not justified is a violation whether or not it was decided (an implementation that
/// silently decides nothing, or decides "write" and writes nothing, fails).
pub fn check(s: &Scenario, truth: &[App], out: &Outcome) -> Vec<Violation> {
    let mut v = Vec::new();
    let mut written = vec![false; s.len as usize];
    // An application outside `0..len` is named, never skipped (review of #614 paths, step 4.0).
    let app = |r: i64, v: &mut Vec<Violation>| {
        let a = usize::try_from(r).ok().and_then(|i| truth.get(i)).filter(|_| r < s.len);
        if a.is_none() {
            v.push(Violation::NoSuchApplication(r));
        }
        a
    };
    for &(r, at) in &out.points {
        let Some(a) = app(r, &mut v) else { continue };
        if written[r as usize] {
            v.push(Violation::Duplicate(r));
        }
        written[r as usize] = true;
        if at != a.k {
            v.push(Violation::Misplaced { r, at, k: a.k });
        }
        let prepared = !a.consequence() && !a.stored && !a.uncertain;
        if !a.heard && !prepared {
            v.push(Violation::WrittenUnheard(r));
        }
    }
    let mut want = boundaries(s.len, &written);
    let mut got = out.cuts.clone();
    want.sort_by_key(|x| (x.1, !x.0));
    got.sort_by_key(|x| (x.1, !x.0));
    if want != got {
        v.push(Violation::Cuts { want, got });
    }
    let mut last = i64::MIN;
    for &(r, _) in &out.decided {
        if r < last {
            v.push(Violation::Order(r));
        }
        last = last.max(r);
    }
    // A capacity event counts only where the implementation counted its kind as often as events of
    // it were reported, and only over the scenario's applications.
    let mut kinds: Vec<Capacity> = out.capacity.iter().map(|e| e.kind).chain(out.counted.iter().map(|c| c.0)).collect();
    kinds.sort();
    kinds.dedup();
    let mut held = Vec::new();
    for kind in kinds {
        let events = out.capacity.iter().filter(|e| e.kind == kind).count() as u64;
        let counted = out.counted.iter().filter(|c| c.0 == kind).map(|c| c.1).sum::<u64>();
        if events == counted {
            held.push(kind);
        } else {
            v.push(Violation::Uncounted { kind, events, counted });
        }
    }
    for e in &out.capacity {
        if !(0 <= e.range.0 && e.range.0 < e.range.1 && e.range.1 <= s.len) {
            v.push(Violation::CapacityRange(e.range.0, e.range.1));
        }
    }
    // At the default capacities nothing may be lost (the oracle cannot know whether a table really
    // filled, so only the pressure variant, with its tables shrunk, accepts an event).
    let (events, counted) = (out.capacity.len() as u64, out.counted.iter().map(|c| c.1).sum::<u64>());
    if !s.shrunk && events + counted > 0 {
        v.push(Violation::CapacityAtDefault { events, counted });
        held.clear();
    }
    let lost = |r: i64| out.capacity.iter().any(|e| held.contains(&e.kind) && e.range.0 <= r && r < e.range.1 && e.range.1 <= s.len);
    // The one decision of each application (`None` until decided; `Some(None)` is "write").
    let mut decision: Vec<Option<Option<Omit>>> = vec![None; s.len as usize];
    for &(r, o) in &out.decided {
        let Some(a) = app(r, &mut v) else { continue };
        if decision[r as usize].is_some() {
            v.push(Violation::DecidedTwice(r));
            continue;
        }
        decision[r as usize] = Some(o);
        if o.is_none() != written[r as usize] {
            v.push(Violation::Unpaired { r, point: written[r as usize] });
        }
        let justified = match o {
            None | Some(Omit::Unheard) => true,
            Some(Omit::Unsettled) => a.uncertain && !a.confirmed,
            Some(Omit::Unconfirmed) => lost(r),
            Some(Omit::KeyOnly) => a.keyed && !a.heard,
            Some(Omit::Unrouted) => false,
        };
        // A heard application's omission is judged below (decided or not).
        if !justified && !(a.heard && o.is_some()) {
            v.push(Violation::Unjustified(r, o.unwrap_or(Omit::Unheard)));
        }
    }
    for (r, d) in decision.iter().enumerate() {
        let r = r as i64;
        if d.is_none() {
            v.push(Violation::Undecided(r));
            if written[r as usize] {
                v.push(Violation::Unpaired { r, point: true });
            }
        }
        // Written means a write decision with its point; legitimately unproven means a justified
        // `unsettled` or `unconfirmed`. Anything else loses a heard application.
        let Some(a) = truth.get(r as usize) else { continue };
        let ok = match d {
            Some(None) => written[r as usize],
            Some(Some(Omit::Unsettled)) => a.uncertain && !a.confirmed,
            Some(Some(Omit::Unconfirmed)) => lost(r),
            _ => false,
        };
        if a.heard && !ok {
            v.push(Violation::HeardNotWritten(r));
        }
    }
    v.sort_by_key(|x| match x {
        Violation::WrittenUnheard(_) | Violation::Misplaced { .. } => 0,
        Violation::Duplicate(_) => 1,
        Violation::Cuts { .. } => 2,
        Violation::Order(_) => 3,
        Violation::Undecided(_)
        | Violation::DecidedTwice(_)
        | Violation::Unpaired { .. }
        | Violation::Uncounted { .. }
        | Violation::CapacityRange(..)
        | Violation::NoSuchApplication(_)
        | Violation::CapacityAtDefault { .. } => 4,
        Violation::HeardNotWritten(_) => 5,
        Violation::Unjustified(..) => 6,
    });
    v
}

#[cfg(test)]
#[path = "write_oracle_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "write_oracle_engine_tests.rs"]
mod engine;

#[cfg(test)]
#[path = "write_oracle_property_tests.rs"]
mod property;

#[cfg(test)]
#[path = "write_oracle_adapter.rs"]
mod adapter;

#[cfg(test)]
#[path = "write_oracle_session_tests.rs"]
mod sessions;
