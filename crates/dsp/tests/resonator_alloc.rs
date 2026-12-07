//! Allocation probe for the Resonator instrument (#198 slice 3, ADR 0012 G5): its callback
//! allocates and frees nothing, at a session rate behind the edge converter (44.1 kHz) and at the
//! firmware's own (48 kHz), in host blocks that are not multiples of the firmware's 24-frame block,
//! through notes (chords that queue strums), parameter edits made on the audio thread (every model,
//! every polyphony, the macros, the shaper switched while keys are held, matrix rows), controllers,
//! all-notes-off and a reset.
//!
//! The binary installs `transit_rt::testing::CountingAlloc` and counts the test thread only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use transit_dsp::create;
use transit_rt::testing::{AllocStats, CountingAlloc, measure};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const BLOCK: usize = 250;

#[test]
fn the_resonator_callback_allocates_nothing() {
    for sr in [44_100.0, 48_000.0] {
        let mut p = create("resonator").unwrap();
        p.prepare(sr, BLOCK, 2);
        let mut io = vec![vec![0.0f32; BLOCK]; 2];
        let edits: [(&str, f32); 18] = [
            ("model", 1.0),
            ("polyphony", 0.0),
            ("structure", 80.0),
            ("model", 2.0),
            ("shaper", 1.0),
            ("polyphony", 1.0),
            ("mod1_source", 1.0),
            ("mod1_dest", 3.0),
            ("mod1_amount", 40.0),
            ("model", 3.0),
            ("damping", 95.0),
            ("model", 4.0),
            ("polyphony", 2.0),
            ("shaper", 0.0),
            ("model", 5.0),
            ("spread", 0.0),
            ("tonic", 30.0),
            ("model", 0.0),
        ];
        let mut total = AllocStats::default();
        let rounds = edits.len() * 10;
        for round in 0..rounds {
            let ((), stats) = measure(|| {
                if round % 10 == 0 {
                    let (id, v) = edits[round / 10];
                    assert!(p.set_param(id, v));
                }
                match round % 7 {
                    0 => {
                        // A chord: three strums queue for consecutive blocks.
                        for (i, key) in [48u8, 55, 64].into_iter().enumerate() {
                            p.note_on(i * 3, key + (round % 5) as u8, 90);
                        }
                    }
                    3 => {
                        for key in [48u8, 55, 64] {
                            p.note_off(17, key + ((round - 3) % 5) as u8);
                        }
                        p.midi(40, [0xB0, 1, (round % 128) as u8]);
                        p.midi(41, [0xE0, 0, (round % 128) as u8]);
                    }
                    5 => p.midi(9, [0xB0, 64, if round % 2 == 0 { 127 } else { 0 }]),
                    _ => {}
                }
                if round == rounds / 2 {
                    p.all_notes_off();
                }
                if round == rounds * 3 / 4 {
                    p.reset();
                }
                p.process(&mut io, BLOCK);
                let _ = p.latency();
            });
            total.allocs += stats.allocs;
            total.frees += stats.frees;
            assert!(io.iter().flatten().all(|v| v.is_finite()));
        }
        assert!(total.is_zero(), "{sr} Hz: {total:?}");
    }
}

/// The shaper switched on while a key is held (the crossfade-in path), switched off again under
/// the held key (the fade-out path), then All Notes Off and All Sound Off, all inside the
/// measured window.
#[test]
fn the_shaper_fade_in_and_the_panics_allocate_nothing() {
    for sr in [44_100.0, 48_000.0] {
        let mut p = create("resonator").unwrap();
        p.prepare(sr, BLOCK, 2);
        let mut io = vec![vec![0.0f32; BLOCK]; 2];
        // Warm up with the key held and the shaper off, outside the window.
        p.note_on(0, 60, 100);
        for _ in 0..6 {
            p.process(&mut io, BLOCK);
        }
        let mut total = AllocStats::default();
        for round in 0..40 {
            let ((), stats) = measure(|| {
                match round {
                    2 => assert!(p.set_param("shaper", 1.0)),
                    12 => assert!(p.set_param("shaper", 0.0)),
                    20 => {
                        assert!(p.set_param("shaper", 1.0));
                        p.note_on(4, 64, 100);
                    }
                    28 => p.midi(10, [0xB0, 123, 0]),
                    30 => p.note_on(0, 67, 100),
                    34 => p.midi(10, [0xB0, 120, 0]),
                    _ => {}
                }
                p.process(&mut io, BLOCK);
            });
            total.allocs += stats.allocs;
            total.frees += stats.frees;
            assert!(io.iter().flatten().all(|v| v.is_finite()));
        }
        assert!(total.is_zero(), "{sr} Hz: {total:?}");
    }
}

/// The shaper per voice (#780) with the shaper on, starting at polyphony 4: chords, re-strikes of
/// one key, the pedal, switches while keys are held, every model and every polyphony set in turn
/// (chords struck at each polyphony after a change), matrix rows reading the voice sources (poly
/// aftertouch, release velocity, random), CC 123, CC 120, CC 121 and a reset, all inside the
/// measured window. The schedule steps per 12-round cycle, and counters assert every branch ran.
#[test]
fn the_shaper_per_voice_allocates_nothing() {
    const CONTROLLERS: [u8; 3] = [123, 120, 121];
    // Polyphony choices (1, 2 and 4 voices), in the order they are set: away from 4 first.
    const POLYPHONIES: [usize; 3] = [1, 0, 2];
    for sr in [44_100.0, 48_000.0] {
        let mut p = create("resonator").unwrap();
        for (id, v) in [
            ("shaper", 1.0),
            ("polyphony", 2.0),
            ("amp_release", 6.5),
            ("mod1_source", 9.0),
            ("mod1_dest", 7.0),
            ("mod1_amount", 50.0),
            ("mod2_source", 7.0),
            ("mod2_dest", 12.0),
            ("mod2_amount", 40.0),
            ("mod3_source", 12.0),
            ("mod3_dest", 10.0),
            ("mod3_amount", 30.0),
        ] {
            assert!(p.set_param(id, v));
        }
        p.prepare(sr, BLOCK, 2);
        let mut io = vec![vec![0.0f32; BLOCK]; 2];
        let mut total = AllocStats::default();
        // What ran: models set, polyphonies set, controllers sent, chords struck per polyphony
        // (the choice in force), resets.
        let (mut models, mut polys, mut ccs, mut chords, mut resets) = ([0u32; 6], [0u32; 3], [0u32; 3], [0u32; 3], 0u32);
        let mut switches = [0u32; 2];
        let mut poly = 2usize;
        for round in 0..120 {
            // The cycle: the configuration and controller steps take one value per cycle.
            let cycle = round / 12;
            let ((), stats) = measure(|| {
                match round % 12 {
                    0 => {
                        for (i, key) in [48u8, 52, 55, 59].into_iter().enumerate() {
                            p.note_on(i * 5, key, 70 + (round % 50) as u8);
                        }
                        chords[poly] += 1;
                    }
                    2 => {
                        p.note_on(3, 52, 100);
                        p.midi(4, [0xA0, 52, 90]);
                        p.note_on(9, 52, 60);
                    }
                    4 => p.midi(1, [0xB0, 64, 127]),
                    5 => {
                        for key in [48u8, 52, 55, 59] {
                            p.note_off(7, key);
                        }
                    }
                    6 => p.midi(2, [0xB0, 64, 0]),
                    7 => {
                        // On through the first six cycles (every model, polyphony and controller
                        // meets the shaper on), then off and on again while keys are held.
                        let on = cycle < 6 || cycle % 2 == 1;
                        assert!(p.set_param("shaper", if on { 1.0 } else { 0.0 }));
                        switches[usize::from(on)] += 1;
                    }
                    8 => {
                        let model = cycle % 6;
                        assert!(p.set_param("model", model as f32));
                        models[model] += 1;
                    }
                    9 => {
                        poly = POLYPHONIES[cycle % 3];
                        assert!(p.set_param("polyphony", poly as f32));
                        polys[poly] += 1;
                    }
                    10 => {
                        let c = cycle % 3;
                        p.midi(0, [0xB0, CONTROLLERS[c], 0]);
                        ccs[c] += 1;
                    }
                    _ => {}
                }
                if round == 90 {
                    p.reset();
                    resets += 1;
                }
                p.process(&mut io, BLOCK);
            });
            total.allocs += stats.allocs;
            total.frees += stats.frees;
            assert!(io.iter().flatten().all(|v| v.is_finite()));
        }
        assert!(total.is_zero(), "{sr} Hz: {total:?}");
        // Every claimed branch ran: each model and polyphony set, each controller sent, chords
        // struck at each polyphony (polyphony 4 again after the first change), and the reset.
        assert!(models.iter().all(|n| *n > 0), "{sr} Hz: models set {models:?}");
        assert!(polys.iter().all(|n| *n > 0), "{sr} Hz: polyphonies set {polys:?}");
        assert!(ccs.iter().all(|n| *n > 0), "{sr} Hz: controllers sent {ccs:?}");
        assert!(chords.iter().all(|n| *n > 0) && chords[2] > 1, "{sr} Hz: chords per polyphony {chords:?}");
        assert!(switches.iter().all(|n| *n > 0), "{sr} Hz: shaper off and on {switches:?}");
        assert_eq!(resets, 1, "{sr} Hz: the reset");
    }
}
