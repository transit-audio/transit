//! The generated property (#614 design j.2): over deterministic random scenarios (1 to 6 paths
//! through 0 to 3 buses with one or two readers each, latent readers with and without an output,
//! sinks, post- and pre-fader sends whose own factor closes at random spans, equal delays, delay
//! crossfades, frozen readers, an edge added by an adoption, 0 to 3 converter discards and
//! optionally a Stop), an implementation's decisions must satisfy the oracle's assertions
//! ([`check`]): no point for an application that was neither heard nor provably without
//! consequence, every point at its `k`, at most one point per application, cuts exactly at the
//! written set's boundaries, release in application order, every truly heard application written
//! or legitimately unproven, and no omission without its cause.
//!
//! The implementation is reached through [`Decide`], the interface the pivot (design k, commit 4)
//! exposes to this property: from a scenario's routing as executed and its presentation, the
//! writer's decisions, through the adapter ([`super::adapter`]), which drives a writer block by
//! block and records every point write. Until the pivot, the only implementation is
//! [`SinglePath`] (driven through the adapter as [`STUB`]; its direct form is kept as the
//! adapter's reference), a stub of today's rule (one representative path: the output edge, the first reader of a bus, Main
//! only). It is red by assertion for the reason the design names: a truly heard application on
//! a path other than the representative one is not written.
//!
//! Form of a test committed red until a later commit (stated in the branch note): `#[should_panic]`
//! with `expected` set to the exact assertion message the design's reason produces, prefixed
//! "RED UNTIL"; a failure for any other reason (another assertion, a different panic) does not
//! match and fails the test. The commit that makes it pass removes the attribute.
//!
//! Two properties (review of #614 paths, step 4.0): the full one, whose generator emits sinks,
//! sidechain keys, sends with closed spans, pre-fader sends and edges added by an adoption, which
//! need design k's commits 5 to 9, so it is red until commit 9; and the Main-paths-only one (every
//! route ends at Main, no send, sink, key, fan-out or adoption), which the pivot's step 4.7 turns
//! green. The Main-only property's per-kind first findings are a ratchet: a later step may remove a
//! kind, never add one.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::adapter::STUB;
use super::*;

/// The interface the pivot exposes to the property: the writer's decisions for a scenario.
pub(crate) trait Decide {
    fn decide(&self, s: &Scenario) -> Outcome;
}

/// Today's rule as a stub verdict: the stage reaches a terminal through its output edge alone, a
/// bus through its first reader alone, and only Main counts as a terminal (a sink is unrouted);
/// an application is written when that one occurrence was presented, and is unproven
/// (`unsettled`) when anything on that one path changes while it passes.
pub(crate) struct SinglePath;

impl SinglePath {
    /// The one representative delay after the stage for application `r` and whether its path
    /// changed while `r` passed, or `None` (unrouted).
    fn delay(s: &Scenario, r: i64) -> Option<(i64, bool)> {
        let mut node = s.writer;
        let mut d = 0;
        let mut windows = Vec::new();
        for _ in 0..=s.nodes.len() {
            let n = &s.nodes[node];
            windows.extend(n.latency.iter().skip(1).map(|x| (x.0, x.0 + 1)));
            windows.extend(n.frozen.iter().copied());
            let e = n.edges.iter().find(|e| !e.send && (e.exists.is_empty() || e.exists.iter().any(|&(a, b)| a <= r && r < b)))?;
            windows.extend(e.delay.iter().skip(1).map(|x| (x.0, x.0 + XFADE)));
            windows.extend(e.exists.iter().map(|x| (x.0, x.0 + 1)));
            d += value(&e.delay, r);
            match e.to {
                To::Main => {
                    let d = d + s.master;
                    return Some((d, windows.iter().any(|&(a, b)| a <= r + d && b > r)));
                }
                To::Bus(b) => {
                    node = s.nodes.iter().position(|n| n.input == Some(b))?;
                    d += value(&s.nodes[node].latency, r);
                }
                To::Sink(_) | To::Key => return None,
            }
        }
        None
    }
}

impl SinglePath {
    /// Today's verdict for application `r`: written (`None`) or why not.
    pub(crate) fn verdict(s: &Scenario, r: i64) -> Option<Omit> {
        match SinglePath::delay(s, r) {
            None => Some(Omit::Unrouted),
            Some((_, true)) => Some(Omit::Unsettled),
            Some((d, false)) if s.presented(r + d) => None,
            Some(_) => Some(Omit::Unheard),
        }
    }
}

/// The stub's direct form: the adapter's reference ([`super::adapter`]).
impl Decide for SinglePath {
    fn decide(&self, s: &Scenario) -> Outcome {
        let mut o = Outcome::default();
        let mut written = vec![false; s.len as usize];
        for r in 0..s.len {
            let verdict = SinglePath::verdict(s, r);
            if verdict.is_none() {
                written[r as usize] = true;
                o.points.push((r, r - value(&s.delta, r)));
            }
            o.decided.push((r, verdict));
        }
        o.cuts = boundaries(s.len, &written);
        o
    }
}

/// A deterministic generator (xorshift64*).
pub(super) struct Gen(pub(super) u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> i64 {
        (self.next() % n.max(1)) as i64
    }

    fn pick(&mut self, v: &[i64]) -> i64 {
        v[self.below(v.len() as u64) as usize]
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

const DELAYS: [i64; 6] = [0, 0, 5, 64, 64, 300];
const BLOCK: i64 = 64;

/// One generated scenario.
pub(super) fn scenario(g: &mut Gen) -> Scenario {
    let len = 300 + g.below(300);
    let buses = g.below(4) as usize;
    let mut readers = Vec::new();
    for b in 0..buses {
        for _ in 0..1 + g.below(2) {
            let to = match g.below(5) {
                0 | 1 => Some(To::Main),
                2 => Some(To::Sink(0)),
                3 if b + 1 < buses => Some(To::Bus(b + 1 + g.below((buses - b - 1) as u64) as usize)),
                _ => None,
            };
            let edges = to.map(|to| vec![Edge::out(to, g.pick(&DELAYS))]).unwrap_or_default();
            readers.push(Node::new(Some(b), g.pick(&[0, 0, 5, 64, 300]), edges));
        }
    }
    let target = |g: &mut Gen| match g.below(7) {
        0 | 1 => To::Main,
        2 => To::Sink(0),
        6 => To::Key,
        _ if buses > 0 => To::Bus(g.below(buses as u64) as usize),
        _ => To::Main,
    };
    let mut edges = Vec::new();
    if !g.chance(20) {
        edges.push(Edge::out(target(g), g.pick(&DELAYS)));
    }
    for _ in 0..g.below(3) {
        let mut e = Edge::send(target(g), g.pick(&DELAYS), g.chance(30));
        for _ in 0..g.below(3) {
            let a = g.below(len as u64);
            e.closed.push((a, a + 1 + g.below(120)));
        }
        edges.push(e);
    }
    let mut nodes = vec![Node::new(None, 0, edges)];
    nodes.extend(readers);
    let mut s = Scenario::new(nodes, len, len + 1_000);
    s.blocks = Blocks::Every(BLOCK);
    if g.chance(30) {
        s.stage = Stage::Gate;
    }
    s.delta = vec![(0, g.pick(&[0, 0, 17, 40]))];
    // A delay crossfade on an edge whose line has been live long enough.
    if g.chance(20) {
        let j = g.below(s.nodes.len() as u64) as usize;
        if !s.nodes[j].edges.is_empty() {
            let e = g.below(s.nodes[j].edges.len() as u64) as usize;
            let at = BLOCK * (1 + g.below((len / BLOCK) as u64));
            let d = value(&s.nodes[j].edges[e].delay, 0);
            s.nodes[j].edges[e].delay.push((at, if d == 64 { 300 } else { 64 }));
        }
    }
    if g.chance(10) && s.nodes.len() > 1 {
        let j = 1 + g.below(s.nodes.len() as u64 - 1) as usize;
        let at = BLOCK * g.below((len / BLOCK) as u64 + 1);
        s.nodes[j].frozen = vec![(at, at + BLOCK * (1 + g.below(4)))];
    }
    if g.chance(10) {
        let at = BLOCK * g.below((len / BLOCK) as u64 + 1);
        s.nodes[0].edges.push(Edge { exists: vec![(at, i64::MAX)], ..Edge::out(To::Main, g.pick(&DELAYS)) });
    }
    for _ in 0..g.below(4) {
        let a = g.below((len + 400) as u64);
        s.discards.push((a, a + 1 + g.below(60)));
    }
    if g.chance(30) {
        s.stop = true;
        s.end = len;
        s.frontier = len - g.below(200);
    }
    s
}

/// The Main-paths-only generator (the pivot's scope, design k commit 4): the writer's one output
/// reaches Main directly or through a chain of up to three buses, each read by one reader whose one
/// output goes on to the next bus or to Main; latent readers (0 to 300), delay crossfades, frozen
/// readers, block schedules regular (16 to 256) or irregular (delay changes and skips at block
/// starts, where the engine makes them), 0 to 3 converter discards and optionally a Stop. No send,
/// sink, key, second reader or adoption.
pub(super) fn main_scenario(g: &mut Gen) -> Scenario {
    let len = 300 + g.below(300);
    let hops = g.below(4) as usize;
    let mut nodes = vec![Node::new(None, 0, vec![Edge::out(if hops == 0 { To::Main } else { To::Bus(0) }, g.pick(&DELAYS))])];
    for b in 0..hops {
        let to = if b + 1 < hops { To::Bus(b + 1) } else { To::Main };
        nodes.push(Node::new(Some(b), g.pick(&[0, 0, 5, 64, 300]), vec![Edge::out(to, g.pick(&DELAYS))]));
    }
    let mut s = Scenario::new(nodes, len, len + 1_000);
    s.blocks = if g.chance(50) {
        Blocks::Every(g.pick(&[16, 64, 96, 256]))
    } else {
        let mut at = vec![0];
        while *at.last().unwrap() < s.end {
            let next = at.last().unwrap() + g.pick(&[17, 64, 96, 128, 200, 256]);
            at.push(next);
        }
        Blocks::At(at)
    };
    if g.chance(30) {
        s.stage = Stage::Gate;
    }
    s.delta = vec![(0, g.pick(&[0, 0, 17, 40]))];
    // Changes happen where the engine makes them: at block starts.
    let next = |s: &Scenario, x: i64| (x.max(1)..s.end).find(|&n| s.blocks.starts(n)).unwrap_or(s.end);
    if g.chance(30) {
        let j = g.below(s.nodes.len() as u64) as usize;
        let at = next(&s, BLOCK * (1 + g.below((len / BLOCK) as u64)));
        let d = value(&s.nodes[j].edges[0].delay, 0);
        s.nodes[j].edges[0].delay.push((at, if d == 64 { 300 } else { 64 }));
    }
    if g.chance(20) && s.nodes.len() > 1 {
        let j = 1 + g.below(s.nodes.len() as u64 - 1) as usize;
        let at = next(&s, BLOCK * g.below((len / BLOCK) as u64 + 1));
        let mut to = at;
        for _ in 0..1 + g.below(4) {
            to = next(&s, to + 1);
        }
        s.nodes[j].frozen = vec![(at, to)];
    }
    for _ in 0..g.below(4) {
        let a = g.below((len + 400) as u64);
        s.discards.push((a, a + 1 + g.below(60)));
    }
    if g.chance(30) {
        s.stop = true;
        s.end = len;
        s.frontier = len - g.below(200);
    }
    // Nothing changes after a Stop ended the play.
    let end = s.end;
    for n in &mut s.nodes {
        n.frozen.retain(|f| f.0 < end);
        n.edges[0].delay.retain(|d| d.0 < end);
    }
    s
}

/// Runs `cases` generated scenarios through `imp`: the violations by kind, each with its first
/// case and counterexample.
fn property(imp: &dyn Decide, cases: u64) -> Vec<(u64, Violation)> {
    property_of(imp, cases, scenario)
}

/// [`property`] over the scenarios `make` generates.
pub(super) fn property_of(imp: &dyn Decide, cases: u64, make: fn(&mut Gen) -> Scenario) -> Vec<(u64, Violation)> {
    let mut g = Gen(0x9E37_79B9_7F4A_7C15);
    let mut found: Vec<(u64, Violation)> = Vec::new();
    for case in 0..cases {
        let s = make(&mut g);
        let truth = run(&s);
        for v in check(&s, &truth, &imp.decide(&s)) {
            if !found.iter().any(|(_, f)| std::mem::discriminant(f) == std::mem::discriminant(&v)) {
                found.push((case, v));
            }
        }
    }
    found
}

/// Asserts the full property's verdict for `imp` (red until design k's commit 9).
fn assert_property(imp: &dyn Decide) {
    assert_found(&property(imp, 2_000), "RED UNTIL commit 9 (design k: sinks 6, sends 7, keys 8, class N 9)");
}

/// The verdict of a property's findings: structural assertions first (a failure there is a
/// different reason), then should-be-written, then no unjustified omission; `red` names the step
/// that turns it green.
fn assert_found(found: &[(u64, Violation)], red: &str) {
    for (case, v) in found {
        assert!(matches!(v, Violation::HeardNotWritten(_) | Violation::Unjustified(..)), "structural property violated (case {case}): {v}");
    }
    if let Some((case, v)) = found.iter().find(|(_, v)| matches!(v, Violation::HeardNotWritten(_))) {
        panic!("{red}: {v} (case {case})");
    }
    if let Some((case, v)) = found.first() {
        panic!("{red}: an unjustified omission: {v} (case {case})");
    }
}

/// The generated property against today's single-path rule, over every class the design covers:
/// red by assertion until design k's commit 9 (its generator emits sinks, sidechain keys, sends
/// and class-N routes, which commits 6 to 9 make the writer cover), because a truly heard
/// application on another path is not written.
#[test]
#[should_panic(expected = "RED UNTIL commit 9 (design k: sinks 6, sends 7, keys 8, class N 9): a truly heard application was not written")]
fn the_generated_property_holds_for_every_path() {
    assert_property(&STUB);
}

/// The Main-paths-only property against today's single-path rule: red by assertion until the
/// pivot's step 4.7, for the design's reason: in case 58 the writer's one edge grows from 64 to 300
/// (a crossfade from 401, once the line holds the history) and rereads application 102, whose
/// first passage (166) a Locate discarded, at 402, where it is presented. Today's single path
/// takes 102 as a proven discard (silent); the design decides it UNPROVEN, announced (its route was
/// not steady: b.1 step 2, revision 4's repeated passage). A heard application is lost silently.
#[test]
#[should_panic(expected = "RED UNTIL step 4.7 (design k, commit 4, Main paths): a truly heard application was not written: 102 (case 58)")]
fn the_generated_property_holds_on_main_paths() {
    assert_found(&property_of(&STUB, 2_000, main_scenario), "RED UNTIL step 4.7 (design k, commit 4, Main paths)");
}

/// The Main-only ratchet (review of #614 paths, the pivot split): the kinds of violation today's
/// rule shows on the Main-paths-only property, each with its first case. A later step may remove
/// an entry, never add one: a kind not listed here fails this test.
#[test]
fn the_main_only_findings_never_gain_a_kind() {
    let pinned: &[&str] = &["HeardNotWritten"];
    let found = property_of(&STUB, 2_000, main_scenario);
    let kinds: Vec<String> = found.iter().map(|(case, v)| format!("{} (case {case})", kind(v))).collect();
    for k in &kinds {
        assert!(pinned.iter().any(|p| k.starts_with(&format!("{p} "))), "a new kind on the Main-only property: {k}; pinned {pinned:?}");
    }
    eprintln!("RATCHET {kinds:?}");
}

/// The Main-only generator covers what it lists: chains, latent readers, crossfades, skips at
/// block starts, irregular schedules, discards and Stops, and nothing else (no send, sink, key or
/// adoption).
#[test]
fn the_main_only_generator_covers_its_cases() {
    let mut g = Gen(0x9E37_79B9_7F4A_7C15);
    let mut n = [0usize; 7];
    for _ in 0..2_000 {
        let s = main_scenario(&mut g);
        let edges: Vec<&Edge> = s.nodes.iter().flat_map(|n| n.edges.iter()).collect();
        assert!(edges.iter().all(|e| !e.send && e.exists.is_empty() && matches!(e.to, To::Main | To::Bus(_))), "{s:?}");
        assert!(s.nodes.iter().all(|n| n.frozen.iter().all(|f| s.blocks.starts(f.0) && f.0 < s.end)), "skips at block starts");
        for (i, on) in [
            s.nodes.len() > 2,
            s.nodes.iter().any(|n| value(&n.latency, 0) > 0),
            edges.iter().any(|e| e.delay.len() > 1),
            s.nodes.iter().any(|n| !n.frozen.is_empty()),
            matches!(s.blocks, Blocks::At(_)),
            !s.discards.is_empty(),
            s.stop,
        ]
        .into_iter()
        .enumerate()
        {
            n[i] += usize::from(on);
        }
    }
    assert!(n.iter().all(|&k| k >= 40), "[chain of 2, latent, crossfade, skip, irregular, discards, stop] {n:?}");
}

/// A violation's kind, by name.
fn kind(v: &Violation) -> &'static str {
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

/// The design's own counterexample for the rule (b.6, {0, 960}): delays 0 and 960 to Main, the
/// converted Locate discards output `[1098, 1115)`: application 1,100 is heard at 2,060 through
/// the alternate path and must be written; today's single path takes it as discarded.
#[test]
#[should_panic(expected = "RED UNTIL the pivot (design k, commit 4): a truly heard application was not written: 1098")]
fn the_alternate_path_survival_example_writes_1100_via_2060() {
    let nodes = vec![
        Node::new(None, 0, vec![Edge::out(To::Main, 0), Edge::send(To::Bus(0), 0, false)]),
        Node::new(Some(0), 960, vec![Edge::out(To::Main, 0)]),
    ];
    let mut s = Scenario::new(nodes, 2_100, 2_300);
    s.discards = vec![(1_098, 1_115)];
    let truth = run(&s);
    assert!(truth[1_100].heard, "the oracle hears 1,100 at 2,060");
    let found = check(&s, &truth, &STUB.decide(&s));
    if let Some(v) = found.first() {
        panic!("RED UNTIL the pivot (design k, commit 4): {v}");
    }
}

/// Control: a scenario every path of which the stub also takes (one output to Main, no send)
/// satisfies the property: the stub, the oracle and the check agree where one path is all there is.
#[test]
fn the_single_path_stub_passes_where_one_path_is_all_there_is() {
    for d in [0, 5, 960] {
        let mut s = Scenario::new(vec![Node::new(None, 0, vec![Edge::out(To::Main, d)])], 2_100, 2_300);
        s.discards = vec![(1_098, 1_115), (1_500, 1_600)];
        assert_eq!(check(&s, &run(&s), &STUB.decide(&s)), Vec::new(), "delay {d}");
        s.stop = true;
        s.end = 2_100;
        s.frontier = 2_000;
        assert_eq!(check(&s, &run(&s), &STUB.decide(&s)), Vec::new(), "delay {d}, Stop");
    }
}

/// The generator covers what the design lists: many paths, equal delays, closed spans, sinks,
/// readers without output, crossfades, freezes, adoptions, discards and Stops.
#[test]
fn the_generator_covers_the_listed_cases() {
    let mut g = Gen(0x9E37_79B9_7F4A_7C15);
    let (mut many, mut closed, mut sinks, mut silent, mut xf, mut frozen, mut added, mut stops, mut discards, mut gate) =
        (0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    for _ in 0..2_000 {
        let s = scenario(&mut g);
        let edges: Vec<&Edge> = s.nodes.iter().flat_map(|n| n.edges.iter()).collect();
        many += usize::from(edges.len() >= 3);
        closed += usize::from(edges.iter().any(|e| !e.closed.is_empty()));
        sinks += usize::from(edges.iter().any(|e| matches!(e.to, To::Sink(_))));
        silent += usize::from(s.nodes.iter().skip(1).any(|n| n.edges.is_empty() && value(&n.latency, 0) > 0));
        xf += usize::from(edges.iter().any(|e| e.delay.len() > 1));
        frozen += usize::from(s.nodes.iter().any(|n| !n.frozen.is_empty()));
        added += usize::from(edges.iter().any(|e| !e.exists.is_empty()));
        stops += usize::from(s.stop);
        discards += usize::from(!s.discards.is_empty());
        gate += usize::from(s.stage == Stage::Gate);
    }
    for (name, n) in [
        ("many", many),
        ("closed", closed),
        ("sinks", sinks),
        ("silent", silent),
        ("xf", xf),
        ("frozen", frozen),
        ("added", added),
        ("stops", stops),
        ("discards", discards),
        ("gate", gate),
    ] {
        assert!(n >= 40, "{name}: {n} of 2,000");
    }
}

/// Negative control for the check (review B2): an implementation that decides nothing and writes
/// nothing.
struct Nothing;

impl Decide for Nothing {
    fn decide(&self, _: &Scenario) -> Outcome {
        Outcome::default()
    }
}

/// Negative control for the check (review B2): every application decided "write", and no point.
struct WritesNothing;

impl Decide for WritesNothing {
    fn decide(&self, s: &Scenario) -> Outcome {
        Outcome { decided: (0..s.len).map(|r| (r, None)).collect(), ..Outcome::default() }
    }
}

/// The fixtures' scenarios the adapter's equivalence covers beside the generated ones.
pub(super) fn fixtures() -> Vec<Scenario> {
    let mut v = vec![alternate()];
    for d in [0, 5, 960] {
        let mut s = Scenario::new(vec![Node::new(None, 0, vec![Edge::out(To::Main, d)])], 2_100, 2_300);
        s.discards = vec![(1_098, 1_115), (1_500, 1_600)];
        v.push(s.clone());
        s.stop = true;
        s.end = 2_100;
        s.frontier = 2_000;
        v.push(s);
    }
    v
}

/// The scenario of [`the_alternate_path_survival_example_writes_1100_via_2060`], whose
/// applications are all truly heard but 1,098 to 1,114 on the zero path.
fn alternate() -> Scenario {
    let nodes = vec![
        Node::new(None, 0, vec![Edge::out(To::Main, 0), Edge::send(To::Bus(0), 0, false)]),
        Node::new(Some(0), 960, vec![Edge::out(To::Main, 0)]),
    ];
    let mut s = Scenario::new(nodes, 2_100, 2_300);
    s.discards = vec![(1_098, 1_115)];
    s
}

/// Review B2: silent loss of heard automation fails the property. An implementation that decides
/// nothing and writes nothing loses every heard application: each is undecided and heard but not
/// written, and the generated property fails it by assertion.
/// Negative control: `check` without the completeness checks (the review's form): nothing is found.
#[test]
fn the_property_fails_an_implementation_that_decides_nothing() {
    let s = alternate();
    let found = check(&s, &run(&s), &Nothing.decide(&s));
    assert!(found.contains(&Violation::Undecided(0)) && found.contains(&Violation::HeardNotWritten(1_100)), "{:?}", &found[..found.len().min(4)]);
    let found = property(&Nothing, 2_000);
    assert!(found.iter().any(|(_, v)| matches!(v, Violation::Undecided(_))), "{found:?}");
    assert!(found.iter().any(|(_, v)| matches!(v, Violation::HeardNotWritten(_))), "{found:?}");
    assert!(std::panic::catch_unwind(|| assert_property(&Nothing)).is_err(), "the property fails it");
}

/// Review B2: an implementation that decides every application "write" and writes no point loses
/// every heard application silently; the check pairs each write decision with its point.
/// Negative control: `check` without the pairing and the decided-or-not heard check: nothing found.
#[test]
fn the_property_fails_an_implementation_that_writes_no_point() {
    let s = alternate();
    let found = check(&s, &run(&s), &WritesNothing.decide(&s));
    assert!(
        found.contains(&Violation::Unpaired { r: 0, point: false }) && found.contains(&Violation::HeardNotWritten(1_100)),
        "{:?}",
        &found[..found.len().min(4)]
    );
    let found = property(&WritesNothing, 2_000);
    assert!(found.iter().any(|(_, v)| matches!(v, Violation::Unpaired { point: false, .. })), "{found:?}");
    assert!(found.iter().any(|(_, v)| matches!(v, Violation::HeardNotWritten(_))), "{found:?}");
    assert!(std::panic::catch_unwind(|| assert_property(&WritesNothing)).is_err(), "the property fails it");
}
