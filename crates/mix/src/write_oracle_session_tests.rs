//! Scenarios derived from real engine sessions (#614, step 4.0; review of #614 paths, "build
//! scenarios engine-first"): a deterministic generator makes SESSIONS (a writing track playing
//! ramp material through a pure-delay insert, a chain of zero to two latent auxes through buses,
//! the writer reaching the first bus by its output or by a post-fader send, silent tracks whose
//! inserts set the buses' and Main's arrival, a latency-only track whose reported figure moves,
//! an aux skipped by the scheduling seam, compensation on or off, irregular block sizes), renders
//! each through a real `MixEngine`, derives the oracle's `Scenario` from the session as the
//! fixtures do (the compensation rule of `pdc_visit`: an edge waits its summing point's arrival
//! less its strip's), and compares the engine's Main output with the oracle's tags at EVERY output
//! ordinal (`compare_every`). Every edge delay of these scenarios is one the engine realizes; the
//! property generator's arbitrary per-edge delays (0, 5, 64, 300) are not all realizable.
//! A disagreement is a finding, never fixed by bending either side.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::adapter::STUB;
use super::engine::{Fixture, compare_every};
use super::property::Decide;
use super::*;
use crate::Arc;
use transit_model::{Insert, Route, SendSlot, TrackKind};

/// Block sizes the generator draws from (the engine's largest block is the rig's).
const SIZES: [usize; 6] = [17, 64, 96, 128, 200, 256];
const MAX: usize = 256;
const FRAMES: usize = 16_000;

/// One generated session and the scenario derived from it.
struct Case {
    engine: Vec<f32>,
    s: Scenario,
    /// What the case exercises: compensation, chain depth, a send hop, a moving figure, a skip.
    shape: (bool, usize, bool, bool, bool),
}

/// xorshift64*, as the property's generator.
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
    fn pick<T: Copy>(&mut self, v: &[T]) -> T {
        v[self.below(v.len() as u64) as usize]
    }
    fn chance(&mut self, p: u64) -> bool {
        self.next() % 100 < p
    }
}

fn case(g: &mut Rng) -> Case {
    let comp = g.chance(70);
    let mut f = Fixture::new(comp, FRAMES);
    let w = f.track(TrackKind::Audio, true, FRAMES);
    let delta = g.pick(&[0usize, 0, 100, 480]);
    if delta > 0 {
        f.delay(w, delta);
    }
    // The chain: zero to two auxes, each reading its own bus, with a pure delay.
    let depth = g.below(3) as usize;
    let lats: Vec<usize> = (0..depth).map(|_| g.pick(&[0usize, 64, 300])).collect();
    let buses: Vec<transit_model::BusId> = (0..depth).map(|i| f.s.add_bus(&format!("b{i}"), transit_model::ChannelFormat::Mono)).collect();
    let by_send = depth > 0 && g.chance(40);
    {
        let m = &mut f.s.track_mut(w).unwrap().mixer;
        match buses.first() {
            None => m.output = Route::Main,
            Some(&b) if by_send => {
                m.output = Route::None;
                m.sends = vec![Some(SendSlot { level_db: 0.0, ..SendSlot::new(Route::Bus(b)) })];
            }
            Some(&b) => m.output = Route::Bus(b),
        }
    }
    // Silent pads: each feeds a bus of the chain or Main with a pure delay.
    let mut pads: Vec<(Option<usize>, usize)> = Vec::new();
    for _ in 0..g.below(3) {
        let into = if depth > 0 && g.chance(50) { Some(g.below(depth as u64) as usize) } else { None };
        let n = g.pick(&[300usize, 960, 1_200]);
        let p = f.track(TrackKind::Audio, false, FRAMES);
        f.delay(p, n);
        f.s.track_mut(p).unwrap().mixer.output = into.map_or(Route::Main, |i| Route::Bus(buses[i]));
        pads.push((into, n));
    }
    let mut auxes = Vec::new();
    for i in 0..depth {
        let a = f.track(TrackKind::Aux, false, FRAMES);
        let m = &mut f.s.track_mut(a).unwrap().mixer;
        m.input = Route::Bus(buses[i]);
        m.output = if i + 1 < depth { Route::Bus(buses[i + 1]) } else { Route::Main };
        if lats[i] > 0 {
            f.delay(a, lats[i]);
        }
        auxes.push(a);
    }
    // Irregular blocks.
    let mut sizes = Vec::new();
    let mut total = 0;
    while total < 5_000 {
        let b = g.pick(&SIZES);
        sizes.push(b);
        total += b;
    }
    let starts = super::engine::starts_of(&sizes);
    // A latency-only track on Main whose figure moves at block starts after the material arrived.
    let mut moves: Vec<(i64, usize)> = Vec::new();
    if comp && g.chance(40) {
        let first = g.pick(&[0usize, 700, 1_500]);
        moves.push((0, first));
        let at = starts[starts.iter().position(|&s| s >= 2_000).unwrap()];
        moves.push((at, g.pick(&[0usize, 400, 2_000])));
    }
    let figure = Arc::new(std::sync::atomic::AtomicUsize::new(moves.first().map_or(0, |m| m.1)));
    if !moves.is_empty() {
        let p = f.track(TrackKind::Audio, false, FRAMES);
        f.s.track_mut(p).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
        f.fakes.push((p, 0, Box::new(crate::heard_tests::Latent(Arc::clone(&figure)))));
    }
    // An aux skipped by the seam over a run of blocks.
    let skip = (depth > 0 && g.chance(30)).then(|| {
        let i = g.below(depth as u64) as usize;
        let from = 10 + g.below(10) as usize;
        (i, starts[from], starts[from + 1 + g.below(3) as usize])
    });
    let engine = f.render_sizes(MAX, &sizes, |rig, pos| {
        if let Some(&(_, n)) = moves.iter().find(|m| m.0 == pos) {
            figure.store(n, std::sync::atomic::Ordering::Relaxed);
        }
        match skip {
            Some((i, a, b)) if a <= pos && pos < b => {
                let k = rig.eng.plan.as_deref().unwrap().tables.strip_of(auxes[i]).unwrap();
                rig.eng.mute_next_block(&[(k, crate::sched_seam::Mute::Skip)]);
            }
            _ => rig.eng.mutes.clear(),
        }
    });
    // The scenario, by the compensation rule: a strip's own arrival is its input's plus its
    // latency; a bus's and Main's arrival is the largest of their feeders'; an edge waits its
    // target's arrival less its strip's. Without compensation every arrival is 0.
    let at_time = |figure: usize| -> Vec<i64> {
        let c = |x: usize| if comp { x as i64 } else { 0 };
        let mut o = vec![0i64; depth + 1];
        let mut bus = vec![0i64; depth];
        o[0] = c(delta);
        for (i, a) in bus.iter_mut().enumerate() {
            let feeders = pads.iter().filter(|p| p.0 == Some(i)).map(|p| c(p.1));
            *a = feeders.chain(std::iter::once(o[i])).max().unwrap();
            o[i + 1] = *a + c(lats[i]);
        }
        let main = pads.iter().filter(|p| p.0.is_none()).map(|p| c(p.1)).chain([o[depth], c(figure)]).max().unwrap();
        let mut d: Vec<i64> = (0..depth).map(|i| bus[i] - o[i]).collect();
        d.push(main - o[depth]);
        d
    };
    let figures: Vec<(i64, usize)> = if moves.is_empty() { vec![(0, 0)] } else { moves.clone() };
    let mut nodes = Vec::new();
    for hop in 0..=depth {
        let to = if hop < depth { To::Bus(hop) } else { To::Main };
        let mut e = if hop == 0 && by_send { Edge::send(to, 0, false) } else { Edge::out(to, 0) };
        e.delay = figures.iter().map(|&(at, fig)| (at, at_time(fig)[hop])).collect();
        e.delay.dedup_by_key(|x| x.1);
        let mut n = Node::new(hop.checked_sub(1), if hop == 0 { 0 } else { lats[hop - 1] as i64 }, vec![e]);
        if let Some((i, a, b)) = skip
            && hop == i + 1
        {
            n.frozen = vec![(a, b)];
        }
        nodes.push(n);
    }
    let len = engine.len() as i64;
    let mut s = Scenario::new(nodes, len, len);
    s.delta = vec![(0, delta as i64)];
    s.blocks = Blocks::At(starts);
    // The presentation (the oracle's input, not the render's): converter discards and a Stop.
    for _ in 0..g.below(3) {
        let a = g.below(len as u64) as i64;
        s.discards.push((a, a + 1 + g.below(60) as i64));
    }
    if g.chance(30) {
        s.stop = true;
        s.frontier = len - g.below(400) as i64;
    }
    Case { engine, s, shape: (comp, depth, by_send, moves.len() > 1, skip.is_some()) }
}

/// How many sessions the agreement covers.
const CASES: u64 = 300;

/// The sessions whose engine output the comparer cannot read sample for sample, a measured
/// finding (step 4.0, engine-first scenarios): in each, a crossfade starts on the last aux's edge
/// into Main while the other tap reads the silence an upstream skip left, so the oracle carries
/// one application there (its tags are right: the silent tap carries none) and the engine plays
/// that application's material at the crossfade's weight `j / 256`. Tags carry no gain, so the
/// comparer, which reads a one-application sample at full gain, cannot tell this from an error.
const CROSSFADE_FROM_SILENCE: [u64; 3] = [143, 167, 299];

/// The first output ordinal at which a one-application sample is not that application's material
/// at full gain, and the ratio the engine plays there.
fn first_partial(engine: &[f32], s: &Scenario) -> Option<(usize, f64)> {
    let first = engine.iter().position(|&v| v != 0.0)?;
    let gain = f64::from(engine[first + 1] - engine[first]) * 1_048_576.0;
    let mut at = vec![Vec::new(); engine.len()];
    for a in run(s) {
        for &(to, q) in &a.reached {
            if to == To::Main && (q as usize) < engine.len() {
                at[q as usize].push(a.k);
            }
        }
    }
    (0..engine.len()).find_map(|q| match at[q].as_slice() {
        [k] if *k >= 0 => {
            let want = gain * (k + 1) as f64 / 1_048_576.0;
            let y = f64::from(engine[q]);
            ((y - want).abs() > 1e-5 * want).then_some((q, y / want))
        }
        _ => None,
    })
}

/// Every generated session's engine output agrees with the oracle at every output ordinal (no,
/// one or two applications, a crossfade's weight included), but for the cases of
/// [`CROSSFADE_FROM_SILENCE`], whose first difference must be the crossfade-from-silence
/// signature (a one-application sample at an exact weight `j / 256`, `0 < j < 256`), and today's
/// stub, through the adapter, makes no structural error on the derived scenarios (its
/// should-be-written findings there are reported, not asserted: the stub is red until the pivot).
/// Any other disagreement fails with its case number and first output ordinal.
#[test]
fn engine_sessions_agree_with_the_oracle_at_every_output_sample() {
    let mut g = Rng(0x0614_5E55_1095);
    let mut shapes = [0usize; 6];
    let mut samples = [0usize; 3];
    let mut findings: Vec<(u64, Violation)> = Vec::new();
    for n in 0..CASES {
        let c = case(&mut g);
        if CROSSFADE_FROM_SILENCE.contains(&n) {
            let (q, w) = first_partial(&c.engine, &c.s).unwrap_or_else(|| panic!("case {n}: no longer differs"));
            let j = w * 256.0;
            assert!((j - j.round()).abs() < 1e-3 && (1.0..256.0).contains(&j.round()), "case {n}: output {q} at {w}, not a crossfade weight");
            eprintln!("SESSIONS case {n} {:?}: output {q} plays {}/256 of the oracle's one application", c.shape, j.round());
            continue;
        }
        let seen = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| compare_every(&c.engine, &c.s)))
            .unwrap_or_else(|e| panic!("case {n} {:?}: {:?}", c.shape, e.downcast_ref::<String>()));
        (0..3).for_each(|i| samples[i] += seen[i]);
        let (comp, depth, send, moved, skip) = c.shape;
        for (i, on) in [!comp, depth > 0, depth > 1, send, moved, skip].into_iter().enumerate() {
            shapes[i] += usize::from(on);
        }
        for v in check(&c.s, &run(&c.s), &STUB.decide(&c.s)) {
            assert!(matches!(v, Violation::HeardNotWritten(_) | Violation::Unjustified(..)), "case {n}: structural: {v}");
            if !findings.iter().any(|(_, f)| std::mem::discriminant(f) == std::mem::discriminant(&v)) {
                findings.push((n, v));
            }
        }
    }
    eprintln!(
        "SESSIONS {CASES} cases; shapes [comp off, chain, chain of 2, send hop, moving figure, skip] {shapes:?}; output samples [none, one, two] {samples:?}; stub findings {findings:?}"
    );
    assert!(shapes.iter().all(|&k| k >= 15), "every shape is exercised: {shapes:?}");
    assert!(samples[2] > 0, "crossfades are compared");
}
