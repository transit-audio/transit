//! The real-writer property (#614, design j.2; review of steps 4.2 and 4.2b, condition 3: "the
//! real-writer adapter"): the oracle's assertions ([`check`], unchanged) over generated histories
//! played through the REAL mix and the REAL interface ([`Real`]), never a stub.
//!
//! Each history is a seeded, bounded sequence a Player could produce: blocks of regular or
//! irregular sizes, W's stage offset (0, 32, 100 or 480: mostly not block aligned), material jumps
//! to fresh positions at block starts (which the stage meets at its block's start, inside it or at
//! its end, by its offset), the pass's floor (often on a jump's read), Main's padding moving at a
//! block start (an unproven stretch), a tempo re-anchor (ticks timebase), W's Mute touched for a
//! stretch of blocks (two lanes on one sample, one ceasing to be named), callbacks of one to three
//! blocks (releases spanning blocks), Locates presenting part of a callback (cuts before and after
//! a jump in one block), confirmations given twice, and a Stop at a frontier near a boundary.
//!
//! The adapter (per lane; the oracle judges one lane's applications `0..len`):
//! - the scenario is derived from the history as executed: W's node, its edge to Main delayed by
//!   Main's arrival less W's (the compensation rule), changing where the padding moved; `Δ` = W's
//!   offset; the block starts, the frontier when each block rendered, the Locates' discards and the
//!   Stop's frontier;
//! - point creation is measured at the interface's write boundary (`Stamps::written`, every
//!   successful creation, never deduplicated, independent of the interface's identity cache, which
//!   a run's end clears): a second creation for one application is a second point (the oracle's
//!   `Duplicate`), a creation away from its application's position is misplaced;
//! - the written set is read from the lane's FINAL curve: an application is written when the curve
//!   at its source ordinal's position holds the value its stage applied (each block's ride), kept
//!   when it holds the old curve's value, and damaged otherwise (neither: counted, and not written);
//! - decisions: written, or for a gap of unwritten applications, `unsettled` when the writer
//!   published a report in the gap unheard although its output was presented (its unproven
//!   classification), else `unheard`;
//! - cuts: the heard Starts and Ends the writer published (not below the floor), except an End and
//!   Start pair at a material jump inside the written set (a break of position, not of the written
//!   set, which the oracle's one-lane model has no place for);
//! - loss counters: any omission the writer counted at the default sizes is a capacity event.
//!
//! The pass's domain: applications whose source ordinal lies below the floor, or rendered in a
//! block that does not name the lane, are outside the pass: their should-be-written findings
//! (`HeardNotWritten`, `Undecided`) are not counted; every structural finding is.
#![allow(clippy::indexing_slicing)]

use super::*;
use std::collections::HashSet;
use transit_mix::write_oracle::{App, Blocks, Capacity, Edge, Node, Omit, Outcome, Scenario, To, Violation, check, run};

/// xorshift64*.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn pick<V: Copy>(&mut self, v: &[V]) -> V {
        v[self.below(v.len() as u64) as usize]
    }
    fn chance(&mut self, p: u64) -> bool {
        self.next() % 100 < p
    }
}

/// What one history exercised (read through its `Debug` print in the measurement).
#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub(super) struct Shape {
    pub(super) own: usize,
    pub(super) jumps: Vec<i64>,
    pub(super) floor: i64,
    pub(super) pads: Vec<(i64, usize)>,
    pub(super) locates: Vec<(i64, i64)>,
    pub(super) mute: Option<(i64, i64)>,
    pub(super) re_anchor: Option<i64>,
    pub(super) twice: usize,
}

const SIZES: [usize; 6] = [64, 96, 128, 200, 256, 512];

/// A frontier at or after the current one, near a boundary of the last block rendered: its end,
/// its start, its start plus the delay after W's stage (where the previous block's last
/// application is presented), one sample either side, or its middle.
fn frontier(g: &mut Rng, m: &Real) -> i64 {
    let Some(b) = m.blocks.last() else { return m.presented };
    let (k0, n) = (b.k0, b.n as i64);
    let d = (b.other.max(b.own) - b.own) as i64;
    let f = g.pick(&[m.k, m.k, m.k - 1, k0 + d, k0 + d + 1, k0 + d - 1, k0, k0 + 1, k0 + n / 2]);
    f.clamp(m.presented, m.k)
}

/// Plays history `seed` through the real mix and interface; with step 6's widening when `wide`
/// (drawn from a second generator, so the base history of a seed is the same either way): thinning
/// after a write on; releases inside a callback with part of it presented (a release order the
/// default histories never make); Undo then Redo after the Stop (the pass's points restored).
pub(super) fn history_with(seed: u64, t: &mut T, wide: bool) -> (Real, Shape) {
    let mut w2 = Rng(seed.wrapping_mul(0xD1B5_4A32_D192_ED03) | 1);
    let widen = |g: &mut Rng, p: u64| wide && g.chance(p);
    let mut g = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for _ in 0..4 {
        g.next();
    }
    let own = g.pick(&[0usize, 0, 32, 100, 480]);
    let regular = g.chance(50);
    let n0 = g.pick(&SIZES);
    let total = g.pick(&[2_048i64, 3_072, 4_096]);
    let mut sizes = Vec::new();
    let mut sum = 0i64;
    while sum < total {
        let n = if regular { n0 } else { g.pick(&SIZES) };
        sizes.push(n);
        sum += n as i64;
    }
    let starts: Vec<i64> = sizes.iter().scan(0i64, |a, &n| Some(std::mem::replace(a, *a + n as i64))).collect();
    let nb = starts.len() as u64;
    let some_start = |g: &mut Rng| starts[1 + g.below(nb - 1) as usize];
    let mut jumps: Vec<i64> = starts[1..].iter().copied().filter(|_| g.chance(12)).collect();
    let re_anchor = (own == 0 && nb > 2 && g.chance(15)).then(|| some_start(&mut g));
    let floor = match g.below(4) {
        0 => jumps.first().copied().unwrap_or(0),
        1 => g.below(1_500) as i64,
        _ => 0,
    };
    let pad0 = g.pick(&[0usize, 64, 300]);
    let mut pads = vec![(0i64, pad0)];
    if g.chance(40) {
        let to = g.pick(&[0usize, 512, 960]);
        if to != pad0 {
            // At a jump's block sometimes: a jump's End then meets a delay change.
            let at = if !jumps.is_empty() && g.chance(30) { jumps[g.below(jumps.len() as u64) as usize] } else { some_start(&mut g) };
            pads.push((at, to));
        }
    }
    let mute = g.chance(40).then(|| {
        let a = g.below(nb) as usize;
        let b = (a + 1 + g.below(6) as usize).min(starts.len());
        (starts[a], starts.get(b).copied().unwrap_or(i64::MAX))
    });
    if re_anchor.is_some() {
        t.app.engine.session_mut().tempo = transit_time::TempoMap::new(120.0, 4, 4).unwrap();
    }
    let mut m = Real::new(t, floor, re_anchor.is_some());
    let undo = widen(&mut w2, 50);
    if widen(&mut w2, 50) {
        t.app.ui.thin_after_write = true;
    }
    m.own.store(own, Ordering::Relaxed);
    m.other.store(pad0, Ordering::Relaxed);
    let mut shape = Shape { own, floor, pads: pads.clone(), mute, re_anchor, ..Shape::default() };
    let (mut pos, mut fresh) = (0i64, 1i64);
    let mut i = 0;
    while i < sizes.len() {
        for _ in 0..(1 + g.below(3) as usize).min(sizes.len() - i) {
            let k = m.k;
            if let Some(&(_, f)) = pads.iter().find(|p| p.0 == k && k > 0) {
                m.other.store(f, Ordering::Relaxed);
            }
            let touched = mute.is_some_and(|(a, b)| a <= k && k < b);
            m.ride(t, -1.0 - (i % 7) as f32 * 0.5, touched.then_some(false));
            if jumps.contains(&k) {
                pos = fresh * 1_000_000;
                fresh += 1;
            }
            if re_anchor == Some(k) {
                pos = m.tempo(t, 90.0, pos);
            }
            m.render(t, sizes[i], pos);
            pos += sizes[i] as i64;
            i += 1;
            // A release inside the callback, part of it presented.
            if widen(&mut w2, 20) {
                let f = frontier(&mut w2, &m);
                m.present(f);
                m.deliver(t);
            }
        }
        if i == sizes.len() {
            let f = frontier(&mut g, &m);
            m.present(f);
            m.stop(t);
            if undo {
                t.app.run("edit.undo", json!({})).unwrap();
                t.still(1);
                t.app.run("edit.redo", json!({})).unwrap();
                t.still(1);
            }
            break;
        }
        // A Locate, more often where the callback's last block began at a boundary (a jump, a delay
        // change, a re-anchor, a lane no longer named).
        let edge = m.blocks.len() >= 2 && {
            let (a, b) = (&m.blocks[m.blocks.len() - 2], &m.blocks[m.blocks.len() - 1]);
            jumps.contains(&b.k0) || a.other != b.other || re_anchor == Some(b.k0) || a.names(m.w, &AutoParam::Mute) != b.names(m.w, &AutoParam::Mute)
        };
        if g.chance(if edge { 35 } else { 10 }) {
            let f = frontier(&mut g, &m);
            m.present(f);
            m.locate();
            shape.locates.push((f, m.k));
            if g.chance(50) && !jumps.contains(&m.k) {
                jumps.push(m.k);
            }
        } else {
            m.present(m.k);
        }
        m.deliver(t);
        if g.chance(10) {
            m.present(m.presented);
            m.deliver(t);
            shape.twice += 1;
        }
    }
    jumps.sort_unstable();
    shape.jumps = jumps;
    (m, shape)
}

/// The oracle's scenario of a history as it executed.
pub(super) fn scenario(m: &Real) -> Scenario {
    let own = m.blocks.first().map_or(0, |b| b.own) as i64;
    let mut e = Edge::out(To::Main, 0);
    e.delay = m.blocks.iter().map(|b| (b.k0, (b.other as i64).max(own) - own)).collect();
    e.delay.dedup_by_key(|x| x.1);
    let mut s = Scenario::new(vec![Node::new(None, 0, vec![e])], m.k, m.stopped.unwrap_or(m.presented));
    s.delta = vec![(0, own)];
    s.discards.clone_from(&m.discards);
    s.stop = m.stopped.is_some();
    s.blocks = Blocks::At(m.blocks.iter().map(|b| b.k0).collect());
    s.presenting.clone_from(&m.presenting);
    s
}

/// One lane's findings and what the adapter measured beside them.
#[derive(Debug, Default)]
pub(super) struct Found {
    pub(super) v: Vec<Violation>,
    /// Applications whose curve holds neither the performed nor the old value.
    pub(super) damaged: Vec<i64>,
    /// Heard applications decided `unsettled` (the writer's unproven stretches).
    pub(super) unsettled: Vec<i64>,
    /// The first applications not written: (r, position, curve, performed).
    pub(super) sample: Vec<(i64, i64, Option<f32>, f32)>,
    /// Creations away from their application's position: (r, written at, expected).
    pub(super) away: Vec<(i64, i64, Option<i64>)>,
}

/// The adapter for one lane of one history (see the module's text).
pub(super) fn judge(m: &Real, t: &T, s: &Scenario, truth: &[App], lane: StampLane, floor: i64) -> Found {
    let p = lane.param();
    let old = if lane == StampLane::Mute { 1.0 } else { OLD };
    let floor = floor.max(0);
    let len = s.len as usize;
    let mut domain = vec![false; len];
    let mut written = vec![false; len];
    let mut pos: Vec<Option<i64>> = vec![None; len];
    let mut found = Found::default();
    // The pass's written spans: between two consecutive points of the pass (the old curve and its
    // guards hold the old value; the pass's points never do), or a lone point of the pass.
    let pts: Vec<(i64, f32)> =
        t.app.engine.session().track(m.w).and_then(|x| x.lane(&p)).map(|l| l.points.iter().map(|q| (q.at, q.value)).collect()).unwrap_or_default();
    // Write-mode bridges (the maintainer's ruling of 2026-12-17): between a heard segment End and
    // the heard segment Start after it, the curve is the line between their two points. A bridge
    // is not written from confirmation: its gap's applications are judged as not written (the (H)
    // account is unchanged), and its curve must be that line (no point inside it).
    let write = t.app.engine.session().track(m.w).is_some_and(|x| x.mixer.automation_mode == transit_model::AutomationMode::Write);
    // A bridge only where the play ran on from the End to the Start: no jump (a Locate, a loop
    // wrap) and no tempo edit between their reads (the maintainer's ruling: nothing moved
    // positions between the two confirmed values).
    let ran_on = |ke: i64, ks: i64| {
        m.blocks.windows(2).filter(|w| w[1].k0 > ke && w[1].k0 <= ks).all(|w| w[1].pos == w[0].pos + w[0].n as i64 && w[1].s.tempo == w[0].s.tempo)
    };
    let mut bridges: Vec<(i64, i64)> = Vec::new();
    let mut end = None;
    for x in m.got.iter().filter(|x| write && x.track == m.w && x.lane == lane && x.segment && !x.unheard) {
        let k = usize::try_from(x.app.r).ok().filter(|&r| r < len).map(|r| truth[r].k);
        let at = k.and_then(|k| m.position(t, k)).zip(k);
        match x.kind {
            StampKind::End => end = at,
            StampKind::Start => {
                if let (Some((e, ke)), Some((s, ks))) = (end.take(), at)
                    && e < s
                    && ran_on(ke, ks)
                {
                    bridges.push((e, s));
                }
            }
            _ => {}
        }
    }
    let spans: Vec<(i64, i64)> = pts
        .iter()
        .enumerate()
        .filter(|(_, q)| q.1 != old)
        .map(|(j, q)| (q.0, pts.get(j + 1).filter(|n| n.1 != old).map_or(q.0, |n| n.0)))
        .map(|(a, b)| if bridges.contains(&(a, b)) { (a, a) } else { (a, b) })
        .collect();
    for &(e, s) in &bridges {
        if pts.iter().any(|q| q.0 > e && q.0 < s) {
            found.damaged.push(e);
        }
    }
    for r in 0..len {
        let k = truth[r].k;
        let Some(b) = m.block_of(r as i64) else { continue };
        if k < floor || !b.names(m.w, &p) {
            continue;
        }
        domain[r] = true;
        pos[r] = m.position(t, k);
        let Some(at) = pos[r] else { continue };
        if spans.iter().any(|&(x, y)| x <= at && at <= y) {
            written[r] = true;
            continue;
        }
        if bridges.iter().any(|&(e, s)| e < at && at < s) {
            // Inside a Write bridge: the line between its points (no point inside, checked above).
            continue;
        }
        let c = m.value(t, &p, at);
        if found.sample.len() < 6 {
            found.sample.push((r as i64, at, c, old));
        }
        if c != Some(old) {
            found.damaged.push(r as i64);
        }
    }
    let mut out = Outcome::default();
    // The writer's unproven stretches: reports it published unheard though presented (replayed
    // discarded audio is announced by the writer's one count, the adapter's `counted` below).
    let flagged: Vec<i64> = m
        .got
        .iter()
        .filter(|x| x.track == m.w && x.lane == lane)
        .filter_map(|x| if x.unheard && s.presented(x.output.get()) { Some(x.app.r) } else { None })
        .collect();
    let mut r = 0;
    while r < len {
        if written[r] || !domain[r] {
            out.decided.push((r as i64, if written[r] { None } else { Some(Omit::Unheard) }));
            r += 1;
            continue;
        }
        let a = r;
        while r < len && domain[r] && !written[r] {
            r += 1;
        }
        // The segment rule (S2'): a writer that announces discarded audio replayed by its storage's
        // movement with ONE count (no per-entry flag) covers a gap of heard applications whose
        // occurrence a Locate discarded and whose storage the oracle has moving, when it counted any.
        let replayed =
            |x: usize| truth[x].heard && truth[x].moved && truth[x].occurrences.iter().any(|o| m.discards.iter().any(|d| o.1 >= d.0 && o.1 < d.1));
        let counted = m.unsettled_count() > 0 && (a..r).any(replayed);
        let why = if counted || flagged.iter().any(|&f| a as i64 <= f && f < r as i64) { Omit::Unsettled } else { Omit::Unheard };
        for (x, app) in truth.iter().enumerate().take(r).skip(a) {
            // An application never presented is a proven discard whatever the stretch.
            let why = if app.heard { why } else { Omit::Unheard };
            out.decided.push((x as i64, Some(why)));
            if why == Omit::Unsettled {
                found.unsettled.push(x as i64);
            }
        }
    }
    for (r, w) in written.iter().enumerate() {
        if *w {
            out.points.push((r as i64, truth[r].k));
        }
    }
    // Every creation at the write boundary, as made.
    const AWAY: i64 = 1 << 40;
    let mut seen = HashSet::new();
    for (id, at) in &t.app.auto.stamps.written {
        let (track, l, r) = id.at();
        if track != m.w || l != lane {
            continue;
        }
        let Some(a) = usize::try_from(r).ok().filter(|&x| x < len) else {
            out.points.push((r, r));
            continue;
        };
        if !seen.insert(*id) {
            out.points.push((r, truth[a].k));
            continue;
        }
        // The position at its creation: in the map the document had then (a later tempo edit moves
        // the point with the document; the log keeps where it was made).
        let raw = m.raw(truth[a].k);
        if pos[a] != Some(*at) && raw != Some(*at) {
            found.away.push((r, *at, pos[a]));
            match out.points.iter_mut().find(|x| x.0 == r) {
                Some(x) => x.1 = truth[a].k + AWAY,
                None => out.points.push((r, truth[a].k + AWAY)),
            }
        } else if !written[a] {
            out.points.push((r, truth[a].k));
        }
    }
    // The heard boundaries the writer published, but a jump inside the written set.
    let brk = |a: i64| {
        let a = usize::try_from(a).ok().filter(|&x| x > 0 && x < len);
        a.is_some_and(|a| written[a - 1] && written[a] && pos[a] != pos[a - 1].map(|p| p + 1))
    };
    for x in m.got.iter().filter(|x| x.track == m.w && x.lane == lane && !x.unheard && !x.lead_in && x.ordinal.get() >= floor) {
        let named = |a: i64| usize::try_from(a).ok().is_some_and(|a| a < len && m.block_of(a as i64).is_some_and(|b| b.names(m.w, &p)));
        let start = match x.kind {
            StampKind::Start => true,
            // The run's end at the scenario's last application: the oracle's boundaries leave it
            // open (they never end a run at `len - 1`).
            StampKind::End if x.app.r == s.len - 1 => continue,
            StampKind::End => false,
            // A lane named from this application on (it was not at the one before) begins its run
            // with its Applied (P.8: a lane's first report writes its first point).
            StampKind::Applied
                if x.app.r > 0
                    && !named(x.app.r - 1)
                    && named(x.app.r)
                    && !m.got.iter().any(|y| y.track == m.w && y.lane == lane && y.kind == StampKind::Start && y.app.r == x.app.r) =>
            {
                true
            }
            _ => continue,
        };
        if (start && brk(x.app.r)) || (!start && brk(x.app.r + 1)) {
            continue;
        }
        out.cuts.push((start, x.app.r));
    }
    let lost = m.omitted();
    if lost > 0 {
        out.counted = vec![(Capacity::Store, lost)];
    }
    found.v = check(s, truth, &out);
    found.v.retain(|x| match x {
        Violation::HeardNotWritten(r) | Violation::Undecided(r) => usize::try_from(*r).is_ok_and(|r| r < len && domain[r]),
        _ => true,
    });
    found
}

/// A violation's kind.
pub(super) fn kind(v: &Violation) -> &'static str {
    match v {
        Violation::WrittenUnheard(_) => "WrittenUnheard",
        Violation::Misplaced { .. } => "Misplaced",
        Violation::Duplicate(_) => "Duplicate",
        Violation::Cuts { .. } => "Cuts",
        Violation::Order(_) => "Order",
        Violation::HeardNotWritten(_) => "HeardNotWritten",
        Violation::Undecided(_) => "Undecided",
        Violation::DecidedTwice(_) => "DecidedTwice",
        Violation::Unpaired { .. } => "Unpaired",
        Violation::Uncounted { .. } => "Uncounted",
        Violation::CapacityRange(..) => "CapacityRange",
        Violation::NoSuchApplication(_) => "NoSuchApplication",
        Violation::CapacityAtDefault { .. } => "CapacityAtDefault",
        Violation::Unjustified(..) => "Unjustified",
    }
}

/// One history judged on both lanes: (lane, findings).
pub(super) fn case(seed: u64) -> (Shape, Vec<(StampLane, Found)>, String) {
    case_with(seed, false)
}

/// [`case`], widened ([`history_with`]).
pub(super) fn case_with(seed: u64, wide: bool) -> (Shape, Vec<(StampLane, Found)>, String) {
    let mut t = T::new();
    let (m, shape) = history_with(seed, &mut t, wide);
    let s = scenario(&m);
    let truth = run(&s);
    let lanes = [StampLane::Volume, StampLane::Mute].into_iter().map(|l| (l, judge(&m, &t, &s, &truth, l, shape.floor))).collect();
    if std::env::var("TRANSIT_R7_TRACE").is_ok_and(|x| x == seed.to_string()) {
        println!("POINTS {seed} {:?}", t.points(m.w, &AutoParam::Volume));
        println!("BLOCKS {seed} {:?}", m.blocks.iter().map(|b| (b.k0, b.pos, b.vol, b.mute)).collect::<Vec<_>>());
    }
    (shape, lanes, format!("{:?}", m.trace()))
}

/// Histories with any violation, by kind: kind, the number of histories, the first seeds.
pub(super) type Table = Vec<(&'static str, usize, Vec<u64>)>;

/// A finding's class (the oracle's rule, refined by what the adapter measured): a second write at
/// a floor crossing on a jump's read (`Duplicate/floor-jump`) or elsewhere; a heard application
/// not written that the writer announced unproven (`HeardNotWritten/unsettled`: its block-granular
/// stretch against the oracle's sample-granular uncertainty, design F1 and step 4.7) or silently
/// (`HeardNotWritten/silent`).
pub(super) fn class(shape: &Shape, f: &Found, v: &Violation) -> &'static str {
    match v {
        Violation::Duplicate(r) if shape.jumps.contains(&shape.floor) && *r == shape.floor + shape.own as i64 => "Duplicate/floor-jump",
        Violation::Duplicate(_) => "Duplicate/other",
        Violation::HeardNotWritten(r) if f.unsettled.contains(r) => "HeardNotWritten/unsettled",
        Violation::HeardNotWritten(_) => "HeardNotWritten/silent",
        v => kind(v),
    }
}

/// Adds history `seed`'s findings to `by`.
fn tally(by: &mut Table, seed: u64, shape: &Shape, lanes: &[(StampLane, Found)]) {
    let mut kinds: Vec<&'static str> = lanes.iter().flat_map(|(_, f)| f.v.iter().map(|v| class(shape, f, v))).collect();
    kinds.sort_unstable();
    kinds.dedup();
    for k in kinds {
        match by.iter_mut().find(|x| x.0 == k) {
            Some(x) => {
                x.1 += 1;
                if x.2.len() < 8 {
                    x.2.push(seed);
                }
            }
            None => by.push((k, 1, vec![seed])),
        }
    }
    by.sort_by_key(|x| x.0);
}

/// The table over `seeds`.
pub(super) fn measure(seeds: std::ops::Range<u64>) -> Table {
    let mut by = Table::new();
    for seed in seeds {
        let (shape, lanes, _) = case(seed);
        tally(&mut by, seed, &shape, &lanes);
    }
    by
}

/// The measurement, printed (run by hand: `--ignored --nocapture`): every history's findings.
#[test]
#[ignore = "measurement: prints every history's findings; run with --ignored --nocapture"]
fn measure_the_real_writer() {
    let n: u64 = std::env::var("TRANSIT_R7_CASES").ok().and_then(|x| x.parse().ok()).unwrap_or(200);
    let from: u64 = std::env::var("TRANSIT_R7_FROM").ok().and_then(|x| x.parse().ok()).unwrap_or(0);
    let wide = std::env::var("TRANSIT_R7_WIDE").is_ok_and(|x| x == "1");
    let mut by = Table::new();
    for seed in from..n {
        let (shape, lanes, trace) = case_with(seed, wide);
        tally(&mut by, seed, &shape, &lanes);
        for (lane, f) in &lanes {
            if f.v.is_empty() && f.damaged.is_empty() {
                continue;
            }
            let kinds: Vec<String> = f.v.iter().take(3).map(|v| format!("{v:?}")).collect();
            println!(
                "SEED {seed} {lane:?} kinds {:?} first {kinds:?} damaged {} {:?} unsettled-heard {} shape {shape:?}",
                {
                    let mut c: Vec<(&str, usize)> = Vec::new();
                    for k in f.v.iter().map(|v| class(&shape, f, v)) {
                        match c.iter_mut().find(|x| x.0 == k) {
                            Some(x) => x.1 += 1,
                            None => c.push((k, 1)),
                        }
                    }
                    c
                },
                f.damaged.len(),
                f.damaged.iter().take(3).collect::<Vec<_>>(),
                f.unsettled.len()
            );
            if std::env::var("TRANSIT_R7_TRACE").is_ok_and(|x| x == seed.to_string()) {
                println!("SAMPLE {seed} {lane:?} {:?} away {:?}", f.sample, f.away.iter().take(4).collect::<Vec<_>>());
                println!("TRACE {seed} {trace}");
            }
        }
    }
    println!("TABLE {by:?}");
}

/// How many histories the default property plays (about ten seconds in a debug build); the
/// measurement test plays more on request.
const CASES: u64 = 200;

/// The real-writer property's findings over the default histories, pinned as measured (step 4 of
/// the review's adapter: measure before fixing). Each entry: a class and how many histories show
/// it. A fix lowers its class's count here in the same commit; a new class or a higher count fails.
/// CR6's class fixed (a jump End at a block's first sample made from its own block's report): cuts
/// 7 to 4 (seeds 83, 184: no End for a lane newly named at the jump; 180: the End no longer lost),
/// silent losses 5 to 4 (seed 180).
/// CR5's class fixed (a cut is made once per application, whichever cause asked first): cuts 4 to
/// 1, other duplicates 1 to 0 (seed 120: a settled stretch's Start and a Locate's Start at one
/// application; 108 and 152: a second cut End for an application whose cut End was published
/// already: in 108 a second Locate at the same frontier; in 152 a later cause, not traced).
/// The cut Start after a discard from a track's first output (seed 52: a Locate before anything
/// was presented): cuts 1 to 0.
/// The oracle's F1 (codex-judge-614-f1-f2.md: an executed unsteady term covers its last affected
/// block whole; an idle line's restart is not rounded): unsettled 21 to 3. The three left (seeds 67,
/// 75, 81) are idle line restarts the writer still takes as unproven (a writer finding, not F1's).
/// The idle restart carved out of C3 (the coordinator's ruling of 2026-12-16), with the cut End at
/// the hole it leaves in the track's output (seeds 29, 108, 115, 121): unsettled 3 to 0, silent 4
/// to 3 (seed 121).
/// Step 4.7 (a negative decision waits while its application is resident in its track's storage,
/// and is `unsettled` when that storage moves meanwhile): silent 3 to 1 (seeds 111, 147; seed 98
/// left: its one application is carried by no report, only by the discard's cut pair).
/// The discard's cut Start waits while the gap before it is resident and carries `unsettled` when
/// the storage moved meanwhile (seed 98): silent 1 to 0. No finding left.
const PINNED: &[(&str, usize)] = &[];

/// The idle line restarts the property found (STOP 1 of section U, the coordinator's carve-out of
/// 2026-12-16): seeds 67 (pads 0 to 512), 75 (own 480, pads 64 to 512: W's delay 0 to 32) and 81
/// (pads 0 to 512) were omitted `unsettled`, and seed 121 (own 480, pads 300 to 960: 0 to 480) the
/// same, counted silent because the stretch's only unheard report fell in a later discard. Each
/// history is clean on both lanes.
#[test]
fn idle_line_restarts_are_written() {
    for seed in [67, 75, 81, 121] {
        let (shape, lanes, _) = case(seed);
        for (lane, f) in &lanes {
            assert!(f.v.is_empty(), "seed {seed} {lane:?}: {:?} shape {shape:?}", f.v.iter().take(4).collect::<Vec<_>>());
        }
    }
}

/// Negative finality (STOP 2 of section U, step 4.7): seeds 111 and 147, where an application
/// whose occurrence a Locate discarded was published unheard at once while still resident in the
/// writing track's line, and a growing delay later replayed it at a presented output (147:
/// application 1,805, occurrences 2,005 discarded and 2,665 presented). Each history is clean on
/// both lanes. Under the segment rule (S2') nothing waits: the discarded application is final
/// (unheard) at once and not written, and its replay by the storage's movement is announced by
/// the writer's one `unsettled` count. Seed 98: the same for one application (2,147) that no
/// report carries, only the discard's cut pair around it.
#[test]
fn a_discarded_application_replayed_by_moving_storage_is_announced_not_written() {
    for seed in [111, 147, 98] {
        let (shape, lanes, _) = case(seed);
        for (lane, f) in &lanes {
            assert!(f.v.is_empty(), "seed {seed} {lane:?}: {:?} shape {shape:?}", f.v.iter().take(4).collect::<Vec<_>>());
        }
    }
}

/// The oracle's property over histories played through the real mix and the real interface: the
/// findings per class are exactly the pinned ones (a ratchet: only a fix may lower a count).
#[test]
fn the_real_writer_findings_are_pinned() {
    let found: Vec<(&str, usize)> = measure(0..CASES).into_iter().map(|(k, n, _)| (k, n)).collect();
    assert_eq!(found, PINNED, "the real writer's findings per class over {CASES} histories");
}

/// Step 6: the same histories widened ([`history_with`]: thinning, releases inside a callback,
/// Undo then Redo after the Stop), pinned as measured (#614 r11: no finding). Negative control (by
/// hand, r11): Undo without its Redo: 92 histories with cuts and unpaired decisions, 86 silent.
#[test]
fn the_widened_real_writer_findings_are_pinned() {
    let mut by = Table::new();
    for seed in 0..CASES {
        let (shape, lanes, _) = case_with(seed, true);
        tally(&mut by, seed, &shape, &lanes);
    }
    let found: Vec<(&str, usize)> = by.into_iter().map(|(k, n, _)| (k, n)).collect();
    assert_eq!(found, PINNED, "the widened histories' findings per class over {CASES} histories");
}
