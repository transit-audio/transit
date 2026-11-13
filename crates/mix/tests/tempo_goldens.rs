//! A render through tempo changes is identical at every block size (ADR 0058 slice G1). Until G1 this
//! file pinned six hashes captured on Windows, one per block size (64, 512, 4096) at two tempos, on a
//! scene with a four-point Volume lane: they differed by block size because the fader read its lane
//! at each block's first and last sample. With the fader evaluated per sample the three renders of
//! each tempo became bit-identical, so the fixture is replaced by this in-process equality, which
//! holds on every platform (the record's instruction for this case).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#[path = "common/tempo_scene.rs"]
mod tempo_scene;
use transit_mix::{MixEngine, render_range};
use transit_model::AutoParam;
use transit_time::Range;

#[test]
fn a_tempo_render_is_identical_at_every_block_size() {
    MixEngine::force_serial(true);
    for bpm in [120.0, 137.0] {
        let mut s = tempo_scene::scene();
        s.tempo.set_tempo(0, bpm).unwrap();
        let tr = &mut s.tracks[0];
        let instrument = tr.instrument.as_mut().unwrap();
        // `level` -6: the level the goldens were captured at, the default before #753.
        for (k, v) in [
            ("level", -6.0),
            ("shaper", 1.0),
            ("lfo2_sync", 1.0),
            ("lfo2_retrigger", 0.0),
            ("mod1_source", 2.0),
            ("mod1_dest", 1.0),
            ("mod1_amount", 25.0),
        ] {
            instrument.params.insert(k.into(), v);
        }
        for (at, value) in [(0, -3.0), (371, -9.0), (4721, -2.0), (22013, -6.0)] {
            tr.lane_mut(&AutoParam::Volume).set_point(at, value);
        }
        let bits = |block: usize| {
            let audio = render_range(&s, Range::new(0, 48000), block);
            assert!(audio.iter().flatten().any(|v| v.abs() > 0.01));
            audio.iter().map(|c| c.iter().map(|v| v.to_bits()).collect::<Vec<u32>>()).collect::<Vec<_>>()
        };
        let reference = bits(64);
        for block in [512, 4096] {
            assert!(bits(block) == reference, "{bpm} bpm: the render at {block}-sample blocks differs from the one at 64");
        }
    }
}
