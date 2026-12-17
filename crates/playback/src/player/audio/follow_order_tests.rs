//! Clock follow, the rest of slice 3 (ADR 0043 follow amendment item 5.2; the received unit already
//! orders these, `follow/received.rs`): the pending-Start orderings THROUGH THE CALLBACK, on the
//! slice 1 harness (the ingress worker's follower, the callback's slot, `Audio::fill` block by
//! block) and the three device conditions of `follow_join_tests` (48 kHz/256 map; 44.1 kHz
//! nominal, true 45,115 Hz, 128-frame callbacks, map AND entry). A 120 BPM session with the click
//! on, followed at 120.
//!
//! Beat one is the first Clock after the Start, wherever the Start falls against the Clocks; a
//! Start with no Clock plays nothing until its first Clock and is then on phase; a Stop then a
//! Start within one Clock interval stops and starts from the top at the next Clock; a Continue
//! while running changes nothing (item 5.8: it does not restart); a Start, one Clock and a Stop
//! sound at most one click.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow_join_tests::{DEVICES, onsets, run_on, until};
use super::follow_tests::{BASE, Ev, Run};

const PERIOD: f64 = 60e9 / (24.0 * 120.0);
/// A Clock arrives this long after its nominal time.
const ARRIVAL: u64 = 300_000;

/// The nominal time of Clock `k` (0-based, from `BASE`).
fn clock(k: u64) -> u64 {
    BASE + (k as f64 * PERIOD) as u64
}

/// Clocks `0..n` at 120 (none in `silent`, a range of Clock numbers), plus `events` at their times.
fn script(n: u64, silent: std::ops::Range<u64>, events: &[(u64, Ev)]) -> Vec<(u64, Ev)> {
    let mut out: Vec<(u64, Ev)> = (0..n).filter(|k| !silent.contains(k)).map(|k| (clock(k) + ARRIVAL, Ev::Clock)).collect();
    out.extend_from_slice(events);
    out.sort_by_key(|(at, _)| *at);
    out
}

/// Transit's position (Clock ticks from the top) against the master's Clocks since `first` (the
/// arrival of the Clock that is beat one), at the next block's presentation: within half a tick.
fn at_the_masters_position(run: &Run, first: u64, what: &str) {
    let at = run.presented_at(run.next_frame());
    let master = (at as f64 - first as f64) / PERIOD;
    let q = run.slot.rendered().q;
    assert!((q - master).abs() < 0.5, "{what}: transit at tick {q:.2}, the master at {master:.2} since its beat one");
}

/// Every click from output frame `from` until host time `end` lands within 2 ms of a beat (every
/// 24th Clock from `first`), from the second beat (the start's own block begins a fraction of a
/// tick after beat one, so the first click rings from its start, as in `follow_tests`).
fn clicks_on_beats(run: &Run, from: usize, first: u64, end: u64, what: &str) -> usize {
    let got: Vec<u64> =
        onsets(&run.left, from).into_iter().map(|f| run.presented_at(f as u64)).filter(|&t| t < end && t > first + 100_000_000).collect();
    for t in &got {
        let beats = (*t as f64 - first as f64) / (24.0 * PERIOD);
        let off = (beats - beats.round()) * 24.0 * PERIOD;
        assert!(off.abs() < 2_000_000.0, "{what}: a click {:.3} ms from the nearest beat", off / 1e6);
    }
    got.len()
}

/// A Start 1 ms before a Clock, half an interval before it, and 1 ms after the Clock before it:
/// beat one is the first Clock after the Start in each; transit starts once, on phase, at the top.
#[test]
fn beat_one_is_the_first_clock_after_the_start_wherever_the_start_falls() {
    for device in DEVICES {
        for (name, start) in [
            ("1 ms before Clock 48", clock(48) + ARRIVAL - 1_000_000),
            ("between Clocks 47 and 48", clock(47) + ARRIVAL + (PERIOD / 2.0) as u64),
            ("1 ms after Clock 47", clock(47) + ARRIVAL + 1_000_000),
        ] {
            let what = format!("Start {name}, device {device:?}");
            let script = script(400, 0..0, &[(start, Ev::Start)]);
            let first = clock(48) + ARRIVAL;
            let mut run = run_on(device);
            until(&mut run, &script, first);
            assert!(!run.audio.transport.playing, "{what}: started before beat one");
            let from = run.left.len();
            until(&mut run, &script, first + 4_000_000_000);
            assert_eq!(run.audio.follow.starts, 1, "{what}");
            at_the_masters_position(&run, first, &what);
            assert!(clicks_on_beats(&run, from, first, first + 4_000_000_000, &what) >= 7, "{what}: too few clicks");
        }
    }
    super::external::FRAME_NS.set(None);
}

/// A Start with no Clock for a second: nothing plays; at its first Clock transit starts on phase
/// from the top (beat one is that Clock).
#[test]
fn a_start_with_no_clock_plays_nothing_until_its_first_clock_then_on_phase() {
    for device in DEVICES {
        let what = format!("device {device:?}");
        // Clocks 0 to 47, the Start 1 ms after Clock 47, silence for 48 Clock intervals (one
        // second), then Clocks from 96.
        let start = clock(47) + ARRIVAL + 1_000_000;
        let script = script(400, 48..96, &[(start, Ev::Start)]);
        let first = clock(96) + ARRIVAL;
        let mut run = run_on(device);
        until(&mut run, &script, start + 100_000_000);
        while run.presented_at(run.next_frame()) < first {
            run.block(&script, false);
            assert!(!run.audio.transport.playing, "{what}: played with no Clock after the Start");
        }
        let from = run.left.len();
        until(&mut run, &script, first + 3_000_000_000);
        assert_eq!(run.audio.follow.starts, 1, "{what}");
        at_the_masters_position(&run, first, &what);
        assert!(clicks_on_beats(&run, from, first, first + 3_000_000_000, &what) >= 5, "{what}: too few clicks");
    }
    super::external::FRAME_NS.set(None);
}

/// Playing, the master's Stop 2 ms after a Clock and its Start 8 ms later (within one 20.8 ms
/// interval): transit stops, then starts from the top at the next Clock (beat one).
#[test]
fn a_stop_then_a_start_within_one_clock_stops_and_starts_from_the_top_at_the_next_clock() {
    for device in DEVICES {
        let what = format!("device {device:?}");
        let stop = clock(150) + ARRIVAL + 2_000_000;
        let script = script(400, 0..0, &[(clock(24) + ARRIVAL - 1_000_000, Ev::Start), (stop, Ev::Stop), (stop + 8_000_000, Ev::Start)]);
        let first = clock(151) + ARRIVAL;
        let mut run = run_on(device);
        let mut stopped = false;
        while run.presented_at(run.next_frame()) < first + 3_000_000_000 {
            run.block(&script, false);
            let shown = run.presented_at(run.next_frame());
            stopped |= shown > stop && shown < first && !run.audio.transport.playing;
        }
        assert!(stopped, "{what}: the Stop did not stop before the next Clock");
        assert_eq!((run.audio.follow.starts, run.audio.follow.stops), (2, 1), "{what}: (starts, stops)");
        at_the_masters_position(&run, first, &what);
    }
    super::external::FRAME_NS.set(None);
}

/// A Continue while the master runs (no Stop before it) changes nothing: no restart, no stop, no
/// jump; transit stays at the master's position from its Start.
#[test]
fn a_continue_while_running_changes_nothing() {
    for device in DEVICES {
        let what = format!("device {device:?}");
        let script = script(400, 0..0, &[(clock(24) + ARRIVAL - 1_000_000, Ev::Start), (clock(150) + ARRIVAL + 2_000_000, Ev::Continue)]);
        let first = clock(24) + ARRIVAL;
        let mut run = run_on(device);
        until(&mut run, &script, clock(140));
        let from = run.left.len();
        until(&mut run, &script, clock(300));
        assert_eq!((run.audio.follow.starts, run.audio.follow.stops), (1, 0), "{what}: (starts, stops)");
        at_the_masters_position(&run, first, &what);
        clicks_on_beats(&run, from, first, clock(300), &what);
    }
    super::external::FRAME_NS.set(None);
}

/// A Start, one Clock, a Stop 2 ms later: at most one click sounds, and transit is stopped.
#[test]
fn a_start_one_clock_and_a_stop_sound_at_most_one_click() {
    for device in DEVICES {
        let what = format!("device {device:?}");
        let script = script(200, 49..200, &[(clock(48) + ARRIVAL - 1_000_000, Ev::Start), (clock(48) + ARRIVAL + 2_000_000, Ev::Stop)]);
        let mut run = run_on(device);
        until(&mut run, &script, clock(40));
        let from = run.left.len();
        until(&mut run, &script, clock(150));
        assert!(!run.audio.transport.playing, "{what}: playing after the Stop");
        let clicks = onsets(&run.left, from).len();
        assert!(clicks <= 1, "{what}: {clicks} clicks from one Clock");
        assert!(run.audio.follow.starts <= 1 && run.audio.follow.starts == run.audio.follow.stops, "{what}: every start ended");
    }
    super::external::FRAME_NS.set(None);
}
