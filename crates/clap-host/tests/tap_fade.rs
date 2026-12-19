//! ADR 0068 decision 2.3 with the host's skip gate (review R1 of audit F08): a block the plug-in is
//! not called for because its instance is held fades every taken output out from its last sample
//! exactly as it fades the main output, and the next processed block fades them back in alike (same
//! length, same curve). The fixture's multi-output plug-in writes `port + 1` into each output port
//! (main 1.0, Snare 2.0, Tom 4.0), so each taken output is its level times the main output's gain,
//! sample for sample. A test binary of its own: holding every live instance would skip the blocks
//! of tests running beside it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use transit_dsp::{OutputTap, Plugin};

mod common;
use common::ports_fixture_dir;

const ID: &str = "clap:org.soundcraft.test.multi-out";
const FRAMES: usize = 256;

/// One block: the main output's left channel, the Snare tap (index 1, mono) and the Tom tap's
/// channels (index 3, stereo).
fn block(p: &mut Box<dyn Plugin>) -> (Vec<f32>, Vec<f32>, Vec<Vec<f32>>) {
    let mut io = vec![vec![0.5f32; FRAMES]; 2];
    let mut taps = vec![OutputTap { index: 1, buf: vec![vec![0.5; FRAMES]] }, OutputTap { index: 3, buf: vec![vec![0.5; FRAMES]; 2] }];
    p.process_outputs(&mut io, &mut taps, FRAMES);
    let tom = taps.pop().unwrap().buf;
    let snare = taps.pop().unwrap().buf.swap_remove(0);
    (io.swap_remove(0), snare, tom)
}

/// Every sample of each taken output is its level times the main output's sample.
fn alike(what: &str, (main, snare, tom): &(Vec<f32>, Vec<f32>, Vec<Vec<f32>>)) {
    for i in 0..FRAMES {
        assert_eq!(snare[i], 2.0 * main[i], "{what}: Snare at {i}");
        for c in tom {
            assert_eq!(c[i], 4.0 * main[i], "{what}: Tom at {i}");
        }
    }
}

#[test]
fn a_held_block_fades_the_taken_outputs_as_it_fades_the_main_output() {
    ports_fixture_dir();
    let mut p = transit_clap_host::create(ID).unwrap();
    p.prepare(48_000.0, FRAMES, 2);
    let first = block(&mut p);
    assert!(first.0.iter().all(|x| *x == 1.0), "the main output plays 1.0: {:?}", &first.0[..4]);
    alike("processed", &first);
    let held = transit_clap_host::while_instances_held(|| block(&mut p));
    // The 2 ms fade at 48 kHz: 96 samples from the last output down, then silence.
    assert_eq!(held.0[0], 1.0, "the fade starts at the last sample");
    assert!(held.0[1..96].iter().all(|x| *x > 0.0 && *x < 1.0) && held.0[96..].iter().all(|x| *x == 0.0), "{:?}", &held.0[90..100]);
    alike("held", &held);
    let back = block(&mut p);
    assert_eq!(back.0[0], 0.0, "the fade back in starts at silence");
    assert!(back.0[96..].iter().all(|x| *x == 1.0), "{:?}", &back.0[90..100]);
    alike("faded back in", &back);
}
