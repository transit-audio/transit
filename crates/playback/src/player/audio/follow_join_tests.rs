//! Clock follow slice 4, end to end: joining a running master with local Play (ADR 0043 follow
//! amendment 5.8, rig builds only). The slice 1 harness (the ingress worker's follower, the
//! callback's slot, `Audio::fill` block by block, the test's presentation line), the host's Play
//! handed to the callback as the host hands it (`Shared::follow_cycle`'s join request). A 120 BPM
//! session with the click on, followed at 180 and at 60, on a device at its nominal 48 kHz and on
//! the rig's device (44.1 kHz nominal, true 45,115 Hz, 128-frame callbacks, both presentation
//! sources). A join starts on the master's grid where transit would be had it started with the
//! master's Start: every click after it is on a master beat, and its position is the master's.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::Presentation;
use super::follow_tests::{BASE, Ev, Run};
use std::sync::Arc;
use transit_model::Session;
use transit_time::TempoMap;

/// The device conditions every case runs under: (nominal rate, callback frames, true rate,
/// presentation source).
pub(super) const DEVICES: [(u32, usize, f64, Presentation); 3] =
    [(48_000, 256, 48_000.0, Presentation::Map), (44_100, 128, 45_115.0, Presentation::Map), (44_100, 128, 45_115.0, Presentation::Entry)];

/// The bound on a click's presentation against its master beat once settled: 2 ms (the click's
/// settled bound in `follow_tests`).
const BOUND_NS: f64 = 2_000_000.0;

/// A master at `bpm`: Clocks from `BASE` arriving 0.3 ms after their nominal time, the Start 1 ms
/// before the Clock at `start_s` seconds, then `events` (seconds from `BASE`); Clocks for `seconds`.
fn master(bpm: f64, seconds: f64, start_s: f64, events: &[(f64, Ev)]) -> Vec<(u64, Ev)> {
    let period = 60e9 / (24.0 * bpm);
    let mut out = Vec::new();
    let mut t = BASE as f64;
    let mut started = false;
    while t < BASE as f64 + seconds * 1e9 {
        if !started && t >= BASE as f64 + start_s * 1e9 {
            out.push((t as u64 - 1_000_000, Ev::Start));
            started = true;
        }
        out.push((t as u64 + 300_000, Ev::Clock));
        t += period;
    }
    out.extend(events.iter().map(|&(s, e)| (BASE + (s * 1e9) as u64, e)));
    out.sort_by_key(|(at, _)| *at);
    out
}

pub(super) fn run_on(device: (u32, usize, f64, Presentation)) -> Run {
    let (rate, callback, actual, clock) = device;
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    s.edit.click = true;
    let mut run = Run::with_device(clock, s, rate);
    run.callback = callback;
    super::external::FRAME_NS.set(Some(1e9 / actual));
    run
}

/// Renders until the next callback's first frame is presented at or after `to`.
pub(super) fn until(run: &mut Run, script: &[(u64, Ev)], to: u64) {
    while run.presented_at(run.next_frame()) < to {
        run.block(script, false);
    }
}

/// Click onsets (output frames) from output frame `from` on.
pub(super) fn onsets(left: &[f32], from: usize) -> Vec<usize> {
    let (threshold, quiet) = (0.02f32, 400usize);
    let (mut out, mut below) = (Vec::new(), quiet);
    for (f, x) in left.iter().enumerate().skip(from) {
        if x.abs() > threshold {
            if below >= quiet {
                out.push(f);
            }
            below = 0;
        } else {
            below += 1;
        }
    }
    out
}

/// The master's beats (every 24th Clock from the Start's first) as arrival times.
fn beats(script: &[(u64, Ev)], start: u64) -> Vec<u64> {
    script.iter().filter(|(t, e)| *e == Ev::Clock && *t > start).map(|(t, _)| *t).step_by(24).collect()
}

/// Every click from output frame `from` until `end` (host time) lands within the bound of a master
/// beat (10 times the bound before `settled`), and transit's arrangement position at `end` is the
/// master's (its Clocks since the Start's first, within a tick).
fn on_the_masters_grid(run: &Run, script: &[(u64, Ev)], from: usize, end: u64, settled: u64, what: &str) {
    let start = script.iter().find(|(_, e)| *e == Ev::Start).unwrap().0;
    let beats = beats(script, start);
    let got: Vec<u64> = onsets(&run.left, from).into_iter().map(|f| run.presented_at(f as u64)).filter(|&t| t < end).collect();
    assert!(got.len() >= 3, "{what}: {} clicks after the join", got.len());
    for t in &got {
        let nearest = beats.iter().map(|b| *t as f64 - *b as f64).fold(f64::INFINITY, |a, e| if e.abs() < a.abs() { e } else { a });
        let bound = if *t >= settled { BOUND_NS } else { 10.0 * BOUND_NS };
        assert!(nearest.abs() < bound, "{what}: a click {:.3} ms from the master's nearest beat", nearest / 1e6);
    }
    // The position: transit's q (Clock ticks from the top) against the master's Clocks since its
    // first, at the presentation of the next block.
    let first = script.iter().find(|(t, e)| *e == Ev::Clock && *t > start).unwrap().0;
    let period = script.iter().filter(|(t, e)| *e == Ev::Clock && *t > start).nth(1).unwrap().0 - first;
    let at = run.presented_at(run.next_frame());
    let master = (at as f64 - first as f64) / period as f64;
    let q = run.slot.rendered().q;
    assert!((q - master).abs() < 1.0, "{what}: transit at tick {q:.2}, the master at {master:.2} (the join is not on its position)");
}

/// `a_local_play_joins_a_running_master_on_its_grid`: (1) following begins while the master runs
/// from a Start the follower saw: transit does not start by itself; a local Play starts it on the
/// master's grid at the master's position. (2) Transit's own Stop stops it and it stays stopped
/// while the master runs on; a local Play joins again, on the grid at the master's position.
/// (3) The master's Stop then Start: transit starts from the top with it.
#[test]
fn a_local_play_joins_a_running_master_on_its_grid() {
    for bpm in [180.0, 60.0] {
        for device in DEVICES {
            joins(bpm, device);
        }
    }
    super::external::FRAME_NS.set(None);
}

fn joins(bpm: f64, device: (u32, usize, f64, Presentation)) {
    let what = format!("{bpm} BPM, device {device:?}");
    let script = master(bpm, 16.0, 0.5, &[(13.0, Ev::Stop), (13.5, Ev::Start)]);
    let mut run = run_on(device);
    // (1) Following begins at 2 s, the master running since 0.5 s: the callback follows nothing
    // before (the follower saw the Start), then the slot.
    let slot = Arc::clone(&run.slot);
    run.audio.set_follow(None);
    until(&mut run, &script, BASE + 2_000_000_000);
    run.audio.set_follow(Some(slot));
    until(&mut run, &script, BASE + 3_000_000_000);
    assert!(!run.audio.transport.playing, "{what}: transit started by itself on a master already running (no auto-join)");
    assert_eq!(run.audio.follow.starts, 0, "{what}: a start without a Play");
    run.audio.shared.follow_cycle.request_join();
    let from = run.left.len();
    until(&mut run, &script, BASE + 7_000_000_000);
    assert_eq!(run.audio.follow.starts, 1, "{what}: the local Play did not join the running master");
    on_the_masters_grid(&run, &script, from, BASE + 7_000_000_000, BASE + 5_500_000_000, &format!("{what}, join at following's start"));
    // (2) Transit's own Stop: stopped, and it stays stopped while the master runs on.
    run.control.stop().unwrap();
    until(&mut run, &script, BASE + 8_000_000_000);
    assert!(!run.audio.transport.playing, "{what}: the local Stop did not stop");
    until(&mut run, &script, BASE + 9_000_000_000);
    assert!(!run.audio.transport.playing, "{what}: transit restarted by itself after its own Stop");
    run.audio.shared.follow_cycle.request_join();
    let from = run.left.len();
    until(&mut run, &script, BASE + 12_900_000_000);
    assert_eq!(run.audio.follow.starts, 2, "{what}: the local Play after a local Stop did not join");
    on_the_masters_grid(&run, &script, from, BASE + 12_900_000_000, BASE + 11_000_000_000, &format!("{what}, join after a local Stop"));
    // (3) The master's Stop, then its Start: from the top with it.
    until(&mut run, &script, BASE + 13_400_000_000);
    assert!(!run.audio.transport.playing, "{what}: the master's Stop did not stop");
    until(&mut run, &script, BASE + 14_500_000_000);
    assert_eq!(run.audio.follow.starts, 3, "{what}: the master's Start after its Stop did not start");
    let q = run.slot.rendered().q;
    let tick = 60e9 / (24.0 * bpm);
    assert!(q < 1.5e9 / tick, "{what}: the master's Start did not start from the top (tick {q:.1})");
}

/// A local Play while the master is stopped starts nothing (the host shows the wait); the request
/// does not linger: the master's later Start starts from the top as without it, and a request
/// made before following begins is never taken as a Play.
#[test]
fn a_local_play_with_the_master_stopped_starts_nothing_and_does_not_linger() {
    for device in DEVICES {
        let what = format!("device {device:?}");
        let script = master(120.0, 5.0, 3.0, &[]);
        let mut run = run_on(device);
        run.audio.shared.follow_cycle.request_join();
        until(&mut run, &script, BASE + 1_000_000_000);
        run.audio.shared.follow_cycle.request_join();
        until(&mut run, &script, BASE + 2_900_000_000);
        assert!(!run.audio.transport.playing, "{what}: a Play with the master stopped started transit");
        until(&mut run, &script, BASE + 4_000_000_000);
        assert_eq!(run.audio.follow.starts, 1, "{what}: the master's Start did not start");
        let q = run.slot.rendered().q;
        // One second after the Start's first Clock at 120: 48 ticks, and a block or two of lead.
        assert!(q < 72.0, "{what}: the master's Start did not start from the top (tick {q:.1})");
    }
    super::external::FRAME_NS.set(None);
}
