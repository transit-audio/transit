//! Test builds and `test-hooks`: a steady device's stamps and what a UI reads of them through the
//! real clock service (worker steps and the UI's snapshot reader), so a test above this crate
//! drives the report readers see, not a stand-in.

use super::{ClockReport, prepare};
use crate::device_clock::{Direction, Quality, Stamp, stream_clock};

/// A steady 64-frame stream at 48 kHz for `seconds`, stamped as the native ASIO backend stamps it
/// (the backend times follow the driver's sample position, so they are exact; the host time is
/// the callback's arrival), with the driver servicing its buffers on a fixed cadence of
/// `service_ns` (0: each on time): every buffer due since the last service arrives at the service,
/// back to back, then up to `jitter_ns` of scheduling delay. The saved Focusrite USB ASIO trace
/// (`device_clock/tests/focusrite_asio_trace.csv`) arrives on a cadence of about 3 ms at 128 frames.
pub fn steady_asio_stream(service_ns: u64, jitter_ns: u64, seed: u64, seconds: u64) -> Vec<Stamp> {
    let mut rng = seed | 1;
    let mut unit = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng >> 11) as f64 / (1u64 << 53) as f64
    };
    let period = 64.0 * 1e9 / 48_000.0;
    let start = 1_000_000_000.0;
    let mut last = 0;
    (0..(seconds as f64 * 1e9 / period) as u64)
        .map(|n| {
            let due = start + n as f64 * period;
            let serviced = if service_ns == 0 { due as u64 } else { (due / service_ns as f64).ceil() as u64 * service_ns };
            let host = (serviced + (unit() * jitter_ns as f64) as u64).max(last + 20_000);
            last = host;
            Stamp {
                host_callback_ns: host,
                backend_callback_ns: due as i64,
                backend_frame_ns: due as i64 + 2_900_000,
                quality: Quality::BackendEstimate,
                offset_uncertainty_ns: None,
                discontinuity: false,
            }
        })
        .collect()
}

/// What a UI at `ui_hz` reads of `stream` (an output clock) through the clock service, one report
/// per UI frame from 2 s into the stream on, its first frame `phase_ns` after the stream starts;
/// the worker steps every 5 ms, up to 0.6 ms late.
pub fn ui_reports(stream: &[Stamp], ui_hz: u64, phase_ns: u64) -> Vec<ClockReport> {
    // No clock, no reports: the callers assert what they read.
    let Ok((callback, reader)) = stream_clock(Direction::Output, 48_000) else { return Vec::new() };
    let mut observer = callback.observer;
    let (mut pump, mut ui, _audio, _placements) = prepare(reader);
    let mut late = 0x2545_f491_4f6c_dd1d_u64 ^ ui_hz ^ phase_ns;
    let start = 1_000_000_000;
    let end = stream.last().map_or(start, |s| s.host_callback_ns);
    let (mut next, mut step_at, mut poll_at) = (0, start + 2_000_000, start + phase_ns);
    let mut reads = Vec::new();
    while poll_at < end {
        let t = poll_at.min(step_at);
        while let Some(stamp) = stream.get(next).filter(|s| s.host_callback_ns <= t) {
            observer.record(64, *stamp);
            next += 1;
        }
        if step_at <= poll_at {
            pump.step(|| Some(step_at));
            late ^= late << 13;
            late ^= late >> 7;
            late ^= late << 17;
            step_at += 5_000_000 + late % 600_000;
        } else {
            let report = ui.poll_with(|| Some(poll_at));
            if poll_at >= start + 2_000_000_000 {
                reads.push(report);
            }
            poll_at += 1_000_000_000 / ui_hz;
        }
    }
    reads
}
