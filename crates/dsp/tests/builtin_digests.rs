//! ADR 0059 R1-b's evidence that the built-in instruments play as before: digests of what each of
//! the five built-ins (Macro Oscillator, Modal Voice, Resonator, Texture Synth, Sampler) renders and
//! accepts for 25 playing scenarios, through the real instruments and the `Plugin` API at 48 kHz.
//! Per row: an audio digest (every output sample's bits), a verdict digest (every `event` answer),
//! the refusal count, and a delivery digest: the digest of the instrument's delivery log, the
//! testing seam `Plugin::observe_delivery`. That log lists every event the instrument was handed
//! (the frame it took effect at, its offset in the call, what it is to the ownership ledger with
//! entries named by sequence, and the instrument's own reading of it, identities included where
//! the instrument sees them) and, after each call, the keys held, the keys the pedal keeps and the
//! pedal. It is integers and exact values only, so it is pinned on every platform.
//!
//! - `BASE` was captured at the pre-R1-b commit 23578ae8 and `HEAD` at the R1-b head, both on
//!   Windows 11 x86-64 with rustc 1.99.1 (58cf8f9c3 2026-10-13), with this file's `scenarios` and
//!   `run` unchanged: a `git archive` copy of 23578ae8 with the driver added as a test of
//!   transit-dsp, and the head tree, each run with
//!   `BUILTIN_DIGESTS_OUT=<file> cargo test --locked -p transit-dsp --test builtin_digests`
//!   (the out file lists every row).
//! - `DELIVERY` was captured at the R1-b head only, the same way: the base has no delivery seam,
//!   so the comparison with the base rests on the opt-in audio digests; `DELIVERY` guards future
//!   regressions. `BUILTIN_DELIVERY_LOGS=<directory>` writes every row's log.
//! - Checked by default, on every platform: a render and its delivery log are deterministic within
//!   the process; today's verdict digest and refusal count equal `HEAD`'s (admission is exact
//!   integer logic); today's delivery digest equals `DELIVERY`'s for every row; the two
//!   counterexamples deliver at their frames and the state load is answered as each instrument
//!   should (the named checks below); and the pinned difference between `BASE` and `HEAD` is
//!   exactly `CHANGED`. That last check is historical evidence of what R1-b changed in these
//!   captures: it compares two constants and cannot detect a future regression.
//! - What a panic guarantees here: it cancels queued starts and their dependent pedal values and
//!   settles the releases of what it releases. Other queued events, a queued safety controller
//!   included, keep their frame and can still act after it, as at the base.
//! - Opt-in, on any platform: `BUILTIN_DIGESTS_AUDIO=1 cargo test --locked -p transit-dsp --test
//!   builtin_digests` (the value exactly `1`) also compares today's audio digests with `HEAD`. Not by default: these
//!   renders go through the standard library's `sin`, `tan` and `exp2` (instrument-core's math
//!   under `std`, the resampling kernel's `f64::sin`), whose results are not pinned across
//!   platforms or library versions, so a default comparison could fail with no defect.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// The scenario list is kept as captured at the baseline (one push per scenario).
#![allow(clippy::vec_init_then_push)]

use std::sync::Arc;

use transit_dsp::event::{Message, NoteId, PluginEvent};
use transit_dsp::plugins::sampler::{PatchSpec, Sampler};
use transit_dsp::{Plugin, SampleBuffer, SampleSource, create};
use transit_sampler_core::patch::{PlayMode, Playback, Zone};
use transit_sampler_core::playhead::{LoopMode, Region};

const RATE: f32 = 48_000.0;

#[derive(Clone)]
enum Act {
    Ev(u32, PluginEvent),
    Panic,
    Reset,
    Params,
    StateLoad,
    NoteOn(usize, u8, u8),
    NoteOff(usize, u8),
    Midi(usize, [u8; 3]),
}

fn on(ch: u8, key: u8, vel: u8, id: i32) -> PluginEvent {
    PluginEvent { channel: ch, note_id: id, message: Message::NoteOn { key, velocity: vel, id: NoteId::NONE } }
}
fn off(ch: u8, key: u8, id: i32) -> PluginEvent {
    PluginEvent { channel: ch, note_id: id, message: Message::NoteOff { key, velocity: 0, id: NoteId::NONE } }
}
fn cc(ch: u8, cc: u8, value: u8) -> PluginEvent {
    PluginEvent { channel: ch, note_id: -1, message: Message::Control { cc, value } }
}
fn bend(value: u16) -> PluginEvent {
    PluginEvent { channel: 0, note_id: -1, message: Message::PitchBend { value } }
}

struct Scenario {
    name: &'static str,
    block: usize,
    blocks: usize,
    acts: Vec<(usize, Act)>,
}

fn ev(b: usize, at: u32, e: PluginEvent) -> (usize, Act) {
    (b, Act::Ev(at, e))
}

fn scenarios() -> Vec<Scenario> {
    let mut v = Vec::new();
    v.push(Scenario { name: "single", block: 128, blocks: 120, acts: vec![ev(0, 5, on(0, 60, 100, -1)), ev(30, 17, off(0, 60, -1))] });
    v.push(Scenario { name: "single_odd_block", block: 37, blocks: 400, acts: vec![ev(0, 5, on(0, 60, 100, -1)), ev(100, 17, off(0, 60, -1))] });
    v.push(Scenario {
        name: "chord",
        block: 128,
        blocks: 120,
        acts: vec![
            ev(0, 0, on(0, 60, 100, -1)),
            ev(0, 3, on(0, 64, 90, -1)),
            ev(0, 6, on(0, 67, 80, -1)),
            ev(40, 0, off(0, 60, -1)),
            ev(40, 10, off(0, 64, -1)),
            ev(40, 20, off(0, 67, -1)),
        ],
    });
    v.push(Scenario {
        name: "overlap_anonymous",
        block: 128,
        blocks: 120,
        acts: vec![ev(0, 0, on(0, 60, 100, -1)), ev(10, 4, on(0, 60, 70, -1)), ev(20, 0, off(0, 60, -1)), ev(40, 0, off(0, 60, -1))],
    });
    v.push(Scenario {
        name: "overlap_identified_newer_off_first",
        block: 128,
        blocks: 120,
        acts: vec![ev(0, 0, on(0, 60, 100, 7)), ev(10, 4, on(0, 60, 70, 8)), ev(20, 0, off(0, 60, 8)), ev(40, 0, off(0, 60, 7))],
    });
    v.push(Scenario {
        name: "overlap_identified_older_off_first",
        block: 128,
        blocks: 120,
        acts: vec![ev(0, 0, on(0, 60, 100, 7)), ev(10, 4, on(0, 60, 70, 8)), ev(20, 0, off(0, 60, 7)), ev(40, 0, off(0, 60, 8))],
    });
    v.push(Scenario {
        name: "mix_restrike",
        block: 128,
        blocks: 120,
        // What the mix sends for a re-strike: the old voice's off, then a new voice id.
        acts: vec![ev(0, 0, on(0, 60, 100, 1)), ev(10, 4, off(0, 60, 1)), ev(10, 4, on(0, 60, 70, 2)), ev(40, 0, off(0, 60, 2))],
    });
    v.push(Scenario {
        name: "sustain",
        block: 128,
        blocks: 140,
        acts: vec![
            ev(0, 0, cc(0, 64, 127)),
            ev(2, 0, on(0, 60, 100, -1)),
            ev(10, 0, off(0, 60, -1)),
            ev(15, 0, on(0, 60, 90, -1)),
            ev(20, 0, off(0, 60, -1)),
            ev(25, 0, on(0, 64, 90, -1)),
            ev(30, 0, off(0, 64, -1)),
            ev(35, 0, cc(0, 64, 100)),
            ev(40, 0, cc(0, 64, 0)),
            ev(45, 0, on(0, 67, 90, -1)),
            ev(50, 0, cc(0, 64, 127)),
            ev(55, 0, off(0, 67, -1)),
            ev(70, 0, cc(0, 64, 0)),
        ],
    });
    let mut steal = Vec::new();
    for i in 0..20u8 {
        steal.push(ev(usize::from(i), u32::from(i) * 3, on(0, 40 + i, 60 + i, -1)));
    }
    for i in 0..20u8 {
        steal.push(ev(30 + usize::from(i % 4), u32::from(i), off(0, 40 + i, -1)));
    }
    v.push(Scenario { name: "stealing", block: 128, blocks: 150, acts: steal });
    v.push(Scenario {
        name: "stop_across_tails",
        block: 128,
        blocks: 120,
        acts: vec![
            ev(0, 0, on(0, 60, 100, -1)),
            ev(0, 0, on(0, 64, 100, -1)),
            ev(20, 0, off(0, 60, -1)),
            ev(20, 0, off(0, 64, -1)),
            (22, Act::Panic),
            (22, Act::Reset),
            ev(30, 0, on(0, 67, 100, -1)),
            ev(50, 0, off(0, 67, -1)),
        ],
    });
    v.push(Scenario {
        name: "stop_with_held_notes",
        block: 128,
        blocks: 120,
        acts: vec![
            ev(0, 0, on(0, 60, 100, 3)),
            ev(0, 0, on(0, 64, 100, 4)),
            ev(1, 0, cc(0, 64, 127)),
            ev(20, 0, off(0, 60, 3)),
            ev(20, 0, off(0, 64, 4)),
            ev(20, 0, cc(0, 64, 0)),
            (20, Act::Panic),
            (20, Act::Reset),
            ev(25, 0, on(0, 62, 100, 5)),
            ev(40, 0, off(0, 62, 5)),
        ],
    });
    v.push(Scenario {
        name: "panic",
        block: 128,
        blocks: 120,
        acts: vec![
            ev(0, 0, on(0, 60, 100, -1)),
            ev(0, 0, on(0, 64, 100, -1)),
            ev(1, 0, cc(0, 64, 127)),
            (20, Act::Panic),
            ev(40, 0, on(0, 67, 100, -1)),
            ev(60, 0, off(0, 67, -1)),
            ev(70, 0, off(0, 60, -1)),
            ev(70, 0, off(0, 64, -1)),
            ev(70, 0, cc(0, 64, 0)),
        ],
    });
    v.push(Scenario {
        name: "params_to_midpoints_while_sounding",
        block: 128,
        blocks: 120,
        acts: vec![
            ev(0, 0, on(0, 60, 100, -1)),
            ev(0, 0, on(0, 64, 100, -1)),
            (10, Act::Params),
            ev(30, 0, off(0, 60, -1)),
            ev(30, 0, off(0, 64, -1)),
        ],
    });
    v.push(Scenario {
        name: "safety_controllers",
        block: 128,
        blocks: 140,
        acts: vec![
            ev(0, 0, on(0, 60, 100, -1)),
            ev(0, 0, on(0, 64, 100, -1)),
            ev(0, 0, bend(12_000)),
            ev(0, 0, cc(0, 1, 100)),
            ev(0, 0, cc(0, 64, 127)),
            ev(10, 0, cc(0, 121, 0)),
            ev(20, 0, cc(0, 123, 0)),
            ev(25, 0, on(0, 62, 100, -1)),
            ev(30, 0, cc(0, 120, 0)),
            ev(40, 0, on(0, 65, 100, -1)),
            ev(60, 0, off(0, 65, -1)),
            ev(60, 0, off(0, 62, -1)),
        ],
    });
    v.push(Scenario {
        name: "channels",
        block: 128,
        blocks: 140,
        acts: vec![
            ev(0, 0, on(0, 60, 100, -1)),
            ev(0, 0, on(2, 62, 100, -1)),
            ev(5, 0, cc(3, 64, 127)),
            ev(10, 0, off(1, 60, -1)),
            ev(15, 0, off(2, 62, -1)),
            ev(20, 0, cc(0, 64, 0)),
            ev(30, 0, on(4, 65, 100, -1)),
            ev(40, 0, cc(5, 123, 0)),
            ev(50, 0, off(4, 65, -1)),
            ev(55, 0, off(0, 60, -1)),
        ],
    });
    v.push(Scenario {
        name: "legacy_api",
        block: 128,
        blocks: 120,
        acts: vec![
            (0, Act::NoteOn(0, 60, 100)),
            (0, Act::Midi(0, [0xB0, 64, 127])),
            (10, Act::NoteOff(3, 60)),
            (12, Act::NoteOn(0, 64, 90)),
            (14, Act::Midi(5, [0xE0, 0, 80])),
            (20, Act::Midi(0, [0xB0, 64, 0])),
            (30, Act::NoteOff(0, 64)),
        ],
    });
    v.push(Scenario { name: "velocity_zero_off", block: 128, blocks: 100, acts: vec![ev(0, 0, on(0, 60, 100, -1)), ev(20, 9, on(0, 60, 0, -1))] });
    let mut burst = Vec::new();
    for i in 0..300u32 {
        burst.push(ev(1, i % 128, on(0, 20 + (i % 80) as u8, 50 + (i % 70) as u8, -1)));
    }
    for i in 0..300u32 {
        burst.push(ev(10, i % 128, off(0, 20 + (i % 80) as u8, -1)));
    }
    v.push(Scenario { name: "burst_300", block: 128, blocks: 80, acts: burst });
    // Every voice stolen from key 60 (70 notes held), 60 struck again, ONE note-off of 60, then
    // every other note-off, then the second note-off of 60.
    let mut steal = vec![ev(0, 0, on(0, 60, 100, -1))];
    let keys: Vec<u8> = (40u8..60).chain(61..111).collect();
    for (i, k) in keys.iter().enumerate() {
        steal.push(ev(1 + i / 32, (i % 32) as u32 * 4, on(0, *k, 90, -1)));
    }
    steal.push(ev(5, 0, on(0, 60, 80, -1)));
    steal.push(ev(10, 0, off(0, 60, -1)));
    for (i, k) in keys.iter().enumerate() {
        steal.push(ev(20, i as u32, off(0, *k, -1)));
    }
    steal.push(ev(40, 0, off(0, 60, -1)));
    v.push(Scenario { name: "steal_restrike_single_off", block: 128, blocks: 90, acts: steal });
    let mut distinct = Vec::new();
    for i in 0..80u32 {
        distinct.push(ev(1, i, on(0, 20 + i as u8, 50 + (i % 70) as u8, -1)));
    }
    for i in 0..80u32 {
        distinct.push(ev(10, i, off(0, 20 + i as u8, -1)));
    }
    v.push(Scenario { name: "burst_80_distinct_keys", block: 128, blocks: 80, acts: distinct });
    v.push(Scenario {
        name: "release_before_start_offsets",
        block: 128,
        blocks: 80,
        acts: vec![ev(0, 100, on(0, 60, 100, -1)), ev(0, 50, off(0, 60, -1))],
    });
    let mut cap = Vec::new();
    for i in 0..800u32 {
        cap.push(ev(1, i % 128, on(0, (i % 128) as u8, 90, i as i32)));
    }
    for i in 0..800u32 {
        cap.push(ev(5, i % 128, off(0, (i % 128) as u8, i as i32)));
    }
    v.push(Scenario { name: "capacity_800", block: 128, blocks: 40, acts: cap });
    // A state load while a note sounds (the Texture Synth loads a frozen cloud; the others keep no
    // state, so their load is refused and nothing changes).
    v.push(Scenario {
        name: "state_load_while_sounding",
        block: 128,
        blocks: 100,
        acts: vec![ev(0, 0, on(0, 60, 100, -1)), (10, Act::StateLoad), ev(30, 0, off(0, 60, -1))],
    });
    // A pitch bend queued at frame 100 of the block in which All MIDI Notes Off starts the tails.
    v.push(Scenario {
        name: "panic_bend_in_release_tail",
        block: 128,
        blocks: 80,
        acts: vec![ev(0, 0, on(0, 60, 100, -1)), ev(0, 0, on(0, 64, 100, -1)), ev(20, 100, bend(12_000)), (20, Act::Panic)],
    });
    // A's release queued late, then CC 123, then B of the same key on and off before A's release.
    v.push(Scenario {
        name: "safety_with_queued_release",
        block: 128,
        blocks: 60,
        acts: vec![
            ev(0, 0, on(0, 60, 100, 7)),
            ev(10, 120, off(0, 60, 7)),
            ev(10, 0, cc(0, 123, 0)),
            ev(10, 24, on(0, 60, 90, 8)),
            ev(10, 48, off(0, 60, 8)),
        ],
    });
    v
}

struct Fnv(u64);
impl Fnv {
    fn new() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
    fn u32(&mut self, x: u32) {
        for b in x.to_le_bytes() {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
}

fn source() -> Arc<dyn SampleSource> {
    let data: Vec<f32> = (0..4_000).map(|n| ((n * 7) % 113) as f32 / 113.0 - 0.5).collect();
    Arc::new(SampleBuffer { sample_rate: RATE, channels: vec![data] })
}

fn instrument(id: &str, block: usize) -> Box<dyn Plugin> {
    if id == "sampler" {
        let mut s = Sampler::new();
        s.prepare(RATE, block, 2);
        let mut p = s.enable_core(11);
        let src = source();
        let frames = src.frames() as u64;
        let mut spec = PatchSpec { sources: vec![src], ..PatchSpec::default() };
        let region = Region::whole(0, frames).looped(LoopMode::Forward, 200, frames - 200);
        let playback = Playback { mode: PlayMode::Gate, release_ms: 40.0, ..Playback::zone() };
        spec.zones.push(Some(Zone { playback, ..Zone::new(region) }));
        p.publish(spec).unwrap();
        // The first process adopts the generation.
        let mut io = vec![vec![0.0f32; block]; 2];
        s.process(&mut io, block);
        std::mem::forget(p);
        Box::new(s)
    } else {
        let mut p = create(id).unwrap();
        p.prepare(RATE, block, 2);
        p
    }
}

/// The Texture Synth's frozen state after a held note (the only built-in with a state to load),
/// offered to all five in `state_load_while_sounding`. Required: a missing snapshot fails.
fn frozen_state() -> Vec<u8> {
    let mut t = create("texture_synth").unwrap();
    t.prepare(RATE, 128, 2);
    let mut io = vec![vec![0.0f32; 128]; 2];
    t.event(0, &on(0, 57, 100, -1));
    for _ in 0..80 {
        t.process(&mut io, 128);
    }
    t.set_param("freeze", 1.0);
    for _ in 0..20 {
        t.process(&mut io, 128);
    }
    t.save_state().expect("the Texture Synth's frozen snapshot is available")
}

/// One scenario through one instrument: its audio digest, its verdict digest, its refusals, and
/// its delivery log (what the instrument was handed, with frames, and its state after each call,
/// through the testing seam `Plugin::observe_delivery`).
fn run(id: &str, sc: &Scenario) -> (u64, u64, u32, Vec<String>) {
    let mut p = instrument(id, sc.block);
    p.observe_delivery(true);
    let state = frozen_state();
    let mut io = vec![vec![0.0f32; sc.block]; 2];
    let mut audio = Fnv::new();
    let mut accepted = Fnv::new();
    let mut refused = 0u32;
    for b in 0..sc.blocks {
        for (_, act) in sc.acts.iter().filter(|(at, _)| *at == b) {
            match act {
                Act::Ev(at, e) => {
                    let ok = p.event(*at, e);
                    accepted.u32(u32::from(ok));
                    if !ok {
                        refused += 1;
                    }
                }
                Act::Panic => p.all_notes_off(),
                Act::Reset => p.reset(),
                Act::StateLoad => {
                    // Only the Texture Synth keeps a state; the others refuse it.
                    assert_eq!(p.load_state(&state), id == "texture_synth", "{id}: the state load's answer");
                }
                Act::Params => {
                    for info in p.info().params.iter().take(12) {
                        let mid = (info.min + info.max) * 0.5;
                        p.set_param(info.id, mid);
                    }
                }
                Act::NoteOn(at, k, vel) => p.note_on(*at, *k, *vel),
                Act::NoteOff(at, k) => p.note_off(*at, *k),
                Act::Midi(at, m) => p.midi(*at, *m),
            }
        }
        for c in &mut io {
            c.iter_mut().for_each(|x| *x = 0.0);
        }
        p.process(&mut io, sc.block);
        for c in &io {
            for x in c {
                audio.u32(x.to_bits());
            }
        }
    }
    (audio.0, accepted.0, refused, p.delivery_log())
}

/// The digest of a delivery log (its lines and their order).
fn log_digest(log: &[String]) -> u64 {
    let mut h = Fnv::new();
    for line in log {
        for chunk in line.as_bytes().chunks(4) {
            let mut w = [0u8; 4];
            w[..chunk.len()].copy_from_slice(chunk);
            h.u32(u32::from_le_bytes(w));
        }
        h.u32(0x0A0A_0A0A);
    }
    h.0
}

/// (instrument, scenario, audio digest, verdict digest, refusals) at 23578ae8, before R1-b.
const BASE: &[(&str, &str, u64, u64, u32)] = &[
    ("macro_oscillator", "single", 0x93e0197bd3d40779, 0x29c7dd317360ac35, 0),
    ("macro_oscillator", "single_odd_block", 0x8009199036ebc22d, 0x29c7dd317360ac35, 0),
    ("macro_oscillator", "chord", 0xa3cdad9badf82c61, 0x649ca554fe094455, 0),
    ("macro_oscillator", "overlap_anonymous", 0xe4784d49679cffe1, 0xaf657290f3fef745, 0),
    ("macro_oscillator", "overlap_identified_newer_off_first", 0xe4784d49679cffe1, 0xaf657290f3fef745, 0),
    ("macro_oscillator", "overlap_identified_older_off_first", 0xe4784d49679cffe1, 0xaf657290f3fef745, 0),
    ("macro_oscillator", "mix_restrike", 0xe4784d49679cffe1, 0xaf657290f3fef745, 0),
    ("macro_oscillator", "sustain", 0x0fb216689497c6e5, 0x3f9bb7872042e1c4, 0),
    ("macro_oscillator", "stealing", 0x696c2b92862be39d, 0x81b67dfb340bd465, 0),
    ("macro_oscillator", "stop_across_tails", 0xddac809bce7d7935, 0x649ca554fe094455, 0),
    ("macro_oscillator", "stop_with_held_notes", 0x07dc982b7cdfbec1, 0x40b4c7b1d593d365, 0),
    ("macro_oscillator", "panic", 0x2f2f4bc50e3ebd99, 0x40b4c7b1d593d365, 0),
    ("macro_oscillator", "params_to_midpoints_while_sounding", 0xdb8ecd34f5e474f9, 0xaf657290f3fef745, 0),
    ("macro_oscillator", "safety_controllers", 0x9eea1cabc317e939, 0x9c5fa0bd7fa2b785, 0),
    ("macro_oscillator", "channels", 0x31fd62fac9f23ac9, 0x2d8d2779dbbae475, 0),
    ("macro_oscillator", "legacy_api", 0x96bec71dfbc9e741, 0xcbf29ce484222325, 0),
    ("macro_oscillator", "velocity_zero_off", 0x9af181b555a1a3d9, 0x29c7dd317360ac35, 0),
    ("macro_oscillator", "burst_300", 0xcc930ab417466a99, 0xbf19131eaf73a5e5, 0),
    ("macro_oscillator", "steal_restrike_single_off", 0x0005689e3e446df9, 0xc6bf55d5c15ba7a5, 0),
    ("macro_oscillator", "burst_80_distinct_keys", 0xc503da56d2957139, 0x5dddd09e898ba825, 0),
    ("macro_oscillator", "release_before_start_offsets", 0xc95a39885aa6061d, 0x29c7dd317360ac35, 0),
    ("macro_oscillator", "capacity_800", 0x5bfcc3bc7ddf1741, 0x1373480c772caf94, 33),
    ("macro_oscillator", "state_load_while_sounding", 0x8188dabda1c76ce5, 0x29c7dd317360ac35, 0),
    ("macro_oscillator", "panic_bend_in_release_tail", 0xea600ef5985dc871, 0xde24483a76fbb974, 0),
    ("macro_oscillator", "safety_with_queued_release", 0x37640270978786f1, 0xe513ec437a13fd84, 0),
    ("modal_voice", "single", 0x10dc3d8f6e038031, 0x29c7dd317360ac35, 0),
    ("modal_voice", "single_odd_block", 0xfdd3c5b1162f1156, 0x29c7dd317360ac35, 0),
    ("modal_voice", "chord", 0x87b3a59ea1c8c0f1, 0x649ca554fe094455, 0),
    ("modal_voice", "overlap_anonymous", 0xe350c24f6e10cdbd, 0xaf657290f3fef745, 0),
    ("modal_voice", "overlap_identified_newer_off_first", 0xe350c24f6e10cdbd, 0xaf657290f3fef745, 0),
    ("modal_voice", "overlap_identified_older_off_first", 0xe350c24f6e10cdbd, 0xaf657290f3fef745, 0),
    ("modal_voice", "mix_restrike", 0xe350c24f6e10cdbd, 0xaf657290f3fef745, 0),
    ("modal_voice", "sustain", 0xf9788c2bfe6b3dba, 0x3f9bb7872042e1c4, 0),
    ("modal_voice", "stealing", 0x51c7e8f831454582, 0x81b67dfb340bd465, 0),
    ("modal_voice", "stop_across_tails", 0x1070f8da884cbdca, 0x649ca554fe094455, 0),
    ("modal_voice", "stop_with_held_notes", 0x6a14f4bdb0200ff0, 0x40b4c7b1d593d365, 0),
    ("modal_voice", "panic", 0x83331300c1f0b15e, 0x40b4c7b1d593d365, 0),
    ("modal_voice", "params_to_midpoints_while_sounding", 0xef7485d18cf23b26, 0xaf657290f3fef745, 0),
    ("modal_voice", "safety_controllers", 0x060017b23edb4a8c, 0x9c5fa0bd7fa2b785, 0),
    ("modal_voice", "channels", 0xf96ed09122bdf3f1, 0x2d8d2779dbbae475, 0),
    ("modal_voice", "legacy_api", 0xbe96af5c05b4735b, 0xcbf29ce484222325, 0),
    ("modal_voice", "velocity_zero_off", 0xd3b70ed58ced076a, 0x29c7dd317360ac35, 0),
    ("modal_voice", "burst_300", 0xa95eb4a3d56a08aa, 0xbf19131eaf73a5e5, 0),
    ("modal_voice", "steal_restrike_single_off", 0x628929405ae576e9, 0xc6bf55d5c15ba7a5, 0),
    ("modal_voice", "burst_80_distinct_keys", 0xa69487683056c1fd, 0x5dddd09e898ba825, 0),
    ("modal_voice", "release_before_start_offsets", 0xa76b913b5ab4e321, 0x29c7dd317360ac35, 0),
    ("modal_voice", "capacity_800", 0x2d12bf6dff92f91f, 0x1373480c772caf94, 33),
    ("modal_voice", "state_load_while_sounding", 0xcd80c45e34ec8b5d, 0x29c7dd317360ac35, 0),
    ("modal_voice", "panic_bend_in_release_tail", 0x1fb9dedfcd96d6a9, 0xde24483a76fbb974, 0),
    ("modal_voice", "safety_with_queued_release", 0x31fbdbc5ae9dcbb0, 0xe513ec437a13fd84, 0),
    ("resonator", "single", 0xd2c123858584886d, 0x29c7dd317360ac35, 0),
    ("resonator", "single_odd_block", 0x90f13be83ca81b40, 0x29c7dd317360ac35, 0),
    ("resonator", "chord", 0x6aaba5da89143e57, 0x649ca554fe094455, 0),
    ("resonator", "overlap_anonymous", 0x13e49e272b9d5e18, 0xaf657290f3fef745, 0),
    ("resonator", "overlap_identified_newer_off_first", 0x13e49e272b9d5e18, 0xaf657290f3fef745, 0),
    ("resonator", "overlap_identified_older_off_first", 0x13e49e272b9d5e18, 0xaf657290f3fef745, 0),
    ("resonator", "mix_restrike", 0x13e49e272b9d5e18, 0xaf657290f3fef745, 0),
    ("resonator", "sustain", 0x84f6a841b1f42648, 0x3f9bb7872042e1c4, 0),
    ("resonator", "stealing", 0x2b88d0ceaa066737, 0x81b67dfb340bd465, 0),
    ("resonator", "stop_across_tails", 0x01118addd6c43609, 0x649ca554fe094455, 0),
    ("resonator", "stop_with_held_notes", 0x59d39b0f246438d8, 0x40b4c7b1d593d365, 0),
    ("resonator", "panic", 0xa762029c3e095ff6, 0x40b4c7b1d593d365, 0),
    ("resonator", "params_to_midpoints_while_sounding", 0xffa927c95e4ed72d, 0xaf657290f3fef745, 0),
    ("resonator", "safety_controllers", 0x85a41018a2815558, 0x9c5fa0bd7fa2b785, 0),
    ("resonator", "channels", 0x9113bc430de02c30, 0x2d8d2779dbbae475, 0),
    ("resonator", "legacy_api", 0x943f30bcdf79def4, 0xcbf29ce484222325, 0),
    ("resonator", "velocity_zero_off", 0x111efa34e7d28b3a, 0x29c7dd317360ac35, 0),
    ("resonator", "burst_300", 0x186f1f24177f07fb, 0xbf19131eaf73a5e5, 0),
    ("resonator", "steal_restrike_single_off", 0xd3193f942a3fe6b6, 0xc6bf55d5c15ba7a5, 0),
    ("resonator", "burst_80_distinct_keys", 0xb519d297af18aaf8, 0x5dddd09e898ba825, 0),
    ("resonator", "release_before_start_offsets", 0x4130e4faec3bbed3, 0x29c7dd317360ac35, 0),
    ("resonator", "capacity_800", 0x2a1b4e1f3a1aa92f, 0x1373480c772caf94, 33),
    ("resonator", "state_load_while_sounding", 0x111efa34e7d28b3a, 0x29c7dd317360ac35, 0),
    ("resonator", "panic_bend_in_release_tail", 0x3a94d2fb8ebcb4a8, 0xde24483a76fbb974, 0),
    ("resonator", "safety_with_queued_release", 0xdd27f4a25964bb06, 0xe513ec437a13fd84, 0),
    ("texture_synth", "single", 0x6c6a14324ccee8a4, 0x29c7dd317360ac35, 0),
    ("texture_synth", "single_odd_block", 0x01180d2c17cbbe2b, 0x29c7dd317360ac35, 0),
    ("texture_synth", "chord", 0x7b493292c282787c, 0x649ca554fe094455, 0),
    ("texture_synth", "overlap_anonymous", 0x3cc3fa2eea2aa212, 0xaf657290f3fef745, 0),
    ("texture_synth", "overlap_identified_newer_off_first", 0x3cc3fa2eea2aa212, 0xaf657290f3fef745, 0),
    ("texture_synth", "overlap_identified_older_off_first", 0x3cc3fa2eea2aa212, 0xaf657290f3fef745, 0),
    ("texture_synth", "mix_restrike", 0x3cc3fa2eea2aa212, 0xaf657290f3fef745, 0),
    ("texture_synth", "sustain", 0x782ae1c56be596a2, 0x3f9bb7872042e1c4, 0),
    ("texture_synth", "stealing", 0xda5d94230628cc6f, 0x81b67dfb340bd465, 0),
    ("texture_synth", "stop_across_tails", 0xdbb0be54ed2d8ba5, 0x649ca554fe094455, 0),
    ("texture_synth", "stop_with_held_notes", 0xbe1f66b16d74ad52, 0x40b4c7b1d593d365, 0),
    ("texture_synth", "panic", 0x461eb9038fbe3e69, 0x40b4c7b1d593d365, 0),
    ("texture_synth", "params_to_midpoints_while_sounding", 0x4f9c315dd2e5dab4, 0xaf657290f3fef745, 0),
    ("texture_synth", "safety_controllers", 0xb6f8ea702a8c2cff, 0x9c5fa0bd7fa2b785, 0),
    ("texture_synth", "channels", 0xfd27bcc013e755a1, 0x2d8d2779dbbae475, 0),
    ("texture_synth", "legacy_api", 0x6eeb5c3260ca027e, 0xcbf29ce484222325, 0),
    ("texture_synth", "velocity_zero_off", 0x0b1d8d7005f386b0, 0x29c7dd317360ac35, 0),
    ("texture_synth", "burst_300", 0xe6f35adb91b8697d, 0xbf19131eaf73a5e5, 0),
    ("texture_synth", "steal_restrike_single_off", 0x1f1af8106c0ecee5, 0xc6bf55d5c15ba7a5, 0),
    ("texture_synth", "burst_80_distinct_keys", 0x2dd098a47b5890f4, 0x5dddd09e898ba825, 0),
    ("texture_synth", "release_before_start_offsets", 0x5e4515e2719e8014, 0x29c7dd317360ac35, 0),
    ("texture_synth", "capacity_800", 0xb16e92d5edde85e0, 0x1373480c772caf94, 33),
    ("texture_synth", "state_load_while_sounding", 0xef77f05b9f0fa108, 0x29c7dd317360ac35, 0),
    ("texture_synth", "panic_bend_in_release_tail", 0x0549b54b24aea56f, 0xde24483a76fbb974, 0),
    ("texture_synth", "safety_with_queued_release", 0xd44f6fac0f2aa302, 0xe513ec437a13fd84, 0),
    ("sampler", "single", 0x19e77480613556b9, 0x29c7dd317360ac35, 0),
    ("sampler", "single_odd_block", 0xd4eb021943e349f1, 0x29c7dd317360ac35, 0),
    ("sampler", "chord", 0xc982426cd9293d15, 0x649ca554fe094455, 0),
    ("sampler", "overlap_anonymous", 0x5821281e820c6971, 0xaf657290f3fef745, 0),
    ("sampler", "overlap_identified_newer_off_first", 0x5bddcb2f293625a1, 0xaf657290f3fef745, 0),
    ("sampler", "overlap_identified_older_off_first", 0x5821281e820c6971, 0xaf657290f3fef745, 0),
    ("sampler", "mix_restrike", 0x428c7c422a76ffbd, 0xaf657290f3fef745, 0),
    ("sampler", "sustain", 0xc50e5f1c572d4155, 0x3f9bb7872042e1c4, 0),
    ("sampler", "stealing", 0xccfafae307c87cb9, 0x81b67dfb340bd465, 0),
    ("sampler", "stop_across_tails", 0x837c21006b97c285, 0x649ca554fe094455, 0),
    ("sampler", "stop_with_held_notes", 0xdeff8ae47921721d, 0x40b4c7b1d593d365, 0),
    ("sampler", "panic", 0x89e6dc0588fa4821, 0x40b4c7b1d593d365, 0),
    ("sampler", "params_to_midpoints_while_sounding", 0xd79c902542bb1dd1, 0xaf657290f3fef745, 0),
    ("sampler", "safety_controllers", 0xce007ba3cb2f71d5, 0x9c5fa0bd7fa2b785, 0),
    ("sampler", "channels", 0x8d8407df1dae6499, 0x2d8d2779dbbae475, 0),
    ("sampler", "legacy_api", 0x738c9c690cd3d4bd, 0xcbf29ce484222325, 0),
    ("sampler", "velocity_zero_off", 0xf1ff6e3f21ef2919, 0x29c7dd317360ac35, 0),
    ("sampler", "burst_300", 0x8fda0ccafbb1227d, 0xbf19131eaf73a5e5, 0),
    ("sampler", "steal_restrike_single_off", 0x13bc9ae815d73915, 0xc6bf55d5c15ba7a5, 0),
    ("sampler", "burst_80_distinct_keys", 0x19bc273443b193ad, 0x5dddd09e898ba825, 0),
    ("sampler", "release_before_start_offsets", 0x293152daa25ab1fd, 0x29c7dd317360ac35, 0),
    ("sampler", "capacity_800", 0x8fe8845d58c0039d, 0x1373480c772caf94, 33),
    ("sampler", "state_load_while_sounding", 0xbc6243453aa962ad, 0x29c7dd317360ac35, 0),
    ("sampler", "panic_bend_in_release_tail", 0x5b987adb817f0fb9, 0xde24483a76fbb974, 0),
    ("sampler", "safety_with_queued_release", 0x75b6f76061a86e39, 0xe513ec437a13fd84, 0),
];

/// The same at the R1-b head.
const HEAD: &[(&str, &str, u64, u64, u32)] = &[
    ("macro_oscillator", "single", 0x93e0197bd3d40779, 0x29c7dd317360ac35, 0),
    ("macro_oscillator", "single_odd_block", 0x8009199036ebc22d, 0x29c7dd317360ac35, 0),
    ("macro_oscillator", "chord", 0xa3cdad9badf82c61, 0x649ca554fe094455, 0),
    ("macro_oscillator", "overlap_anonymous", 0xe4784d49679cffe1, 0xaf657290f3fef745, 0),
    ("macro_oscillator", "overlap_identified_newer_off_first", 0xe4784d49679cffe1, 0xaf657290f3fef745, 0),
    ("macro_oscillator", "overlap_identified_older_off_first", 0xe4784d49679cffe1, 0xaf657290f3fef745, 0),
    ("macro_oscillator", "mix_restrike", 0xe4784d49679cffe1, 0xaf657290f3fef745, 0),
    ("macro_oscillator", "sustain", 0x0fb216689497c6e5, 0x3f9bb7872042e1c4, 0),
    ("macro_oscillator", "stealing", 0x696c2b92862be39d, 0x81b67dfb340bd465, 0),
    ("macro_oscillator", "stop_across_tails", 0xddac809bce7d7935, 0x649ca554fe094455, 0),
    ("macro_oscillator", "stop_with_held_notes", 0x07dc982b7cdfbec1, 0x40b4c7b1d593d365, 0),
    ("macro_oscillator", "panic", 0x2f2f4bc50e3ebd99, 0x40b4c7b1d593d365, 0),
    ("macro_oscillator", "params_to_midpoints_while_sounding", 0xdb8ecd34f5e474f9, 0xaf657290f3fef745, 0),
    ("macro_oscillator", "safety_controllers", 0x9eea1cabc317e939, 0x9c5fa0bd7fa2b785, 0),
    ("macro_oscillator", "channels", 0x31fd62fac9f23ac9, 0x2d8d2779dbbae475, 0),
    ("macro_oscillator", "legacy_api", 0x96bec71dfbc9e741, 0xcbf29ce484222325, 0),
    ("macro_oscillator", "velocity_zero_off", 0x9af181b555a1a3d9, 0x29c7dd317360ac35, 0),
    ("macro_oscillator", "burst_300", 0x633f79d3ea332c11, 0xbf19131eaf73a5e5, 0),
    ("macro_oscillator", "steal_restrike_single_off", 0x6bef3620dd4d1041, 0xc6bf55d5c15ba7a5, 0),
    ("macro_oscillator", "burst_80_distinct_keys", 0xc503da56d2957139, 0x5dddd09e898ba825, 0),
    ("macro_oscillator", "release_before_start_offsets", 0xd91d395dae1b2325, 0x29c7dd317360ac35, 0),
    ("macro_oscillator", "capacity_800", 0x5bfcc3bc7ddf1741, 0xddbf03b731b13025, 96),
    ("macro_oscillator", "state_load_while_sounding", 0x8188dabda1c76ce5, 0x29c7dd317360ac35, 0),
    ("macro_oscillator", "panic_bend_in_release_tail", 0xea600ef5985dc871, 0xde24483a76fbb974, 0),
    ("macro_oscillator", "safety_with_queued_release", 0x37640270978786f1, 0xe513ec437a13fd84, 0),
    ("modal_voice", "single", 0x10dc3d8f6e038031, 0x29c7dd317360ac35, 0),
    ("modal_voice", "single_odd_block", 0xfdd3c5b1162f1156, 0x29c7dd317360ac35, 0),
    ("modal_voice", "chord", 0x87b3a59ea1c8c0f1, 0x649ca554fe094455, 0),
    ("modal_voice", "overlap_anonymous", 0xe350c24f6e10cdbd, 0xaf657290f3fef745, 0),
    ("modal_voice", "overlap_identified_newer_off_first", 0xe350c24f6e10cdbd, 0xaf657290f3fef745, 0),
    ("modal_voice", "overlap_identified_older_off_first", 0xe350c24f6e10cdbd, 0xaf657290f3fef745, 0),
    ("modal_voice", "mix_restrike", 0xe350c24f6e10cdbd, 0xaf657290f3fef745, 0),
    ("modal_voice", "sustain", 0xf9788c2bfe6b3dba, 0x3f9bb7872042e1c4, 0),
    ("modal_voice", "stealing", 0x51c7e8f831454582, 0x81b67dfb340bd465, 0),
    ("modal_voice", "stop_across_tails", 0x1070f8da884cbdca, 0x649ca554fe094455, 0),
    ("modal_voice", "stop_with_held_notes", 0x6a14f4bdb0200ff0, 0x40b4c7b1d593d365, 0),
    ("modal_voice", "panic", 0x83331300c1f0b15e, 0x40b4c7b1d593d365, 0),
    ("modal_voice", "params_to_midpoints_while_sounding", 0xef7485d18cf23b26, 0xaf657290f3fef745, 0),
    ("modal_voice", "safety_controllers", 0x060017b23edb4a8c, 0x9c5fa0bd7fa2b785, 0),
    ("modal_voice", "channels", 0xf96ed09122bdf3f1, 0x2d8d2779dbbae475, 0),
    ("modal_voice", "legacy_api", 0xbe96af5c05b4735b, 0xcbf29ce484222325, 0),
    ("modal_voice", "velocity_zero_off", 0xd3b70ed58ced076a, 0x29c7dd317360ac35, 0),
    ("modal_voice", "burst_300", 0xa95eb4a3d56a08aa, 0xbf19131eaf73a5e5, 0),
    ("modal_voice", "steal_restrike_single_off", 0x628929405ae576e9, 0xc6bf55d5c15ba7a5, 0),
    ("modal_voice", "burst_80_distinct_keys", 0xa69487683056c1fd, 0x5dddd09e898ba825, 0),
    ("modal_voice", "release_before_start_offsets", 0x1537fb11b44d23a4, 0x29c7dd317360ac35, 0),
    ("modal_voice", "capacity_800", 0x2d12bf6dff92f91f, 0xddbf03b731b13025, 96),
    ("modal_voice", "state_load_while_sounding", 0xcd80c45e34ec8b5d, 0x29c7dd317360ac35, 0),
    ("modal_voice", "panic_bend_in_release_tail", 0x1fb9dedfcd96d6a9, 0xde24483a76fbb974, 0),
    ("modal_voice", "safety_with_queued_release", 0x31fbdbc5ae9dcbb0, 0xe513ec437a13fd84, 0),
    ("resonator", "single", 0xd2c123858584886d, 0x29c7dd317360ac35, 0),
    ("resonator", "single_odd_block", 0x90f13be83ca81b40, 0x29c7dd317360ac35, 0),
    ("resonator", "chord", 0x6aaba5da89143e57, 0x649ca554fe094455, 0),
    ("resonator", "overlap_anonymous", 0x13e49e272b9d5e18, 0xaf657290f3fef745, 0),
    ("resonator", "overlap_identified_newer_off_first", 0x13e49e272b9d5e18, 0xaf657290f3fef745, 0),
    ("resonator", "overlap_identified_older_off_first", 0x13e49e272b9d5e18, 0xaf657290f3fef745, 0),
    ("resonator", "mix_restrike", 0x13e49e272b9d5e18, 0xaf657290f3fef745, 0),
    ("resonator", "sustain", 0x84f6a841b1f42648, 0x3f9bb7872042e1c4, 0),
    ("resonator", "stealing", 0x2b88d0ceaa066737, 0x81b67dfb340bd465, 0),
    ("resonator", "stop_across_tails", 0x01118addd6c43609, 0x649ca554fe094455, 0),
    ("resonator", "stop_with_held_notes", 0x59d39b0f246438d8, 0x40b4c7b1d593d365, 0),
    ("resonator", "panic", 0xa762029c3e095ff6, 0x40b4c7b1d593d365, 0),
    ("resonator", "params_to_midpoints_while_sounding", 0xffa927c95e4ed72d, 0xaf657290f3fef745, 0),
    ("resonator", "safety_controllers", 0x85a41018a2815558, 0x9c5fa0bd7fa2b785, 0),
    ("resonator", "channels", 0x9113bc430de02c30, 0x2d8d2779dbbae475, 0),
    ("resonator", "legacy_api", 0x943f30bcdf79def4, 0xcbf29ce484222325, 0),
    ("resonator", "velocity_zero_off", 0x111efa34e7d28b3a, 0x29c7dd317360ac35, 0),
    ("resonator", "burst_300", 0x186f1f24177f07fb, 0xbf19131eaf73a5e5, 0),
    ("resonator", "steal_restrike_single_off", 0xd3193f942a3fe6b6, 0xc6bf55d5c15ba7a5, 0),
    ("resonator", "burst_80_distinct_keys", 0xb519d297af18aaf8, 0x5dddd09e898ba825, 0),
    ("resonator", "release_before_start_offsets", 0x4130e4faec3bbed3, 0x29c7dd317360ac35, 0),
    ("resonator", "capacity_800", 0x6a13594caff99ddd, 0xddbf03b731b13025, 96),
    ("resonator", "state_load_while_sounding", 0x111efa34e7d28b3a, 0x29c7dd317360ac35, 0),
    ("resonator", "panic_bend_in_release_tail", 0x3a94d2fb8ebcb4a8, 0xde24483a76fbb974, 0),
    ("resonator", "safety_with_queued_release", 0xdd27f4a25964bb06, 0xe513ec437a13fd84, 0),
    ("texture_synth", "single", 0x6c6a14324ccee8a4, 0x29c7dd317360ac35, 0),
    ("texture_synth", "single_odd_block", 0x01180d2c17cbbe2b, 0x29c7dd317360ac35, 0),
    ("texture_synth", "chord", 0x7b493292c282787c, 0x649ca554fe094455, 0),
    ("texture_synth", "overlap_anonymous", 0x3cc3fa2eea2aa212, 0xaf657290f3fef745, 0),
    ("texture_synth", "overlap_identified_newer_off_first", 0x3cc3fa2eea2aa212, 0xaf657290f3fef745, 0),
    ("texture_synth", "overlap_identified_older_off_first", 0x3cc3fa2eea2aa212, 0xaf657290f3fef745, 0),
    ("texture_synth", "mix_restrike", 0x3cc3fa2eea2aa212, 0xaf657290f3fef745, 0),
    ("texture_synth", "sustain", 0x782ae1c56be596a2, 0x3f9bb7872042e1c4, 0),
    ("texture_synth", "stealing", 0xda5d94230628cc6f, 0x81b67dfb340bd465, 0),
    ("texture_synth", "stop_across_tails", 0xdbb0be54ed2d8ba5, 0x649ca554fe094455, 0),
    ("texture_synth", "stop_with_held_notes", 0xbe1f66b16d74ad52, 0x40b4c7b1d593d365, 0),
    ("texture_synth", "panic", 0x461eb9038fbe3e69, 0x40b4c7b1d593d365, 0),
    ("texture_synth", "params_to_midpoints_while_sounding", 0x4f9c315dd2e5dab4, 0xaf657290f3fef745, 0),
    ("texture_synth", "safety_controllers", 0xb6f8ea702a8c2cff, 0x9c5fa0bd7fa2b785, 0),
    ("texture_synth", "channels", 0xfd27bcc013e755a1, 0x2d8d2779dbbae475, 0),
    ("texture_synth", "legacy_api", 0x6eeb5c3260ca027e, 0xcbf29ce484222325, 0),
    ("texture_synth", "velocity_zero_off", 0x0b1d8d7005f386b0, 0x29c7dd317360ac35, 0),
    ("texture_synth", "burst_300", 0xe6f35adb91b8697d, 0xbf19131eaf73a5e5, 0),
    ("texture_synth", "steal_restrike_single_off", 0x1f1af8106c0ecee5, 0xc6bf55d5c15ba7a5, 0),
    ("texture_synth", "burst_80_distinct_keys", 0x2dd098a47b5890f4, 0x5dddd09e898ba825, 0),
    ("texture_synth", "release_before_start_offsets", 0xd210762e2603276a, 0x29c7dd317360ac35, 0),
    ("texture_synth", "capacity_800", 0xb16e92d5edde85e0, 0xddbf03b731b13025, 96),
    ("texture_synth", "state_load_while_sounding", 0xef77f05b9f0fa108, 0x29c7dd317360ac35, 0),
    ("texture_synth", "panic_bend_in_release_tail", 0x0549b54b24aea56f, 0xde24483a76fbb974, 0),
    ("texture_synth", "safety_with_queued_release", 0xd44f6fac0f2aa302, 0xe513ec437a13fd84, 0),
    ("sampler", "single", 0x19e77480613556b9, 0x29c7dd317360ac35, 0),
    ("sampler", "single_odd_block", 0xd4eb021943e349f1, 0x29c7dd317360ac35, 0),
    ("sampler", "chord", 0xc982426cd9293d15, 0x649ca554fe094455, 0),
    ("sampler", "overlap_anonymous", 0x5821281e820c6971, 0xaf657290f3fef745, 0),
    ("sampler", "overlap_identified_newer_off_first", 0x5bddcb2f293625a1, 0xaf657290f3fef745, 0),
    ("sampler", "overlap_identified_older_off_first", 0x5821281e820c6971, 0xaf657290f3fef745, 0),
    ("sampler", "mix_restrike", 0x428c7c422a76ffbd, 0xaf657290f3fef745, 0),
    ("sampler", "sustain", 0xc50e5f1c572d4155, 0x3f9bb7872042e1c4, 0),
    ("sampler", "stealing", 0xccfafae307c87cb9, 0x81b67dfb340bd465, 0),
    ("sampler", "stop_across_tails", 0x837c21006b97c285, 0x649ca554fe094455, 0),
    ("sampler", "stop_with_held_notes", 0xdeff8ae47921721d, 0x40b4c7b1d593d365, 0),
    ("sampler", "panic", 0x614d821e7a3b0721, 0x40b4c7b1d593d365, 0),
    ("sampler", "params_to_midpoints_while_sounding", 0xd79c902542bb1dd1, 0xaf657290f3fef745, 0),
    ("sampler", "safety_controllers", 0xce007ba3cb2f71d5, 0x9c5fa0bd7fa2b785, 0),
    ("sampler", "channels", 0x8d8407df1dae6499, 0x2d8d2779dbbae475, 0),
    ("sampler", "legacy_api", 0x738c9c690cd3d4bd, 0xcbf29ce484222325, 0),
    ("sampler", "velocity_zero_off", 0xf1ff6e3f21ef2919, 0x29c7dd317360ac35, 0),
    ("sampler", "burst_300", 0xbd447fac40ccc085, 0xbf19131eaf73a5e5, 0),
    ("sampler", "steal_restrike_single_off", 0x854b99d3ca806c99, 0xc6bf55d5c15ba7a5, 0),
    ("sampler", "burst_80_distinct_keys", 0x19bc273443b193ad, 0x5dddd09e898ba825, 0),
    ("sampler", "release_before_start_offsets", 0xd91d395dae1b2325, 0x29c7dd317360ac35, 0),
    ("sampler", "capacity_800", 0x3e690c6996c9b2e5, 0xddbf03b731b13025, 96),
    ("sampler", "state_load_while_sounding", 0xbc6243453aa962ad, 0x29c7dd317360ac35, 0),
    ("sampler", "panic_bend_in_release_tail", 0x5b987adb817f0fb9, 0xde24483a76fbb974, 0),
    ("sampler", "safety_with_queued_release", 0x75b6f76061a86e39, 0xe513ec437a13fd84, 0),
];

/// Where `HEAD` differs from `BASE` in these captures, each for a reason the record gives.
const CHANGED: &[(&str, &str)] = &[
    // Same-key re-strikes after their voice was stolen: an earlier note's late note-off no longer ends the re-struck note (R1-b: stealing and NotePairing self-healing free no reservation).
    ("macro_oscillator", "burst_300"),
    // One note-off after a steal and a re-strike closes the stolen note and leaves the re-struck one held until its own note-off (R1-b, as above).
    ("macro_oscillator", "steal_restrike_single_off"),
    // A note-off offset before its own note-on now reaches the instrument after it, so the note ends instead of hanging (Decision 1).
    ("macro_oscillator", "release_before_start_offsets"),
    // Beyond ADR 0057's bound: starts stop at 704 outstanding entries instead of non-releases at 767 queued events (Decision 1; Decision 6, built-ins).
    ("macro_oscillator", "capacity_800"),
    // A note-off offset before its own note-on now reaches the instrument after it, so the note ends instead of hanging (Decision 1).
    ("modal_voice", "release_before_start_offsets"),
    // Beyond ADR 0057's bound: starts stop at 704 outstanding entries instead of non-releases at 767 queued events (Decision 1; Decision 6, built-ins).
    ("modal_voice", "capacity_800"),
    // Beyond ADR 0057's bound: starts stop at 704 outstanding entries instead of non-releases at 767 queued events (Decision 1; Decision 6, built-ins).
    ("resonator", "capacity_800"),
    // A note-off offset before its own note-on now reaches the instrument after it, so the note ends instead of hanging (Decision 1).
    ("texture_synth", "release_before_start_offsets"),
    // Beyond ADR 0057's bound: starts stop at 704 outstanding entries instead of non-releases at 767 queued events (Decision 1; Decision 6, built-ins).
    ("texture_synth", "capacity_800"),
    // The Sampler's All MIDI Notes Off now releases its owned sustain pedal, which its core's All Notes Off left down (Decision 4).
    ("sampler", "panic"),
    // Same-key re-strikes after their voice was stolen: an earlier note's late note-off no longer ends the re-struck note (R1-b: stealing and NotePairing self-healing free no reservation).
    ("sampler", "burst_300"),
    // One note-off after a steal and a re-strike closes the stolen note and leaves the re-struck one held until its own note-off (R1-b, as above).
    ("sampler", "steal_restrike_single_off"),
    // A note-off offset before its own note-on now reaches the instrument after it, so the note ends instead of hanging (Decision 1).
    ("sampler", "release_before_start_offsets"),
    // Beyond ADR 0057's bound: starts stop at 704 outstanding entries instead of non-releases at 767 queued events (Decision 1; Decision 6, built-ins).
    ("sampler", "capacity_800"),
];

/// (instrument, scenario, delivery-log digest) at the R1-b head, on every platform.
const DELIVERY: &[(&str, &str, u64)] = &[
    ("macro_oscillator", "single", 0x625b3a34f84d511b),
    ("macro_oscillator", "single_odd_block", 0x5d1bbe67ed77c6de),
    ("macro_oscillator", "chord", 0xc95352a49bf19e12),
    ("macro_oscillator", "overlap_anonymous", 0x7c22bbd979a28404),
    ("macro_oscillator", "overlap_identified_newer_off_first", 0x844aa8cb62b7479c),
    ("macro_oscillator", "overlap_identified_older_off_first", 0x7c22bbd979a28404),
    ("macro_oscillator", "mix_restrike", 0x1ead50c4aa500ce4),
    ("macro_oscillator", "sustain", 0xe83e39c272d85481),
    ("macro_oscillator", "stealing", 0x9c54ecc61be06522),
    ("macro_oscillator", "stop_across_tails", 0x937a208a42353e7d),
    ("macro_oscillator", "stop_with_held_notes", 0xb7fda95f2f92c883),
    ("macro_oscillator", "panic", 0xb95467b98c7b2614),
    ("macro_oscillator", "params_to_midpoints_while_sounding", 0x34579357fb74c082),
    ("macro_oscillator", "safety_controllers", 0xf59ef01f5d9f8691),
    ("macro_oscillator", "channels", 0x2555384979a24802),
    ("macro_oscillator", "legacy_api", 0x9da6b98ce587e29c),
    ("macro_oscillator", "velocity_zero_off", 0x71e985d607350032),
    ("macro_oscillator", "burst_300", 0x05aa3770cfcd1600),
    ("macro_oscillator", "steal_restrike_single_off", 0x43e1cc84b8481204),
    ("macro_oscillator", "burst_80_distinct_keys", 0x9e0ce53abe497b47),
    ("macro_oscillator", "release_before_start_offsets", 0xb95bd375f0fad06f),
    ("macro_oscillator", "capacity_800", 0x090be28b954891d9),
    ("macro_oscillator", "state_load_while_sounding", 0x6813d85df06d0329),
    ("macro_oscillator", "panic_bend_in_release_tail", 0x4280bf06cddd9b5c),
    ("macro_oscillator", "safety_with_queued_release", 0xb66dc2a2422f0646),
    ("modal_voice", "single", 0x7cfb9fcf10e5bd7a),
    ("modal_voice", "single_odd_block", 0xc64f215e247f05cf),
    ("modal_voice", "chord", 0x7d746e3513821f1d),
    ("modal_voice", "overlap_anonymous", 0xd657cd218c144a9a),
    ("modal_voice", "overlap_identified_newer_off_first", 0x78c090f8da8cfa1a),
    ("modal_voice", "overlap_identified_older_off_first", 0xd657cd218c144a9a),
    ("modal_voice", "mix_restrike", 0xe912d776ab2fb989),
    ("modal_voice", "sustain", 0xac5e9cfc35fd8d15),
    ("modal_voice", "stealing", 0x5a096c929e8b3f46),
    ("modal_voice", "stop_across_tails", 0x200fd891c16928da),
    ("modal_voice", "stop_with_held_notes", 0xca8e5bb790c0b1b1),
    ("modal_voice", "panic", 0x28a4ec38b8bc234a),
    ("modal_voice", "params_to_midpoints_while_sounding", 0x0c54881854db1496),
    ("modal_voice", "safety_controllers", 0xded4a3c1f52c65a0),
    ("modal_voice", "channels", 0xa6b4216babe8528c),
    ("modal_voice", "legacy_api", 0x360b5f3e9887ff0c),
    ("modal_voice", "velocity_zero_off", 0xad43e0c93ae17dba),
    ("modal_voice", "burst_300", 0xe23c58d1efa6b585),
    ("modal_voice", "steal_restrike_single_off", 0x5b0685631fbe6c8d),
    ("modal_voice", "burst_80_distinct_keys", 0x688b8a1cd8b21e0b),
    ("modal_voice", "release_before_start_offsets", 0x95d0e5bd5c6fc4af),
    ("modal_voice", "capacity_800", 0xa0df694845067390),
    ("modal_voice", "state_load_while_sounding", 0xa8e533647b416c83),
    ("modal_voice", "panic_bend_in_release_tail", 0xd9b30dacaad287e8),
    ("modal_voice", "safety_with_queued_release", 0xf562a93d774d5a74),
    ("resonator", "single", 0xa7ace22847ec1e92),
    ("resonator", "single_odd_block", 0xc3c8ce2f1b13cccb),
    ("resonator", "chord", 0xe466520e1d36791f),
    ("resonator", "overlap_anonymous", 0xcde34b042dc8f314),
    ("resonator", "overlap_identified_newer_off_first", 0x2aa34ddc2b85acc4),
    ("resonator", "overlap_identified_older_off_first", 0xcde34b042dc8f314),
    ("resonator", "mix_restrike", 0xe2f671323af59517),
    ("resonator", "sustain", 0x663f39d3b3de206e),
    ("resonator", "stealing", 0x98c85f7628c089f8),
    ("resonator", "stop_across_tails", 0x81df7ae862f93bb2),
    ("resonator", "stop_with_held_notes", 0x95ad6e3aba8f4b74),
    ("resonator", "panic", 0xe541cab1df59dd2b),
    ("resonator", "params_to_midpoints_while_sounding", 0x34579357fb74c082),
    ("resonator", "safety_controllers", 0x96a6adb69da4d639),
    ("resonator", "channels", 0xc320677ecf153a55),
    ("resonator", "legacy_api", 0xb538f542a641094f),
    ("resonator", "velocity_zero_off", 0x2666be624b9244c1),
    ("resonator", "burst_300", 0x96fd9d4b75ea5518),
    ("resonator", "steal_restrike_single_off", 0x17586f64c4a8cf6a),
    ("resonator", "burst_80_distinct_keys", 0x48feacb1d4a8d8df),
    ("resonator", "release_before_start_offsets", 0x0b8c038bc5b5a9ef),
    ("resonator", "capacity_800", 0x724a9b421fbb5fad),
    ("resonator", "state_load_while_sounding", 0x6813d85df06d0329),
    ("resonator", "panic_bend_in_release_tail", 0x4280bf06cddd9b5c),
    ("resonator", "safety_with_queued_release", 0xc31be1e0cae9b275),
    ("texture_synth", "single", 0x625b3a34f84d511b),
    ("texture_synth", "single_odd_block", 0x5d1bbe67ed77c6de),
    ("texture_synth", "chord", 0xc95352a49bf19e12),
    ("texture_synth", "overlap_anonymous", 0x7c22bbd979a28404),
    ("texture_synth", "overlap_identified_newer_off_first", 0x844aa8cb62b7479c),
    ("texture_synth", "overlap_identified_older_off_first", 0x7c22bbd979a28404),
    ("texture_synth", "mix_restrike", 0x1ead50c4aa500ce4),
    ("texture_synth", "sustain", 0xe83e39c272d85481),
    ("texture_synth", "stealing", 0xe68823d517c82f06),
    ("texture_synth", "stop_across_tails", 0x937a208a42353e7d),
    ("texture_synth", "stop_with_held_notes", 0xb7fda95f2f92c883),
    ("texture_synth", "panic", 0xb95467b98c7b2614),
    ("texture_synth", "params_to_midpoints_while_sounding", 0x34579357fb74c082),
    ("texture_synth", "safety_controllers", 0xf59ef01f5d9f8691),
    ("texture_synth", "channels", 0x2555384979a24802),
    ("texture_synth", "legacy_api", 0x9da6b98ce587e29c),
    ("texture_synth", "velocity_zero_off", 0x71e985d607350032),
    ("texture_synth", "burst_300", 0x51d7105e59843524),
    ("texture_synth", "steal_restrike_single_off", 0xcdce5e07307e3782),
    ("texture_synth", "burst_80_distinct_keys", 0x144f05b9351bf66b),
    ("texture_synth", "release_before_start_offsets", 0xb95bd375f0fad06f),
    ("texture_synth", "capacity_800", 0x7ac87dfd0db319d1),
    ("texture_synth", "state_load_while_sounding", 0xebcc05331946542d),
    ("texture_synth", "panic_bend_in_release_tail", 0x4280bf06cddd9b5c),
    ("texture_synth", "safety_with_queued_release", 0xb66dc2a2422f0646),
    ("sampler", "single", 0x306161841d7ffb49),
    ("sampler", "single_odd_block", 0xd478a279bb57f4f8),
    ("sampler", "chord", 0x408ee8b61a67c2cd),
    ("sampler", "overlap_anonymous", 0xcb94a1dbe94e0548),
    ("sampler", "overlap_identified_newer_off_first", 0x07f0c0f1c4806a74),
    ("sampler", "overlap_identified_older_off_first", 0xcb94a1dbe94e0548),
    ("sampler", "mix_restrike", 0x439c3607db449408),
    ("sampler", "sustain", 0x93c92aedab6c7a01),
    ("sampler", "stealing", 0xf1acdfb28f0a4350),
    ("sampler", "stop_across_tails", 0x49f2fd118d65ea51),
    ("sampler", "stop_with_held_notes", 0xce51328306b9d8a7),
    ("sampler", "panic", 0x346eab105b51fc1c),
    ("sampler", "params_to_midpoints_while_sounding", 0xf768d52992263692),
    ("sampler", "safety_controllers", 0x585d01ae7195744c),
    ("sampler", "channels", 0x70d83be29ac6560d),
    ("sampler", "legacy_api", 0xd84bdec136604bd6),
    ("sampler", "velocity_zero_off", 0xbda77825325a55c3),
    ("sampler", "burst_300", 0xe348a51c9c912351),
    ("sampler", "steal_restrike_single_off", 0x115ab9b1728ebabd),
    ("sampler", "burst_80_distinct_keys", 0xf8f7d32ea166b78b),
    ("sampler", "release_before_start_offsets", 0x7d67648ff7d3b0bf),
    ("sampler", "capacity_800", 0x9ac24edadbad1886),
    ("sampler", "state_load_while_sounding", 0x1fe1f92a2ba20847),
    ("sampler", "panic_bend_in_release_tail", 0xf6e714b4cac536b0),
    ("sampler", "safety_with_queued_release", 0x514ab4ccbb1b37d7),
];

const INSTRUMENTS: [&str; 5] = ["macro_oscillator", "modal_voice", "resonator", "texture_synth", "sampler"];

/// Every row: (instrument, scenario, audio, verdicts, refusals, delivery digest, delivery log).
#[allow(clippy::type_complexity)]
fn all() -> Vec<(String, String, u64, u64, u32, u64, Vec<String>)> {
    let mut out = Vec::new();
    for id in INSTRUMENTS {
        for sc in scenarios() {
            let (a, e, refused, log) = run(id, &sc);
            out.push((id.to_string(), sc.name.to_string(), a, e, refused, log_digest(&log), log));
        }
    }
    out
}

/// The delivery log of one row.
fn log_of<'a>(rows: &'a [(String, String, u64, u64, u32, u64, Vec<String>)], id: &str, scenario: &str) -> &'a [String] {
    rows.iter().find(|r| r.0 == id && r.1 == scenario).map(|r| r.6.as_slice()).unwrap()
}

/// (frame, offset, the rest) of a delivered line, `None` for a state line.
fn parse(line: &str) -> Option<(u64, usize, &str)> {
    let rest = line.strip_prefix("f=")?;
    let (f, rest) = rest.split_once(' ')?;
    let rest = rest.strip_prefix("o=")?;
    let (o, rest) = rest.split_once(' ')?;
    Some((f.parse().ok()?, o.parse().ok()?, rest))
}

/// The held-key bits of the state line logged after the call ending at frame `at`.
fn held_at(log: &[String], at: u64) -> u128 {
    let line = log.iter().find(|l| l.starts_with(&format!("f={at} state "))).unwrap();
    let held = line.split("held=").nth(1).unwrap().split(' ').next().unwrap();
    u128::from_str_radix(held, 16).unwrap()
}

#[test]
fn the_built_ins_play_as_before_except_where_the_record_says() {
    let got = all();
    assert!(got == all(), "a render (and its delivery log) is deterministic");
    if let Some(path) = std::env::var_os("BUILTIN_DIGESTS_OUT") {
        let text: String =
            got.iter().map(|(i, s, a, e, r, d, _)| format!("{i} {s} audio={a:016x} accepted={e:016x} refused={r} delivery={d:016x}\n")).collect();
        std::fs::write(path, text).unwrap();
    }
    if let Some(dir) = std::env::var_os("BUILTIN_DELIVERY_LOGS") {
        for (i, s, .., log) in &got {
            std::fs::write(std::path::Path::new(&dir).join(format!("{i}-{s}.log")), log.join("\n")).unwrap();
        }
    }
    assert_eq!(BASE.len(), INSTRUMENTS.len() * scenarios().len());
    assert_eq!(HEAD.len(), BASE.len());
    // Historical evidence (two constants): what R1-b changed in these captures.
    let mut differ: Vec<(&str, &str)> = BASE.iter().zip(HEAD).filter(|(b, h)| (b.2, b.3, b.4) != (h.2, h.3, h.4)).map(|(b, _)| (b.0, b.1)).collect();
    differ.sort_unstable();
    let mut want = CHANGED.to_vec();
    want.sort_unstable();
    assert_eq!(differ, want, "R1-b changed these captures and no other");
    // Admission is exact on every platform.
    for (g, h) in got.iter().zip(HEAD) {
        assert_eq!((g.0.as_str(), g.1.as_str(), g.3, g.4), (h.0, h.1, h.3, h.4), "today's verdicts and refusals equal HEAD");
    }
    // What each instrument was handed, with frames, and its state after each call: exact on
    // every platform (pinned at HEAD; the base has no delivery seam).
    assert_eq!(DELIVERY.len(), got.len());
    for (g, d) in got.iter().zip(DELIVERY) {
        assert_eq!((g.0.as_str(), g.1.as_str(), g.5), *d, "today's delivery log equals HEAD's");
    }
    the_counterexamples_deliver_at_their_frames(&got);
    the_state_load_is_answered_by_all_five(&got);
    // Audio only on request (see the module docs).
    if std::env::var("BUILTIN_DIGESTS_AUDIO").is_ok_and(|v| v == "1") {
        for (g, h) in got.iter().zip(HEAD) {
            assert_eq!((g.0.as_str(), g.1.as_str(), g.2), (h.0, h.1, h.2), "today's audio equals HEAD");
        }
    }
}

/// `safety_with_queued_release`: B's release (scheduled at frame 48 of block 10, frame 1,328) is
/// delivered at offset 48 and A's late release (offset 120) never is (CC 123 settled it); and
/// `panic_bend_in_release_tail`: the bend is delivered at offset 100 of block 20 (frame 2,660),
/// not at the panic's frame. The frame an instrument applies an event at is its own block
/// boundary at or after the offset (12 frames for the Macro Oscillator, the converter's block for
/// the others, the frame itself for the Sampler).
#[allow(clippy::type_complexity)]
fn the_counterexamples_deliver_at_their_frames(rows: &[(String, String, u64, u64, u32, u64, Vec<String>)]) {
    for id in INSTRUMENTS {
        let log = log_of(rows, id, "safety_with_queued_release");
        let block10: Vec<(u64, usize, &str)> = log.iter().filter_map(|l| parse(l)).filter(|(f, ..)| (1_280..1_408).contains(f)).collect();
        let b_off = block10
            .iter()
            .find(|(_, o, rest)| *o == 48 && rest.starts_with("release#"))
            .unwrap_or_else(|| panic!("{id}: B's release at offset 48: {block10:?}"));
        assert!(b_off.0 >= 1_328, "{id}: B released at its frame, not before: {b_off:?}");
        if id == "sampler" {
            assert_eq!(b_off.0, 1_328, "{id}: B released at frame 1,328 exactly");
        }
        assert!(!block10.iter().any(|(_, o, rest)| *o == 120 && rest.starts_with("release#")), "{id}: A's late release superseded: {block10:?}");
        let log = log_of(rows, id, "panic_bend_in_release_tail");
        let bend = log
            .iter()
            .filter_map(|l| parse(l))
            .find(|(f, _, rest)| (2_560..2_688).contains(f) && rest.contains("end"))
            .unwrap_or_else(|| panic!("{id}: the bend in block 20"));
        assert_eq!(bend.1, 100, "{id}: the bend keeps offset 100: {bend:?}");
        assert!(bend.0 >= 2_660, "{id}: the bend acts at frame 2,660 or the instrument's next boundary: {bend:?}");
        if id == "sampler" {
            assert_eq!(bend.0, 2_660, "{id}: the bend's frame");
        }
    }
}

/// `state_load_while_sounding` (key 60 held from frame 0, the load before block 10, the note-off
/// in block 30): the four that keep no state refuse the load and key 60 is still held after block
/// 10 and released by its own note-off; the Texture Synth's restored path replaces the instance:
/// no key is held after the load, nothing is owned, and the old note's note-off matches nothing
/// (it is never delivered).
#[allow(clippy::type_complexity)]
fn the_state_load_is_answered_by_all_five(rows: &[(String, String, u64, u64, u32, u64, Vec<String>)]) {
    for id in INSTRUMENTS {
        let log = log_of(rows, id, "state_load_while_sounding");
        let held = held_at(log, 11 * 128);
        let releases: Vec<&String> =
            log.iter().filter(|l| parse(l).is_some_and(|(f, _, rest)| f >= 30 * 128 && rest.starts_with("release#"))).collect();
        if id == "texture_synth" {
            assert_eq!(held & (1 << 60), 0, "texture_synth: the restored instance holds no key");
            assert!(releases.is_empty(), "texture_synth: the old note's note-off matches nothing: {releases:?}");
        } else {
            assert_ne!(held & (1 << 60), 0, "{id}: the refused load leaves key 60 held");
            assert_eq!(releases.len(), 1, "{id}: key 60 released by its own note-off: {releases:?}");
            assert_eq!(held_at(log, 31 * 128) & (1 << 60), 0, "{id}: and no longer held");
        }
    }
}
