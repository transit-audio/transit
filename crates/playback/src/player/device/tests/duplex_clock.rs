//! The native duplex open's two stream clocks: each stream has its own clock key, and both stamp in
//! the one host origin, so an output frame maps to the input frame captured when it was presented.
//!
//! Both clocks run on a host time the test steps ([`device_clock::stepped`]), not the real one: a
//! map is current, and its window holds, by the stamps the test writes alone. On the real clock the
//! answer depended on scheduling: a clock worker held off for 128 callbacks drops observations, its
//! window then spans the gap, and a frame chosen from its start is older than the other stream's
//! retained history (`OutsideWindow`, as specified).

use super::*;
use crate::device_clock::stepped;

const BLOCK: usize = 192;
const PERIOD_NS: u64 = 4_000_000;
/// The blocks pumped: a span past the fit's 100 ms minimum, and fewer than an observation lane
/// holds, so no observation is dropped however late a worker runs and both windows start at the
/// first block.
const BLOCKS: u64 = 32;
/// The host time of the first block's callbacks.
const T0: u64 = 1_000_000_000;

/// Pumps [`BLOCKS`] duplex blocks with the stamps `stamp` gives, moving `clock` to 1 ms after each
/// block's callbacks first, then waits until both streams' maintained clocks report a map that has
/// observed the last block. The clock stands still while it waits, so the wait decides only when,
/// never what.
fn pump_duplex(
    fake: &ab::fake::FakeBackend,
    player: &Player,
    recorder: &mut record::Recorder,
    clock: &stepped::HostClock,
    stamp: impl Fn(u64, ab::Direction) -> ab::Stamp,
) -> (device_clock::ClockMap, device_clock::ClockMap) {
    use ab::fake::{SliceSink, SliceSource};
    let (mut output, input) = ([0.0f32; BLOCK * 2], [0.25f32; BLOCK * 2]);
    let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
    for i in 0..BLOCKS {
        clock.set(T0 + i * PERIOD_NS + 1_000_000);
        assert!(fake.pump_capture(BLOCK, stamp(i, ab::Direction::Input), format, &mut SliceSource { data: &input, channels: 2 }));
        assert!(fake.pump_render(BLOCK, stamp(i, ab::Direction::Output), &mut SliceSink { data: &mut output, channels: 2 }));
    }
    // Both streams are read half the 100 ms projection after the last callbacks: a stream whose stamps
    // were late by less than that still reports a current map, and its mapping is what is checked.
    clock.set(T0 + (BLOCKS - 1) * PERIOD_NS + 50_000_000);
    // A map that has observed the last block covers its end and the 100 ms projection past it.
    let observed_all = |map: &device_clock::ClockMap| *map.frame_range().end() >= BLOCKS * BLOCK as u64 + 4_800;
    // timing: stall-bound the Player's and the recorder's clock workers (real threads) publish a map that has observed the
    // last block; the stepped clock stands still, so a late worker changes only when; the shared stall bound guards a hang.
    let deadline = transit_rt::testing::stall::deadline();
    loop {
        let (out, inp) = (player.clock_report().unwrap(), recorder.clock_report().unwrap());
        if let (Some(out_map), Some(inp_map)) = (out.map.filter(observed_all), inp.map.filter(observed_all)) {
            assert_eq!((out.publication.dropped, inp.publication.dropped), (0, 0), "no observation was dropped");
            return (out_map, inp_map);
        }
        assert!(std::time::Instant::now() < deadline, "both streams' clocks fitted: output {out:?}, input {inp:?}");
        std::thread::yield_now();
    }
}

/// The duplex open of the native path on the scripted backend: the output and the paired input are
/// opened as two streams, each with its own clock key, and the stamps of both are in the one host
/// origin, so an output frame maps to the input frame that was captured when it was presented.
#[test]
fn a_native_duplex_open_gives_both_streams_clocks_in_one_host_origin() {
    // The output is presented 6 ms after its callback; the input frame was captured 3 ms before its.
    const PRESENT_NS: i64 = 6_000_000;
    const CAPTURED_NS: i64 = 3_000_000;
    let clock = stepped::HostClock::new(T0);
    let _stepped = stepped::install(&clock);
    let fake = fake_factory(false).with_capture(2, true);
    let cfg = AudioConfig::default();
    let player = Player::open_native_or_cpal(Arc::new(Session::default()), &cfg, &fake, &fake_factory(false)).unwrap();
    assert!(player.native_backend && !player.silent);
    let mut recorder = player.open_input(&cfg).expect("the duplex input is held for the recorder");
    let opens = fake.opens();
    assert_eq!(opens.iter().map(|(direction, _)| *direction).collect::<Vec<_>>(), [ab::Direction::Input, ab::Direction::Output]);
    assert!(opens.iter().all(|(_, request)| request.origin.instant() == player.origin.instant()), "both streams stamp in the Player's origin");
    assert!(fake.running(ab::Direction::Input) && fake.running(ab::Direction::Output));

    let stamp = |i: u64, direction: ab::Direction| {
        let callback = (i * PERIOD_NS) as i64;
        let frame = if direction == ab::Direction::Output { callback + PRESENT_NS } else { callback - CAPTURED_NS };
        ab::Stamp {
            host_callback_ns: T0 + i * PERIOD_NS,
            backend_callback_ns: callback,
            backend_frame_ns: frame,
            quality: ab::Quality::BackendEstimate,
            offset_uncertainty_ns: None,
            discontinuity: false,
        }
    };
    let (out, inp) = pump_duplex(&fake, &player, &mut recorder, &clock, stamp);
    assert_eq!((out.key.direction, inp.key.direction), (device_clock::Direction::Output, device_clock::Direction::Input));
    assert_ne!((out.key.generation, out.key.domain), (inp.key.generation, inp.key.domain), "each stream has its own clock domain");
    assert_eq!((out.quality, inp.quality), (ab::Quality::BackendEstimate, ab::Quality::BackendEstimate));
    assert_eq!((*out.frame_range().start(), *inp.frame_range().start()), (0, 0), "both windows hold every block");
    // The recorder's mapping: the host time at which output frame F is presented, in the input's fit.
    let now = clock.now_ns();
    let frame = out.frame_range().start() + 4_800;
    let host = out.frame_to_host(out.key, frame, now).expect("an output frame in the window");
    let captured = inp.host_to_frame(inp.key, host, now).expect("the input frame of that host time");
    let expected = frame + ((PRESENT_NS + CAPTURED_NS) as u64) * 48_000 / 1_000_000_000;
    assert_eq!(captured, expected, "the input frame captured when output frame {frame} was presented");
}

/// The stamps a calibrated native pair reports are `Measured` with the calibration's bound, and the
/// recorder's mapping of an output frame to the input frame resolves from the fits (the exact path,
/// not the approximate placement by input frame ordinal).
#[test]
fn a_calibrated_duplex_pair_fits_measured_clocks_and_maps_output_frames_to_input_frames() {
    const PRESENT_NS: i64 = 6_000_000;
    // The input is captured 3 ms before its callback; the calibration moves it earlier by the round trip (10 ms), so it
    // reports the presentation time of the output frame that produced it.
    const ROUND_TRIP_NS: i64 = 10_000_000;
    const BOUND_NS: u64 = 520_833;
    let clock = stepped::HostClock::new(T0);
    let _stepped = stepped::install(&clock);
    let fake = fake_factory(false).with_capture(2, true);
    let cfg = AudioConfig { calibrations: vec![fake_calibration(48_000)], ..Default::default() };
    let player = Player::open_native_or_cpal(Arc::new(Session::default()), &cfg, &fake, &fake_factory(false)).unwrap();
    let mut recorder = player.open_input(&cfg).expect("the duplex input is held for the recorder");
    let stamp = |i: u64, direction: ab::Direction| {
        let callback = (i * PERIOD_NS) as i64;
        let frame = if direction == ab::Direction::Output { callback + PRESENT_NS } else { callback - 3_000_000 - ROUND_TRIP_NS };
        ab::Stamp {
            host_callback_ns: T0 + i * PERIOD_NS,
            backend_callback_ns: callback,
            backend_frame_ns: frame,
            quality: ab::Quality::Measured,
            offset_uncertainty_ns: Some(BOUND_NS),
            discontinuity: false,
        }
    };
    let (out, inp) = pump_duplex(&fake, &player, &mut recorder, &clock, stamp);
    assert_eq!((out.quality, inp.quality), (ab::Quality::Measured, ab::Quality::Measured));
    assert_eq!((out.offset_uncertainty_ns, inp.offset_uncertainty_ns), (Some(BOUND_NS), Some(BOUND_NS)));
    assert_eq!((*out.frame_range().start(), *inp.frame_range().start()), (0, 0), "both windows hold every block");
    let now = clock.now_ns();
    let frame = out.frame_range().start() + 4_800;
    let host = out.frame_to_host(out.key, frame, now).expect("an output frame in the window");
    let captured = inp.host_to_frame(inp.key, host, now).expect("the input frame of that host time resolves without the approximate path");
    let expected = frame + ((PRESENT_NS + 3_000_000 + ROUND_TRIP_NS) as u64) * 48_000 / 1_000_000_000;
    assert_eq!(captured, expected, "the input frame captured when output frame {frame} was presented");
}
