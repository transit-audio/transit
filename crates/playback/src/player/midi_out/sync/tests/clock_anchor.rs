//! Idle clock anchored in device frames (ADR 0043 section 5: "With an open, advancing audio stream
//! anchor the grid to consumed device frames D"; "Stopped idle generation requires clock
//! observations, not transport render spans"; installment 2b). While transit is stopped the callback
//! publishes stopped spans, each with the device clock map as refitted at its frame; the grid's
//! crossings are device frames, so the idle clock follows the device clock, not host time. Without an
//! observation the grid runs in host time; the first one converts the next crossing; an expired fit
//! faults the port. Every record, time and outcome is injected.
//!
//! The device model is the test's own: its rate wanders against host time (25 ppm slow on average,
//! swinging 35 ppm either way every 50 s), each stopped span carries the tangent of the true curve as
//! its time per frame and a fitted host time off the true one by up to 3 us of fit noise.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::clocked;
use super::*;
use std::f64::consts::TAU;

/// Output frames between stopped spans (the callback's 100 ms at 48 kHz).
const SPAN: u64 = 4_800;
/// The callback's block.
const BLOCK: u64 = 128;
/// How long before its frame is presented a stopped span is observed.
const LATENCY: u64 = 6_000_000;
/// The largest fit noise, nanoseconds.
const NOISE: i64 = 3_000;
/// One device frame at 48 kHz, nanoseconds (rounded up).
const FRAME: i64 = 20_834;

struct Drift;

impl Drift {
    const MEAN: f64 = 25.0;
    const SWING: f64 = 35.0;
    const WAVE: f64 = 50.0 * 48_000.0;

    fn ppm(f: f64) -> f64 {
        Self::MEAN + Self::SWING * (TAU * f / Self::WAVE).sin()
    }

    /// The true presentation instant of frame `f` (fractional), nanoseconds after `H0`.
    fn exact(f: f64) -> f64 {
        let wander = Self::MEAN * f + Self::SWING * Self::WAVE / TAU * (1.0 - (TAU * f / Self::WAVE).cos());
        1e9 / 48_000.0 * (f + wander / 1e6)
    }

    fn noise(f: u64) -> i64 {
        ((f / BLOCK).wrapping_mul(104_729) % 7) as i64 * 1_000 - NOISE
    }

    /// A stopped span at `frame`, with the map as refitted there.
    fn span(publication: u64, frame: u64) -> AppliedEvent {
        let mut e = record(publication, AppliedKind::Span, 0, false, 0);
        e.output_frame = frame;
        e.host_ns = Some((H0 as i64 + Self::exact(frame as f64).round() as i64 + Self::noise(frame)) as u64);
        e.frame_fs = (1e15 / 48_000.0 * (1.0 + Self::ppm(frame as f64) / 1e6)).round() as u64;
        e.span_frames = SPAN as u32;
        e
    }
}

/// Stopped for `minutes` with the idle clock on, the callback publishing a stopped span at the first
/// block boundary `SPAN` frames after its last; returns every wire and the rig.
fn stopped(minutes: u64, config: PortConfig) -> (Vec<Wire>, Rig) {
    let mut rig = Rig::new(config);
    let mut wires = Vec::new();
    let first = Drift::span(0, 0);
    let mut now = first.host_ns.unwrap() - LATENCY;
    rig.feed(first, now);
    rig.sender.set_idle_tempo(120.0, now);
    let end = minutes * 60 * 48_000;
    let (mut publication, mut last, mut boundary) = (1, 0u64, BLOCK);
    while boundary < end {
        if boundary >= last + SPAN {
            let span = Drift::span(publication, boundary);
            let at = span.host_ns.unwrap() - LATENCY;
            wires.extend(rig.run_all(now, at));
            now = now.max(at);
            rig.feed(span, now);
            publication += 1;
            last = boundary;
        }
        boundary += BLOCK;
    }
    (wires, rig)
}

/// For 20 minutes stopped: every idle tick is the host time of a device frame 1000 frames (one
/// period at 120 BPM) after the one before, by the device's own clock (within the fit noise plus the
/// one rounding to a frame), so the idle clock keeps the device's tempo however its clock wanders
/// against host time; nothing faults. A grid in host time drifts more than a thousand frames from
/// the device over that span.
#[test]
fn idle_clock_follows_the_device_clock_while_stopped() {
    let (wires, rig) = stopped(20, clocked());
    let ticks: Vec<u64> = wires.iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect();
    assert!(ticks.len() > 20 * 60 * 48 - 10, "{} ticks", ticks.len());
    assert!(wires.iter().all(|w| w.message == Message::Clock), "nothing but Clock while stopped");
    // The device frame the first tick presents: the inverse of the true curve, near a whole frame.
    let inverse = |t: f64| {
        let mut f = t * 48_000.0 / 1e9;
        for _ in 0..8 {
            f -= (Drift::exact(f) - t) / (1e9 / 48_000.0 * (1.0 + Drift::ppm(f) / 1e6));
        }
        f
    };
    let f0 = inverse((ticks[0] - H0) as f64).round();
    let mut worst = 0.0f64;
    for (n, &t) in ticks.iter().enumerate() {
        let truth = H0 as f64 + Drift::exact(f0 + 1000.0 * n as f64);
        let error = t as f64 - truth;
        worst = worst.max(error.abs());
        assert!(error.abs() <= (NOISE + FRAME) as f64, "tick {n} at {t}: {error:.0} ns from device frame {}", f0 + 1000.0 * n as f64);
    }
    assert_eq!(rig.sender.counts(0).faults, 0, "worst {worst:.0} ns");
}

/// A stopped span changes nothing else: arriving while the Stop's FC is still queued for its
/// boundary, with another compensation, it neither faults the port (it is no compensation change of
/// a sending port) nor moves the Stop; no transport byte follows, the port stays stopped, and a later
/// start is scheduled as ever (the record it follows is the Stop, not the span).
#[test]
fn a_stopped_span_is_only_a_clock_observation() {
    let mut rig = Rig::new(song());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    rig.run(H0, host(60_000) - 2);
    rig.feed(record(1, AppliedKind::Stop, 12_000, false, 60_000), host(60_000) - 2);
    let mut span = record(2, AppliedKind::Span, 99, false, 60_000);
    span.compensation = 480;
    rig.feed(span, host(60_000) - 1);
    assert_eq!(sent(&rig.run(host(60_000) - 1, host(90_000))), [(Message::Stop, host(60_000))]);
    assert_eq!(rig.sender.status(0, host(90_000)), Status::Stopped);
    assert_eq!(rig.sender.counts(0).faults, 0);
    rig.feed(record(3, AppliedKind::Start, 0, true, 96_000), host(90_000));
    assert_eq!(sent(&rig.run(host(90_000), host(99_000))), [(Message::Start, host(96_000) - LEAD)]);
}

/// The time per frame of the converted fixture device: 30 ppm slow.
const FS: u64 = 20_833_958_333;

/// A stopped span of a device that presents output frame `frame` at host time `host` and runs 30 ppm
/// slow against host time.
fn device_span(publication: u64, frame: u64, host: u64) -> AppliedEvent {
    let mut e = record(publication, AppliedKind::Span, 0, false, 0);
    e.output_frame = frame;
    e.host_ns = Some(host);
    e.frame_fs = FS;
    e
}

/// Idle ticks before any observation run in host time (1e9 / 48 ns apart); a device's first
/// observation, arriving before, at or after a due tick (and while a tempo change is pending),
/// converts the next crossing into its frames keeping its deadline within one device frame; every
/// later interval is a whole number of device frames by that device's clock (1000 frames at 120 BPM,
/// 2000 at 60), never the host-time period, and no tick is doubled or skipped.
#[test]
fn the_first_observation_converts_the_next_crossing_into_device_frames() {
    let grid = |j: u64| H0 + (j * 1_000_000_000).div_ceil(48);
    // (observed at, a pending tempo change, the first crossing after the conversion)
    for (observed, retempo, next) in
        [(grid(5) + 7_000_000, false, 6u64), (grid(6), false, 6), (grid(6) + 1, false, 7), (grid(5) + 9_000_000, true, 6)]
    {
        let what = format!("observed at {observed}, retempo {retempo}");
        let mut rig = Rig::new(clocked());
        rig.sender.set_idle_tempo(120.0, H0);
        let mut ticks = clocks(&rig.run_all(H0, observed.min(grid(6) - 1)));
        if observed > grid(6) {
            ticks.extend(clocks(&rig.run_all(grid(6), observed)));
        }
        if retempo {
            rig.sender.set_idle_tempo(60.0, observed - 1);
        }
        // The device presents frame 777 777 at 123 456 ns after the observation's host time.
        rig.feed(device_span(0, 777_777, observed + 123_456), observed);
        ticks.extend(clocks(&rig.run_all(observed, grid(next) + 2_000_000_000)));
        assert_eq!(&ticks[..next as usize - 1], (1..next).map(grid).collect::<Vec<_>>().as_slice(), "{what}: host-time ticks before");
        let converted = ticks[next as usize - 1];
        assert!(converted.abs_diff(grid(next)) <= FRAME as u64, "{what}: crossing {next} at {converted}, host time {}", grid(next));
        let frames: u64 = if retempo { 2000 } else { 1000 };
        let device_period = frames as f64 * FS as f64 / 1e6;
        for pair in ticks[next as usize - 1..].windows(2) {
            let interval = (pair[1] - pair[0]) as f64;
            assert!((interval - device_period).abs() <= 1.0, "{what}: {interval} ns between ticks, {device_period} by the device clock");
        }
        assert_eq!(rig.sender.counts(0).faults, 0, "{what}");
    }
}

/// Grid tick shorthand of the host-time fixture.
fn clocks(wires: &[Wire]) -> Vec<u64> {
    super::clock::clocks(wires)
}

/// An observation that is not renewed (the stream stopped advancing without the worker's end): an
/// idle tick more than four span intervals past the newest observation faults the port (its Stop
/// for a Transport port), and idle stays silent; a Resync after a fresh observation resumes it on
/// the grid.
#[test]
fn an_expired_device_fit_faults_the_idle_clock() {
    let mut rig = Rig::new(clocked());
    let mut span = device_span(0, 0, H0);
    span.span_frames = SPAN as u32;
    rig.feed(span, H0);
    rig.sender.set_idle_tempo(120.0, H0);
    let wires = rig.run_all(H0, H0 + 2_000_000_000);
    // Frames up to 4 * 4800 + 1 past frame 0 may still go: 20 ticks, then the 20th (frame 20 000)
    // is past the reach.
    let ticks = clocks(&wires);
    assert_eq!(ticks.len(), 19, "{:?}", sent(&wires));
    assert_eq!(wires.last().unwrap().message, Message::Stop, "the fault's Stop");
    assert_eq!(rig.sender.status(0, H0 + 2_000_000_000), Status::Fault);
    assert!(rig.run_all(H0 + 2_000_000_000, H0 + 3_000_000_000).is_empty(), "silent until a Resync");
    let mut fresh = device_span(1, 144_000, H0 + 3_000_000_000);
    fresh.span_frames = SPAN as u32;
    rig.feed(fresh, H0 + 3_000_000_000);
    let now = H0 + 3_000_000_000;
    assert_eq!(rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, now), ResyncOutcome::Recovered);
    let resumed = clocks(&rig.run_all(now, now + 100_000_000));
    assert!(!resumed.is_empty(), "idle resumes after the Resync");
    assert!(resumed.windows(2).all(|p| ((p[1] - p[0]) as f64 - 1000.0 * FS as f64 / 1e6).abs() <= 1.0), "{resumed:?}");
}

/// Receiving stopped spans, converting the grid and sending idle ticks in device frames allocate
/// nothing.
#[test]
fn device_anchored_idle_clock_allocates_nothing() {
    let mut rig = Rig::new(clocked());
    rig.sender.set_idle_tempo(120.0, H0);
    let spans: Vec<AppliedEvent> = (0..20).map(|i| Drift::span(i, i * SPAN)).collect();
    let Rig { sender, map, .. } = &mut rig;
    let mut n = 0usize;
    let mut send = |_: &Wire| {
        n += 1;
        Outcome::Sent
    };
    let ((), heap) = transit_rt::testing::measure(|| {
        let mut now = H0;
        for span in &spans {
            let at = span.host_ns.unwrap();
            while let Some(due) = sender.next_deadline().filter(|&d| d <= at) {
                now = now.max(due);
                sender.dispatch(now, &mut send);
            }
            now = now.max(at);
            sender.observe(span, map, PlanGeneration::EMPTY, now);
        }
    });
    assert!(heap.is_zero(), "{heap:?}");
    assert!(n > 80, "{n} idle ticks");
}
