//! Allocation probe for ADR 0059 R1-b's paths in the five built-in instruments (Macro Oscillator,
//! Modal Voice, Resonator, Texture Synth, Sampler): admission into the ownership ledger up to its
//! 704 entries and past it (refused starts), the ordinary allowance filled and past it, owned
//! releases at a full allowance, safety controllers with their implied releases, a repeated one
//! whose forwarding is refused, a note-off offset before its note-on, All MIDI Notes Off with
//! starts still queued (cancelled) and voices owed, and Stop (the panic, then the reset): the audio
//! thread's calls neither allocate nor free.
//!
//! The binary installs `transit_rt::testing::CountingAlloc` and counts the test thread only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use transit_dsp::event::{Message, NoteId, PluginEvent};
use transit_dsp::plugins::sampler::{PatchSpec, Sampler};
use transit_dsp::{Plugin, SampleBuffer, SampleSource, create};
use transit_rt::testing::{AllocStats, CountingAlloc, measure};
use transit_sampler_core::patch::{PlayMode, Playback, Zone};
use transit_sampler_core::playhead::{LoopMode, Region};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const BLOCK: usize = 128;

fn ev(message: Message, voice: i32) -> PluginEvent {
    PluginEvent { channel: 0, note_id: voice, message }
}

fn on(key: u8, voice: i32) -> PluginEvent {
    ev(Message::NoteOn { key, velocity: 100, id: NoteId::NONE }, voice)
}

fn off(key: u8, voice: i32) -> PluginEvent {
    ev(Message::NoteOff { key, velocity: 0, id: NoteId::NONE }, voice)
}

fn cc(cc: u8, value: u8) -> PluginEvent {
    ev(Message::Control { cc, value }, -1)
}

fn sampler() -> Box<dyn Plugin> {
    let mut s = Sampler::new();
    s.prepare(48_000.0, BLOCK, 2);
    let mut p = s.enable_core(3);
    let frames = 4_000u64;
    let source: Arc<dyn SampleSource> = Arc::new(SampleBuffer { sample_rate: 48_000.0, channels: vec![vec![0.25; frames as usize]] });
    let region = Region::whole(0, frames).looped(LoopMode::Forward, 100, frames - 100);
    let playback = Playback { mode: PlayMode::Gate, release_ms: 20.0, ..Playback::zone() };
    p.publish(PatchSpec { sources: vec![source], zones: vec![Some(Zone { playback, ..Zone::new(region) })], ..PatchSpec::default() }).unwrap();
    let mut io = vec![vec![0.0f32; BLOCK]; 2];
    s.process(&mut io, BLOCK);
    std::mem::forget(p);
    Box::new(s)
}

/// One round of every R1-b path, block by block.
fn round(p: &mut dyn Plugin, io: &mut [Vec<f32>], r: u32) {
    // The ledger filled, then past it; every owned release, some at a full ordinary allowance.
    for i in 0..704u32 {
        p.event(i % BLOCK as u32, &on((i % 128) as u8, (r * 1_000 + i) as i32));
    }
    assert!(!p.event(0, &on(5, -1)), "a start past the ledger is refused");
    p.process(io, BLOCK);
    for _ in 0..1_025 {
        p.event(0, &ev(Message::PitchBend { value: 9_000 }, -1));
    }
    for i in 0..704u32 {
        assert!(p.event(1, &off((i % 128) as u8, (r * 1_000 + i) as i32)), "owned release {i}");
    }
    p.process(io, BLOCK);
    // Safety controllers with implied releases, a repeated CC 121 at a full allowance.
    for k in [60u8, 64, 67] {
        p.event(0, &on(k, -1));
    }
    p.event(0, &cc(64, 127));
    p.process(io, BLOCK);
    for _ in 0..1_025 {
        p.event(0, &cc(1, 30));
    }
    assert!(p.event(2, &cc(121, 0)));
    assert!(p.event(3, &cc(64, 127)));
    assert!(p.event(4, &cc(121, 0)));
    assert!(p.event(5, &cc(123, 0)));
    assert!(p.event(6, &cc(120, 0)));
    p.process(io, BLOCK);
    // A note-off offset before its note-on; the legacy paths.
    p.event(90, &on(62, -1));
    p.event(10, &off(62, -1));
    p.note_on(3, 70, 90);
    p.midi(4, [0xB0, 64, 127]);
    p.note_off(5, 70);
    p.midi(6, [0xB0, 64, 0]);
    p.process(io, BLOCK);
    // All MIDI Notes Off with a start queued and voices owed, then Stop.
    p.event(0, &on(48, -1));
    p.event(0, &on(52, 7));
    p.event(0, &cc(64, 127));
    p.process(io, BLOCK);
    p.event(100, &on(55, -1));
    p.all_notes_off();
    p.all_notes_off();
    p.process(io, BLOCK);
    p.event(0, &on(57, -1));
    p.process(io, BLOCK);
    p.all_notes_off();
    p.reset();
    p.process(io, BLOCK);
}

#[test]
fn the_built_ins_ledger_paths_allocate_nothing() {
    for id in ["macro_oscillator", "modal_voice", "resonator", "texture_synth", "sampler"] {
        let mut p = if id == "sampler" { sampler() } else { create(id).unwrap() };
        if id != "sampler" {
            p.prepare(48_000.0, BLOCK, 2);
        }
        let mut io = vec![vec![0.0f32; BLOCK]; 2];
        let mut total = AllocStats::default();
        for r in 0..4 {
            let ((), stats) = measure(|| round(&mut *p, &mut io, r));
            total.allocs += stats.allocs;
            total.frees += stats.frees;
            assert!(io.iter().flatten().all(|v| v.is_finite()), "{id}");
        }
        assert!(total.is_zero(), "{id}: {total:?}");
    }
}
