//! Allocation probe for Multiband Dynamics (ADR 0053 decision 14, slice 2): `process`, `set_param` of
//! every parameter, `reset` and `band_meters` allocate and free nothing, mono and stereo, at 44.1 and
//! 192 kHz, in blocks that are not multiples of the 16-sample control clock.
//!
//! The binary installs `transit_rt::testing::CountingAlloc` and counts the test thread only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use transit_dsp::plugins::multiband::{MULTIBAND_PARAMS, MultibandDynamics};
use transit_dsp::{BandMeters, Plugin};
use transit_rt::testing::{AllocStats, CountingAlloc, measure};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const BLOCK: usize = 250;

#[test]
fn the_multiband_dynamics_callback_allocates_nothing() {
    for (sr, ch) in [(44_100.0f32, 2usize), (192_000.0, 1)] {
        let mut p = MultibandDynamics::new();
        p.prepare(sr, BLOCK, ch);
        let mut io = vec![vec![0.0f32; BLOCK]; ch];
        let mut meters = BandMeters::default();
        let mut phase = 0.0f32;
        let mut total = AllocStats::default();
        for round in 0..(MULTIBAND_PARAMS.len() * 4) {
            for c in io.iter_mut() {
                for (n, x) in c.iter_mut().enumerate() {
                    phase += 0.043;
                    *x = 0.6 * phase.sin() * if (round / 3) % 2 == 0 { 1.0 } else { 0.001 } + if n % 89 == 0 { 0.2 } else { 0.0 };
                }
            }
            let ((), stats) = measure(|| {
                let param = &MULTIBAND_PARAMS[round % MULTIBAND_PARAMS.len()];
                let t = ((round * 7) % 11) as f32 / 10.0;
                assert!(p.set_param(param.id, param.from_normalized(t)));
                if round == MULTIBAND_PARAMS.len() * 2 {
                    p.reset();
                }
                p.process(&mut io, BLOCK);
                assert!(p.band_meters(&mut meters));
                let _ = p.gain_reduction_db();
            });
            total.allocs += stats.allocs;
            total.frees += stats.frees;
        }
        assert_eq!((total.allocs, total.frees), (0, 0), "{sr} Hz, {ch} channels");
    }
}
