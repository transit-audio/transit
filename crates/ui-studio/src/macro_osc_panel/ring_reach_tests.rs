//! The Macro Oscillator's modulation rings cover the reach of their routes (#653; README, Knob:
//! Modulation ring), headless through the real panel: a source that swings both ways rings both
//! sides of the value, one that runs one way the side of its amount's sign; a via that swings both
//! ways opens both sides; the rows add per side; the ring and the marker use each destination's
//! own scale; and for random routes, knob values and source values within their ranges the marker
//! never leaves the ring.

use super::test_rig::{T, info};
use crate::widgets::knob;
use std::sync::Arc;
use transit_dsp::plugins::macro_osc::matrix::{CURVES, Matrix, NSRC, ROWS, Row, SOURCES, dst, src};
use transit_dsp::{LiveMod, MOD_SLOTS};
use transit_model::TrackId;

/// The sources that swing both ways (the rest run 0..1), written out here rather than read from
/// the code under test.
const BIPOLAR: [usize; 5] = [src::LFO1, src::LFO2, src::KEY, src::PITCH_BEND, src::RANDOM];

/// A headless hub with the instrument's tap for `tr` (the panel switches it on when open).
fn tap(t: &mut T, tr: TrackId) -> Arc<transit_mix::ScopeTap> {
    let hub = Arc::new(transit_mix::ScopeHub::default());
    let tap = Arc::new(transit_mix::ScopeTap::new());
    hub.register(tr, transit_mix::INSTRUMENT_UID, &tap);
    t.app.builtin_editor.hub = Some(hub);
    t.frames(3);
    tap
}

/// Row `n` (1-based) set to `source`, `via`, `dest`, `amount` (percent) and `curve`.
fn route(t: &mut T, tr: TrackId, n: usize, (source, via, dest, amount, curve): (usize, usize, usize, f32, usize)) {
    t.set(tr, &format!("mod{n}_source"), source as f32);
    t.set(tr, &format!("mod{n}_via"), via as f32);
    t.set(tr, &format!("mod{n}_dest"), dest as f32);
    t.set(tr, &format!("mod{n}_amount"), amount);
    t.set(tr, &format!("mod{n}_curve"), curve as f32);
}

fn ring(t: &T, tr: TrackId, param: &str) -> [f32; 2] {
    t.panel(tr).knob(param).unwrap_or_else(|| panic!("a knob for {param}")).knob.mod_deg.unwrap_or_else(|| panic!("{param}: a ring"))
}

fn near(a: [f32; 2], b: [f32; 2]) -> bool {
    (a[0] - b[0]).abs() < 0.01 && (a[1] - b[1]).abs() < 0.01
}

fn degs(lo: f32, hi: f32) -> [f32; 2] {
    [knob::angle(lo), knob::angle(hi)]
}

#[test]
fn every_source_rings_both_sides_or_the_side_of_its_amounts_sign() {
    let (mut t, tr) = T::open();
    t.set(tr, "harmonics", 50.0);
    for (s, name) in SOURCES.iter().enumerate().skip(1) {
        for amount in [40.0f32, -40.0] {
            route(&mut t, tr, 1, (s, 0, dst::HARMONICS, amount, 0));
            let want = if BIPOLAR.contains(&s) {
                degs(0.1, 0.9)
            } else if amount > 0.0 {
                degs(0.5, 0.9)
            } else {
                degs(0.1, 0.5)
            };
            let got = ring(&t, tr, "harmonics");
            assert!(near(got, want), "{name} at {amount}%: ring {got:?}, want {want:?}");
        }
    }
}

#[test]
fn a_via_that_swings_both_ways_opens_both_sides_and_rows_add_per_side() {
    let (mut t, tr) = T::open();
    t.set(tr, "harmonics", 50.0);
    // Velocity scaled by LFO 1: one way times both ways is both ways.
    route(&mut t, tr, 1, (src::VELOCITY, src::LFO1, dst::HARMONICS, 30.0, 0));
    assert!(near(ring(&t, tr, "harmonics"), degs(0.2, 0.8)), "{:?}", ring(&t, tr, "harmonics"));
    // LFO 1 scaled by the mod wheel (one way): still both ways.
    route(&mut t, tr, 1, (src::LFO1, src::MOD_WHEEL, dst::HARMONICS, 30.0, 0));
    assert!(near(ring(&t, tr, "harmonics"), degs(0.2, 0.8)), "{:?}", ring(&t, tr, "harmonics"));
    // LFO 1 at +20% and Velocity at +30%: 0.2 below, 0.5 above.
    route(&mut t, tr, 1, (src::LFO1, 0, dst::HARMONICS, 20.0, 0));
    route(&mut t, tr, 2, (src::VELOCITY, 0, dst::HARMONICS, 30.0, 0));
    assert!(near(ring(&t, tr, "harmonics"), degs(0.3, 1.0)), "{:?}", ring(&t, tr, "harmonics"));
    // An end past a stop rests there.
    t.set(tr, "harmonics", 80.0);
    assert!(near(ring(&t, tr, "harmonics"), degs(0.6, 1.0)), "{:?}", ring(&t, tr, "harmonics"));
}

/// The knob position (0..1) of `v` on parameter `id`, unclamped.
fn norm(id: &str, v: f32) -> f32 {
    let p = info().params.iter().find(|p| p.id == id).unwrap();
    match p.taper {
        transit_dsp::Taper::Log => (v / p.min).ln() / (p.max / p.min).ln(),
        transit_dsp::Taper::Linear => (v - p.min) / (p.max - p.min),
    }
}

/// The newest voice's sums, `now` for each `(destination, sum)`, routed to every destination given.
fn sums(pairs: &[(usize, f32)]) -> LiveMod {
    let mut m = LiveMod::default();
    for (d, x) in pairs {
        m.dests |= 1 << d;
        (m.now[*d], m.lo[*d], m.hi[*d]) = (*x, *x, *x);
    }
    m
}

#[test]
fn the_ring_and_the_marker_use_each_destinations_own_scale() {
    let (mut t, tr) = T::open();
    t.set(tr, "shaper", 1.0);
    let tap = tap(&mut t, tr);
    // (parameter, destination, set value, amount %, the value the amount's full swing reaches)
    let cases: [(&str, usize, f32, f32, f32); 6] = [
        // Pitch: 24 semitones at 100%, so +50% is +12 st, a quarter of the -24..24 knob.
        ("tune", dst::PITCH, 0.0, 50.0, 12.0),
        // Cutoff: 6 octaves at 100%, so +50% is 3 octaves up.
        ("cutoff", dst::CUTOFF, 400.0, 50.0, 3200.0),
        // Filter env amount: 100% at 100%.
        ("filter_env_amount", dst::ENV_AMOUNT, 0.0, 50.0, 50.0),
        // An LFO rate: 4 octaves at 100%.
        ("lfo1_rate", dst::LFO1_RATE, 1.0, 50.0, 4.0),
        // Level: a gain of 1 + sum, so -50% halves it.
        ("level", dst::LEVEL, -12.0, -50.0, -12.0 + 20.0 * 0.5f32.log10()),
        // A macro: the knob's whole travel.
        ("decay", dst::DECAY, 50.0, -25.0, 25.0),
    ];
    for (param, dest, v, amount, reached) in cases {
        t.set(tr, param, v);
        route(&mut t, tr, 1, (src::VELOCITY, 0, dest, amount, 0));
        let (base, end) = (norm(param, v), norm(param, reached));
        let want = degs(base.min(end), base.max(end));
        let got = ring(&t, tr, param);
        assert!(near(got, want), "{param}: ring {got:?}, want {want:?}");
        // The marker at full swing sits at the ring's far end, and at half swing on the same scale.
        let full = amount / 100.0;
        tap.push_live(Some(&sums(&[(dest, full)])));
        t.frames(1);
        let m = t.panel(tr).knob(param).unwrap().knob.marker.unwrap_or_else(|| panic!("{param}: a marker"));
        assert!((m.deg - knob::angle(end)).abs() < 0.01 && !m.clipped, "{param}: marker {} at the reach {}", m.deg, knob::angle(end));
        tap.push_live(None);
        t.frames(1);
    }
    // Two full rows on an LFO rate: the sound clamps the sum at ±1, and so does the ring.
    route(&mut t, tr, 1, (src::VELOCITY, 0, dst::LFO1_RATE, 100.0, 0));
    route(&mut t, tr, 2, (src::VELOCITY, 0, dst::LFO1_RATE, 100.0, 0));
    let want = degs(norm("lfo1_rate", 1.0), norm("lfo1_rate", 16.0));
    assert!(near(ring(&t, tr, "lfo1_rate"), want), "{:?}, want {want:?}", ring(&t, tr, "lfo1_rate"));
    // Level at -100%: silence, past the bottom stop.
    route(&mut t, tr, 2, (0, 0, 0, 0.0, 0));
    route(&mut t, tr, 1, (src::VELOCITY, 0, dst::LEVEL, -100.0, 0));
    assert_eq!(ring(&t, tr, "level")[0], -135.0);
}

/// A small deterministic generator (xorshift), so a failing case can be replayed.
struct Gen(u32);

impl Gen {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 8) as f32 / (1u32 << 24) as f32
    }
    fn below(&mut self, n: usize) -> usize {
        (self.unit() * n as f32) as usize
    }
}

/// The Macro Oscillator's routable knobs (Pan has none).
const KNOBS: [&str; 13] = [
    "tune",
    "harmonics",
    "timbre",
    "morph",
    "decay",
    "level",
    "cutoff",
    "resonance",
    "filter_env_amount",
    "lfo1_rate",
    "lfo2_rate",
    "lfo1_amount",
    "lfo2_amount",
];

/// Source values within their ranges, the ends as often as the inside.
fn values(g: &mut Gen) -> [f32; NSRC] {
    let mut v = [0.0f32; NSRC];
    for (s, x) in v.iter_mut().enumerate().skip(1) {
        let t = match g.next() % 4 {
            0 => 0.0,
            1 => 1.0,
            _ => g.unit(),
        };
        *x = if BIPOLAR.contains(&s) { 2.0 * t - 1.0 } else { t };
    }
    v
}

#[test]
fn for_random_routes_and_source_values_the_marker_stays_inside_the_ring() {
    for ppp in [1.0f32, 1.5] {
        let (mut t, tr) = T::open();
        t.ctx.set_pixels_per_point(ppp);
        t.set(tr, "shaper", 1.0);
        let tap = tap(&mut t, tr);
        let mut g = Gen(0x2545_F491 ^ ppp.to_bits());
        let mut checked = 0;
        for case in 0..12 {
            let n = 1 + g.below(ROWS);
            let mut rows = Vec::new();
            for i in 0..ROWS {
                let r = if i < n {
                    let via = if g.unit() < 0.5 { 0 } else { g.below(NSRC) };
                    (g.below(NSRC), via, 1 + g.below(13), (g.unit() * 200.0 - 100.0).round(), g.below(CURVES.len()))
                } else {
                    (0, 0, 0, 0.0, 0)
                };
                route(&mut t, tr, i + 1, r);
                rows.push(Row { source: r.0, via: r.1, dest: r.2, amount: r.3 / 100.0, curve: r.4 });
            }
            for id in KNOBS {
                let p = info().params.iter().find(|p| p.id == id).unwrap();
                t.set(tr, id, p.from_normalized(g.unit()));
            }
            let m = Matrix::new(rows);
            let (now, a, b) = (m.evaluate(&values(&mut g)), m.evaluate(&values(&mut g)), m.evaluate(&values(&mut g)));
            let mut live = LiveMod::default();
            for d in (0..MOD_SLOTS).filter(|d| m.targets(*d)) {
                live.dests |= 1 << d;
                (live.now[d], live.lo[d], live.hi[d]) = (now[d], a[d].min(b[d]), a[d].max(b[d]));
            }
            tap.push_live(Some(&live));
            t.frames(1);
            let p = t.panel(tr);
            for id in KNOBS {
                let k = &p.knob(id).unwrap_or_else(|| panic!("a knob for {id}")).knob;
                let (Some([lo, hi]), Some(mk)) = (k.mod_deg, k.marker) else { continue };
                let at = format!("{ppp} case {case} {id}: ring {lo}..{hi}");
                assert!(mk.deg >= lo - 1e-3 && mk.deg <= hi + 1e-3, "{at}, marker {}", mk.deg);
                if let Some([a, b]) = mk.sweep_deg {
                    assert!(a >= lo - 1e-3 && b <= hi + 1e-3, "{at}, sweep {a}..{b}");
                }
                checked += 1;
            }
        }
        assert!(checked > 30, "{ppp}: enough markers checked ({checked})");
    }
}
