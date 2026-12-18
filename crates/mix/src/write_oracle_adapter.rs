//! The adapter between a writer and the oracle's property (#614, step 4.0 of the pivot split;
//! review of #614 paths, "the adapter"). A writer is driven block by block over the scenario's
//! own block schedule, each block with the presentation frontier the Player would have published
//! before it (advanced between the blocks of a callback, [`Scenario::frontier_at`]), and reports
//! what it did through a [`Record`]:
//! - every lane point it writes, each call recorded as made, never deduplicated, so that two
//!   writes of one application's point reach the check as [`Violation::Duplicate`];
//! - every decision and every run boundary, in its release order;
//! - one capacity event per increment of a loss counter, with the application range it lost
//!   evidence for, beside the counters themselves as the writer keeps them: a counter that counts
//!   entries (a failed fill counts every held report it drops) needs one event per entry, or the
//!   check names it [`Violation::Uncounted`].
//!
//! Today's single-path stub goes through it; its outcome is identical to the stub's direct form on
//! every scenario the tests use ([`the_adapted_stub_is_the_direct_stub`]).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::property::{Decide, Gen, SinglePath, main_scenario, scenario};
use super::*;

/// One rendered block as the adapter hands it to a writer: render ordinals `[start, end)` and the
/// frontier in effect when it was rendered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) start: i64,
    pub(crate) end: i64,
    pub(crate) frontier: i64,
}

/// The scenario's blocks over its render, in order.
pub(crate) fn blocks(s: &Scenario) -> Vec<Block> {
    let mut v: Vec<Block> = Vec::new();
    for n in 0..s.end {
        if n == 0 || s.blocks.starts(n) {
            if let Some(b) = v.last_mut() {
                b.end = n;
            }
            v.push(Block { start: n, end: s.end, frontier: s.frontier_at(n) });
        }
    }
    v
}

/// What a writer reports, collected into the oracle's [`Outcome`].
#[derive(Debug, Default)]
pub(crate) struct Record {
    out: Outcome,
}

impl Record {
    /// Application `r` decided: written (`None`) or the reason it was not.
    pub(crate) fn decided(&mut self, r: i64, omit: Option<Omit>) {
        self.out.decided.push((r, omit));
    }

    /// One lane point written for application `r` at `at`: every call is kept.
    pub(crate) fn write_point(&mut self, r: i64, at: i64) {
        self.out.points.push((r, at));
    }

    /// A run boundary published: a Start (`true`) or an End at application `r`.
    pub(crate) fn cut(&mut self, start: bool, r: i64) {
        self.out.cuts.push((start, r));
    }

    /// One increment of the writer's loss counter of `kind`, losing evidence for `[a, b)`.
    pub(crate) fn capacity(&mut self, kind: Capacity, range: (i64, i64)) {
        self.out.capacity.push(Event { kind, range });
    }

    /// The writer's loss counters as it keeps them, read after a block (the latest reading stands).
    pub(crate) fn counters(&mut self, counted: &[(Capacity, u64)]) {
        self.out.counted = counted.to_vec();
    }
}

/// A writer the adapter drives.
pub(crate) trait Writer: Default {
    /// One rendered block.
    fn block(&mut self, s: &Scenario, b: Block, rec: &mut Record);
    /// After the last block (the play's end or its Stop).
    fn finish(&mut self, s: &Scenario, rec: &mut Record);
}

/// A writer behind the property's [`Decide`].
pub(crate) struct Adapted<W>(std::marker::PhantomData<W>);

impl<W: Writer> Adapted<W> {
    pub(crate) const fn new() -> Self {
        Adapted(std::marker::PhantomData)
    }
}

impl<W: Writer> Decide for Adapted<W> {
    fn decide(&self, s: &Scenario) -> Outcome {
        let mut w = W::default();
        let mut rec = Record::default();
        for b in blocks(s) {
            w.block(s, b, &mut rec);
        }
        w.finish(s, &mut rec);
        rec.out
    }
}

/// Today's single-path rule as a writer: each application decided in the block that rendered it,
/// the boundaries of what it wrote published at the end.
#[derive(Default)]
pub(crate) struct Stub {
    written: Vec<bool>,
}

impl Writer for Stub {
    fn block(&mut self, s: &Scenario, b: Block, rec: &mut Record) {
        self.written.resize(s.len as usize, false);
        for r in b.start.max(0)..b.end.min(s.len) {
            let verdict = SinglePath::verdict(s, r);
            if verdict.is_none() {
                self.written[r as usize] = true;
                rec.write_point(r, r - value(&s.delta, r));
            }
            rec.decided(r, verdict);
        }
    }

    fn finish(&mut self, s: &Scenario, rec: &mut Record) {
        self.written.resize(s.len as usize, false);
        for c in boundaries(s.len, &self.written) {
            rec.cut(c.0, c.1);
        }
    }
}

/// Today's single-path stub, through the adapter.
pub(crate) const STUB: Adapted<Stub> = Adapted::new();

/// The adapter reproduces today's single-path stub exactly: on every generated scenario of both
/// properties and on the fixtures' scenarios, the adapted stub's outcome equals the direct stub's
/// (decisions, points, cuts, capacity, counters, in order), and both properties' findings are the
/// same.
#[test]
fn the_adapted_stub_is_the_direct_stub() {
    for make in [scenario as fn(&mut Gen) -> Scenario, main_scenario] {
        let mut g = Gen(0x9E37_79B9_7F4A_7C15);
        for case in 0..2_000 {
            let s = make(&mut g);
            let (a, d) = (STUB.decide(&s), SinglePath.decide(&s));
            assert_eq!(format!("{a:?}"), format!("{d:?}"), "case {case}");
        }
        assert_eq!(super::property::property_of(&STUB, 2_000, make), super::property::property_of(&SinglePath, 2_000, make));
    }
    for s in super::property::fixtures() {
        assert_eq!(format!("{:?}", STUB.decide(&s)), format!("{:?}", SinglePath.decide(&s)));
    }
}

/// The blocks the adapter hands a writer follow the scenario's schedule and carry the frontier in
/// effect at each: a regular period, an irregular schedule, and a lagging frontier.
#[test]
fn the_adapter_gives_each_block_its_frontier() {
    let mut s = Scenario::new(vec![Node::new(None, 0, vec![Edge::out(To::Main, 0)])], 300, 250);
    s.blocks = Blocks::Every(100);
    let b = blocks(&s);
    assert_eq!(b.iter().map(|b| (b.start, b.end, b.frontier)).collect::<Vec<_>>(), vec![(0, 100, 0), (100, 200, 100), (200, 300, 200)]);
    s.blocks = Blocks::At(vec![0, 17, 81, 290]);
    s.presenting = vec![(0, 0), (81, 70), (290, 280)];
    let b = blocks(&s);
    assert_eq!(b.iter().map(|b| (b.start, b.end, b.frontier)).collect::<Vec<_>>(), vec![(0, 17, 0), (17, 81, 0), (81, 290, 70), (290, 300, 250)]);
}

/// A writer that loses held reports at one failed fill: application 10 to 12 dropped, its loss
/// counter raised by the entries it dropped (3), and, per `per_entry`, one capacity event per entry
/// or one for the whole fill; everything else written once, or twice when `twice`.
#[derive(Default)]
struct Fill<const PER_ENTRY: bool, const TWICE: bool> {
    written: Vec<bool>,
}

impl<const PER_ENTRY: bool, const TWICE: bool> Writer for Fill<PER_ENTRY, TWICE> {
    fn block(&mut self, s: &Scenario, b: Block, rec: &mut Record) {
        self.written.resize(s.len as usize, false);
        for r in b.start..b.end.min(s.len) {
            if (10..13).contains(&r) {
                rec.decided(r, Some(Omit::Unconfirmed));
                continue;
            }
            rec.decided(r, None);
            rec.write_point(r, r);
            if TWICE && r == 5 {
                rec.write_point(r, r);
            }
            self.written[r as usize] = true;
        }
        if (b.start..b.end).contains(&12) {
            if PER_ENTRY {
                (10..13).for_each(|r| rec.capacity(Capacity::Store, (r, r + 1)));
            } else {
                rec.capacity(Capacity::Store, (10, 13));
            }
        }
        rec.counters(&[(Capacity::Store, if b.end > 12 { 3 } else { 0 })]);
    }

    fn finish(&mut self, s: &Scenario, rec: &mut Record) {
        for c in boundaries(s.len, &self.written) {
            rec.cut(c.0, c.1);
        }
    }
}

/// The adapter carries capacity events per counter increment and every point write as made: a
/// failed fill that drops three entries and reports one event per entry stands in the pressure
/// variant (tables shrunk) and is a violation at the default capacities; one event for the whole
/// fill against a counter that counts entries is miscounted; a point written twice reaches the
/// check twice.
#[test]
fn the_adapter_reports_capacity_per_increment_and_every_point_write() {
    let mut s = Scenario::new(vec![Node::new(None, 0, vec![Edge::out(To::Main, 0)])], 40, 40);
    s.blocks = Blocks::Every(8);
    s.shrunk = true;
    let truth = run(&s);
    assert_eq!(check(&s, &truth, &Adapted::<Fill<true, false>>::new().decide(&s)), Vec::new(), "one event per dropped entry");
    assert_eq!(
        check(&s, &truth, &Adapted::<Fill<false, false>>::new().decide(&s))[0],
        Violation::Uncounted { kind: Capacity::Store, events: 1, counted: 3 },
        "one event for a counter that counts entries"
    );
    assert_eq!(check(&s, &truth, &Adapted::<Fill<true, true>>::new().decide(&s)), vec![Violation::Duplicate(5)], "every write as made");
    s.shrunk = false;
    assert_eq!(
        check(&s, &truth, &Adapted::<Fill<true, false>>::new().decide(&s))[0],
        Violation::CapacityAtDefault { events: 3, counted: 3 },
        "none at the default capacities"
    );
}
