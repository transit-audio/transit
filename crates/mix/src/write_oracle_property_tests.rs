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
//! writer's decisions. Until the pivot, the only implementation is [`SinglePath`], a stub of
//! today's rule (one representative path: the output edge, the first reader of a bus, Main
//! only). It is red by assertion for the reason the design names: a truly heard application on
//! a path other than the representative one is not written.
//!
//! Form of a test committed red until a later commit (stated in the branch note): `#[should_panic]`
//! with `expected` set to the exact assertion message the design's reason produces, prefixed
//! "RED UNTIL"; a failure for any other reason (another assertion, a different panic) does not
//! match and fails the test. The commit that makes it pass removes the attribute.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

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

impl Decide for SinglePath {
    fn decide(&self, s: &Scenario) -> Outcome {
        let mut o = Outcome::default();
        let mut written = vec![false; s.len as usize];
        for r in 0..s.len {
            let verdict = match SinglePath::delay(s, r) {
                None => Some(Omit::Unrouted),
                Some((_, true)) => Some(Omit::Unsettled),
                Some((d, false)) if s.presented(r + d) => None,
                Some(_) => Some(Omit::Unheard),
            };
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
struct Gen(u64);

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
fn scenario(g: &mut Gen) -> Scenario {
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

/// Runs `cases` generated scenarios through `imp`: the violations by kind, each with its first
/// case and counterexample.
fn property(imp: &dyn Decide, cases: u64) -> Vec<(u64, Violation)> {
    let mut g = Gen(0x9E37_79B9_7F4A_7C15);
    let mut found: Vec<(u64, Violation)> = Vec::new();
    for case in 0..cases {
        let s = scenario(&mut g);
        let truth = run(&s);
        for v in check(&s, &truth, &imp.decide(&s)) {
            if !found.iter().any(|(_, f)| std::mem::discriminant(f) == std::mem::discriminant(&v)) {
                found.push((case, v));
            }
        }
    }
    found
}

/// Asserts the property's verdict for `imp`: structural assertions first (a failure there is a
/// different reason), then should-be-written, then no unjustified omission.
fn assert_property(imp: &dyn Decide) {
    let found = property(imp, 2_000);
    for (case, v) in &found {
        assert!(matches!(v, Violation::HeardNotWritten(_) | Violation::Unjustified(..)), "structural property violated (case {case}): {v}");
    }
    if let Some((case, v)) = found.iter().find(|(_, v)| matches!(v, Violation::HeardNotWritten(_))) {
        panic!("RED UNTIL the pivot (design k, commit 4): {v} (case {case})");
    }
    if let Some((case, v)) = found.first() {
        panic!("RED UNTIL the pivot (design k, commit 4): an unjustified omission: {v} (case {case})");
    }
}

/// The generated property against today's single-path rule: red by assertion until the pivot,
/// because a truly heard application on another path is not written.
#[test]
#[should_panic(expected = "RED UNTIL the pivot (design k, commit 4): a truly heard application was not written")]
fn the_generated_property_holds_for_every_path() {
    assert_property(&SinglePath);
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
    let found = check(&s, &truth, &SinglePath.decide(&s));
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
        assert_eq!(check(&s, &run(&s), &SinglePath.decide(&s)), Vec::new(), "delay {d}");
        s.stop = true;
        s.end = 2_100;
        s.frontier = 2_000;
        assert_eq!(check(&s, &run(&s), &SinglePath.decide(&s)), Vec::new(), "delay {d}, Stop");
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
