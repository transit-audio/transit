//! Running MIDI clock against a device clock whose fitted map is refitted over time (ADR 0043
//! section 1: crossings go through the device clock map `ClockMap::frame_to_host`; section 5 and
//! slice 2: applied transport spans to the output worker). The fixture owns its device model, apart
//! from the sender's arithmetic: the device's rate wanders against host time (20 ppm slow on average,
//! swinging 40 ppm either way once a minute), so every running span carries a different fitted time
//! per frame (the tangent of the true curve at the span's frame) and a fitted host time off the true
//! one by up to 4 us of fit noise. Records are observed one output latency (10 ms) before their
//! frame is presented. The lag between a span's arrival and the crossing it must correct is that
//! latency plus Main's compensation plus the port's output delay; the span interval is about 100 ms,
//! so lags of 300 and 600 ms put several spans between a span's arrival and its position.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::clocked;
use super::clock_review::receive;
use super::*;
use std::f64::consts::TAU;

/// Output frames between running spans (the callback's 100 ms at 48 kHz).
const SPAN: u64 = 4_800;
/// The callback's block.
const BLOCK: u64 = 256;
/// How far ahead of its presentation a record is observed.
const LATENCY: u64 = 10_000_000;
/// The largest fit noise the device's map reports, nanoseconds.
const NOISE: i64 = 4_000;

/// The device: frame `f` is presented at `H0 + exact(f)` ns, its rate `ppm(f)` parts per million
/// slow against host time.
struct Wander;

impl Wander {
    const MEAN: f64 = 20.0;
    const SWING: f64 = 40.0;
    /// One swing per minute of frames.
    const WAVE: f64 = 60.0 * 48_000.0;

    fn ppm(f: f64) -> f64 {
        Self::MEAN + Self::SWING * (TAU * f / Self::WAVE).sin()
    }

    /// The exact presentation instant of frame `f`, nanoseconds after `H0` (the integral of the
    /// frame period).
    fn exact(f: u64) -> f64 {
        let f = f as f64;
        let wander = Self::MEAN * f + Self::SWING * Self::WAVE / TAU * (1.0 - (TAU * f / Self::WAVE).cos());
        1e9 / 48_000.0 * (f + wander / 1e6)
    }

    /// The fit noise of the map refitted at frame `f`: a different offset for every span, within
    /// [`NOISE`].
    fn noise(f: u64) -> i64 {
        ((f / BLOCK).wrapping_mul(7_919) % 9) as i64 * 1_000 - NOISE
    }

    /// A record at `frame` with the map as refitted there: its host time (rounded, plus the fit's
    /// noise) and its time per frame (the true local slope, in femtoseconds).
    fn record(publication: u64, kind: AppliedKind, position: i64, frame: u64, compensation: u64) -> AppliedEvent {
        let mut e = record(publication, kind, position, true, 0);
        e.output_frame = frame;
        e.host_ns = Some(H0 + Self::exact(frame).round() as u64).map(|h| h.saturating_add_signed(Self::noise(frame)));
        e.frame_fs = (1e15 / 48_000.0 * (1.0 + Self::ppm(frame as f64) / 1e6)).round() as u64;
        e.span_frames = SPAN as u32;
        e.compensation = compensation;
        e.epoch = 0;
        e
    }
}

/// A 20-minute take from song zero at frame 48000 with the port's output delay `delay_ms` and Main's
/// compensation `compensation` samples: the callback republishes a span at the first block boundary
/// `SPAN` frames after its last record. Returns every wire.
fn take(delay_ms: f64, compensation: u64) -> (Vec<Wire>, Rig) {
    let mut rig = Rig::new(PortConfig { output_delay_ms: delay_ms, ..clocked() });
    let start = 48_000u64;
    let end = start + 20 * 60 * 48_000;
    let mut wires = Vec::new();
    let mut now = H0;
    let mut observe = |rig: &mut Rig, wires: &mut Vec<Wire>, event: AppliedEvent| {
        let at = H0 + Wander::exact(event.output_frame) as u64 - LATENCY;
        wires.extend(rig.run_all(now, at));
        now = now.max(at);
        rig.feed(event, now);
    };
    observe(&mut rig, &mut wires, Wander::record(0, AppliedKind::Start, 0, start, compensation));
    let (mut publication, mut last, mut boundary) = (1, start, start + BLOCK);
    while boundary < end {
        if boundary >= last + SPAN {
            let position = i64::try_from(boundary - start).unwrap();
            observe(&mut rig, &mut wires, Wander::record(publication, AppliedKind::Span, position, boundary, compensation));
            publication += 1;
            last = boundary;
        }
        boundary += BLOCK;
    }
    wires.extend(rig.run_all(now, H0 + Wander::exact(end) as u64));
    (wires, rig)
}

/// Review round 2, must-fix 1: lags of 100, 300 and 600 ms (output delay +90 ms; +290 ms; +500 ms
/// with 90 ms of compensation), each over a 20-minute take: every Clock the receiver counts stays
/// within the fit noise plus 2 us of the true instant Main presents its crossing at (its device frame
/// plus the compensation's frames, by the device clock) plus the output delay, so the spans keep
/// correcting the clock whatever the lag; nothing faults.
#[test]
fn spans_correct_the_running_clock_at_every_lag_over_a_long_take_with_a_refitted_map() {
    for (delay_ms, compensation) in [(90.0, 0u64), (290.0, 0), (500.0, 4_320)] {
        let (wires, rig) = take(delay_ms, compensation);
        let what = format!("delay {delay_ms} ms, compensation {compensation}");
        let counted = receive(&wires);
        assert!(counted.len() > 20 * 60 * 48 - 100, "{what}: {} ticks", counted.len());
        let mut worst = 0.0f64;
        for (n, &(k, deadline)) in counted.iter().enumerate() {
            assert_eq!(k, n as i64, "{what}: the receiver's count is continuous");
            let frame = 48_000 + 1_000 * k as u64;
            let truth = H0 as f64 + Wander::exact(frame + compensation) + delay_ms * 1e6;
            let error = deadline as f64 - truth;
            worst = worst.max(error.abs());
            assert!(error.abs() <= (NOISE + 2_000) as f64, "{what}: clock {k} at {deadline}, {error:.0} ns from its device frame {frame}");
        }
        assert_eq!(rig.sender.counts(0).faults, 0, "{what} (worst {worst:.0} ns)");
    }
}
