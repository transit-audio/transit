//! Clock follow at a device rate other than the render rate (rig finding, run 8, 2026-12-17: the
//! rig's device ran at 44.1 kHz under a 48 kHz session; the followed position ran ahead of a steady
//! 120 BPM master by about 0.48 ticks a second, on every play, the correction pinned at its 1
//! percent cap). The slice 1 harness (the ingress worker's follower, the callback's slot,
//! `Audio::fill` block by block, the device clock the test's presentation line) with the device at
//! 44.1, 48 and 96 kHz against the 48 kHz render rate: a steady master at 120 BPM for a minute.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::Presentation;
use super::follow_tests::{BASE, Ev, Run};
use transit_model::Session;

/// A steady master: Clocks at `bpm` from `BASE` with 0.3 ms arrival offset, the Start 1 ms before
/// the Clock half a second in, running for `seconds`.
fn steady(bpm: f64, seconds: f64) -> Vec<(u64, Ev)> {
    let period = 60e9 / (24.0 * bpm);
    let mut out = Vec::new();
    let mut t = BASE as f64;
    let mut started = false;
    while t < BASE as f64 + seconds * 1e9 {
        if !started && t >= BASE as f64 + 0.5e9 {
            out.push((t as u64 - 1_000_000, Ev::Start));
            started = true;
        }
        out.push((t as u64 + 300_000, Ev::Clock));
        t += period;
    }
    out.sort_by_key(|(at, _)| *at);
    out
}

/// The callback's own phase error (target minus position, Clock ticks) at every block from two
/// seconds after the start, following a steady 120 BPM master for a minute on a device at
/// `device_rate` Hz; and the rate it plays at, as a share of the nominal 48 ticks a second.
fn errors(clock: Presentation, device_rate: u32, callback: usize, actual: f64) -> (Vec<f64>, f64) {
    let script = steady(120.0, 60.0);
    let mut run = Run::with_device(clock, Session::default(), device_rate);
    run.callback = callback;
    // The device's true rate against host time (`actual` Hz; nominal `device_rate`).
    super::external::FRAME_NS.set(Some(1e9 / actual));
    let mut errors = Vec::new();
    let mut v = 0.0;
    while run.presented_at(run.next_frame()) < BASE + 59_000_000_000 {
        run.block(&script, false);
        if run.audio.transport.playing && run.presented_at(run.next_frame()) > BASE + 2_500_000_000 {
            errors.push(run.audio.follow.error);
            v = run.audio.follow.v_seg;
        }
    }
    super::external::FRAME_NS.set(None);
    assert!(errors.len() > 1_000, "{clock:?} at {device_rate} Hz: never followed ({} blocks)", errors.len());
    (errors, v * 48_000.0 / 48.0)
}

/// The phase error stays under a tick and does not grow, at any device rate: the position is
/// advanced in render frames at the render rate's ticks per frame, and the presentation of a block
/// is on the same timeline as the master's Clocks.
#[test]
fn a_steady_master_is_followed_within_a_tick_at_any_device_rate() {
    for clock in [Presentation::Map, Presentation::Entry] {
        // (nominal device rate, callback frames, the device's true rate against host time): the rig's
        // run 8 device delivered about 2.3 percent more frames per host second than its nominal
        // 44.1 kHz (its log: 48.6 ticks a second at 0.000990 ticks a frame).
        for (device_rate, callback, actual) in
            [(48_000, 256, 48_000.0), (44_100, 256, 44_100.0), (44_100, 128, 45_115.0), (44_100, 128, 43_800.0), (96_000, 128, 96_500.0)]
        {
            let (e, rate) = errors(clock, device_rate, callback, actual);
            let worst = e.iter().fold(0.0f64, |w, x| w.max(x.abs()));
            let (head, tail) = (e[..200].iter().sum::<f64>() / 200.0, e[e.len() - 200..].iter().sum::<f64>() / 200.0);
            eprintln!(
                "{clock:?} device {device_rate} Hz (true {actual}), {callback} frames: worst {worst:.3} ticks, mean early {head:.3} late {tail:.3}, rate {rate:.5} x nominal"
            );
            assert!(
                worst < 1.0,
                "{clock:?} device {device_rate} Hz (true {actual}): phase error {worst:.3} ticks (early mean {head:.3}, late {tail:.3}, rate {rate:.5})"
            );
            assert!((tail - head).abs() < 0.25, "{clock:?} device {device_rate} Hz (true {actual}): the error grows: {head:.3} -> {tail:.3}");
        }
    }
}
