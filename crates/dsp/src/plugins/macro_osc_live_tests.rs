//! The live modulation the instrument publishes for the panel's knob markers (#653): the matrix
//! sums of the most recently triggered voice still sounding (held or in its tail), now and the span
//! since the host block started; nothing with no route or no voice.

use super::matrix::{NDST, dst, src};
use super::*;

fn inst(voices: usize, params: &[(&str, f32)]) -> MacroOscillator {
    let mut m = MacroOscillator::new();
    m.set_param("voices", (voices - 1) as f32);
    for (k, v) in params {
        assert!(m.set_param(k, *v), "{k}");
    }
    m.prepare(48_000.0, 512, 2);
    m
}

fn route(m: &mut MacroOscillator, row: usize, source: usize, dest: usize, amount: f32) {
    for (f, v) in [("source", source as f32), ("dest", dest as f32), ("amount", amount)] {
        assert!(m.set_param(&format!("mod{row}_{f}"), v), "mod{row}_{f}");
    }
}

fn run(m: &mut MacroOscillator, frames: usize) {
    let mut io = vec![vec![0.0; frames]; 2];
    m.process(&mut io, frames);
}

fn live(m: &MacroOscillator) -> Option<LiveMod> {
    let mut out = LiveMod::default();
    m.live_modulation(&mut out).then_some(out)
}

#[test]
fn a_velocity_route_publishes_the_voices_sum_only_while_it_sounds() {
    let mut m = inst(4, &[("model", 8.0)]);
    m.note_on(0, 60, 100);
    run(&mut m, BLOCK);
    assert_eq!(live(&m), None, "negative control: a voice but no route publishes nothing");
    route(&mut m, 1, src::VELOCITY, dst::TIMBRE, 50.0);
    run(&mut m, BLOCK);
    let l = live(&m).expect("a routed voice sounds");
    assert_eq!(l.dests, 1 << dst::TIMBRE, "only the routed destination");
    let want = 0.5 * (100.0 / 127.0);
    assert_eq!(l.now[dst::TIMBRE], want, "amount times the linear curve of the velocity");
    assert_eq!((l.lo[dst::TIMBRE], l.hi[dst::TIMBRE]), (want, want), "a constant source sweeps nothing");
    assert_eq!(l.now[dst::MORPH], 0.0, "an unrouted destination sums to 0");
    // Released, the tail still plays: the voice is still the one shown.
    m.note_off(0, 60);
    run(&mut m, BLOCK);
    assert_ne!(m.voice_activity() & 0xFFFF, 0, "the tail plays");
    assert!(live(&m).is_some(), "a voice in its tail still shows");
    // Once every voice is idle, nothing.
    run(&mut m, 48_000 * 20);
    assert_eq!(m.voice_activity() & 0xFFFF, 0, "every voice is idle");
    assert_eq!(live(&m), None, "a silent instrument publishes nothing");
}

#[test]
fn the_most_recently_triggered_voice_is_the_one_published() {
    let mut m = inst(4, &[("model", 8.0)]);
    route(&mut m, 1, src::VELOCITY, dst::HARMONICS, 100.0);
    m.note_on(0, 60, 127);
    run(&mut m, BLOCK);
    assert_eq!(live(&m).unwrap().now[dst::HARMONICS], 1.0);
    m.note_on(0, 64, 64);
    run(&mut m, BLOCK);
    assert_eq!(live(&m).unwrap().now[dst::HARMONICS], 64.0 / 127.0, "the newer voice");
    // The newer voice released (in its tail) while the older is held: still the newer one.
    m.note_off(0, 64);
    run(&mut m, BLOCK);
    assert_eq!(live(&m).unwrap().now[dst::HARMONICS], 64.0 / 127.0, "the most recently triggered voice, held or not");
}

#[test]
fn a_fast_lfo_sweeps_a_span_within_the_host_block_and_the_next_block_starts_afresh() {
    let mut m = inst(1, &[("model", 8.0), ("lfo1_rate", 20.0)]);
    route(&mut m, 1, src::LFO1, dst::CUTOFF, 100.0);
    m.note_on(0, 60, 100);
    run(&mut m, 4800);
    let l = live(&m).expect("a routed voice sounds");
    let (now, lo, hi) = (l.now[dst::CUTOFF], l.lo[dst::CUTOFF], l.hi[dst::CUTOFF]);
    assert!(lo <= now && now <= hi, "{lo} <= {now} <= {hi}");
    assert!(hi - lo > 1.0, "two cycles of a full-swing LFO in 0.1 s sweep most of -1..1: {lo}..{hi}");
    // One firmware block later: the span is the last value and the new one only.
    run(&mut m, BLOCK);
    let n = live(&m).unwrap();
    let (a, b) = (now.min(n.now[dst::CUTOFF]), now.max(n.now[dst::CUTOFF]));
    assert_eq!((n.lo[dst::CUTOFF], n.hi[dst::CUTOFF]), (a, b), "the span restarts at the host block's start");
}

#[test]
fn every_routed_destination_carries_its_own_sum() {
    let mut m = inst(2, &[("model", 8.0)]);
    route(&mut m, 1, src::VELOCITY, dst::TIMBRE, 50.0);
    route(&mut m, 2, src::VELOCITY, dst::TIMBRE, 25.0);
    route(&mut m, 3, src::VELOCITY, dst::RESONANCE, -40.0);
    m.note_on(0, 60, 127);
    run(&mut m, BLOCK);
    let l = live(&m).unwrap();
    assert_eq!(l.dests, 1 << dst::TIMBRE | 1 << dst::RESONANCE);
    assert_eq!(l.now[dst::TIMBRE], 0.75, "two rows add");
    assert_eq!(l.now[dst::RESONANCE], -0.4, "a negative amount");
    assert_eq!(NDST, MOD_SLOTS, "every matrix destination has a slot");
}

#[test]
fn reset_forgets_the_published_modulation() {
    let mut m = inst(2, &[("model", 8.0)]);
    route(&mut m, 1, src::VELOCITY, dst::TIMBRE, 50.0);
    m.note_on(0, 60, 127);
    run(&mut m, BLOCK);
    assert!(live(&m).is_some());
    m.reset();
    assert_eq!(live(&m), None);
}
