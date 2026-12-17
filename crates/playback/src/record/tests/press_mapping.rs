//! ADR 0073 rule 3.13: the press of a punch in on the fly is placed on the input by the same path
//! as its latch: by the input clock map that places the latch, by the last validated map when the
//! latch is placed by it (#587), and by the press's own committed fallback frame when the latch
//! falls back to its duplex ordinal. A separate input whose press carries a committed frame still
//! waits for a current map and then takes the last validated one, exactly as without a press: the
//! press's fallback never stands in for the latch's ordinal (the #810 review, item 8).
use super::*;
use crate::device_clock::{self, ClockFitter, ClockKey, ClockMap, Direction, Observation, Quality, Stamp};

const RATE: u64 = 48_000;
const BLOCK: u64 = 2048;

fn ns(frames: u64) -> u64 {
    (u128::from(frames) * 1_000_000_000 / u128::from(RATE)) as u64
}

fn block(key: ClockKey, k: u64, late_ns: u64) -> Observation {
    let callback = ns((k + 1) * BLOCK) + late_ns;
    Observation {
        key,
        first_frame: k * BLOCK,
        frames: BLOCK as u32,
        nominal_rate: RATE as u32,
        stamp: Stamp {
            host_callback_ns: 1_000_000_000 + callback,
            backend_callback_ns: callback as i64,
            backend_frame_ns: (callback - ns(BLOCK)) as i64,
            quality: Quality::BackendEstimate,
            offset_uncertainty_ns: None,
        },
    }
}

fn fitted(blocks: u64) -> (ClockKey, ClockFitter, ClockMap) {
    let (_, clock) = device_clock::stream_clock(Direction::Input, RATE as u32).unwrap();
    let key = clock.key();
    drop(clock);
    let mut fitter = ClockFitter::new(key);
    for k in 0..blocks {
        let _ = fitter.observe(block(key, k, 0));
    }
    let map = fitter.map().unwrap();
    (key, fitter, map)
}

fn point(host_ns: u64) -> start::Point {
    start::Point { host_ns, output_frame: 9_000, position: crate::timeline_map::Position { sample: 0, fraction: 0, denominator: 1 } }
}

const FALLBACK: start::PressFallback = start::PressFallback { generation: 77, frame: 1_234 };

/// A validated map places the latch: the press, 40 ms before it, is the frame the same map gives
/// its host time.
#[test]
fn the_press_is_placed_by_the_map_that_places_its_latch() {
    let (key, _fitter, map) = fitted(21);
    let callback = 1_000_000_000 + ns(21 * BLOCK);
    let (latch_host, press_host) = (callback - 5_000_000, callback - 45_000_000);
    let now = callback + 1_000_000;
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(73));
    let reader = control.prepare_pressed(start::Press { host_ns: press_host, fallback: Some(FALLBACK) }).unwrap();
    let (mut mapping, input_start) = start::mapping::pair(reader.clone(), key);
    assert!(publisher.start(reader.ticket(), point(latch_host)));
    assert!(mapping.service(Some(map), Some(now)));
    let latch = map.host_to_frame(key, latch_host, now).unwrap();
    let press = map.host_to_frame(key, press_host, now).unwrap();
    assert_eq!(input_start.frame(), Ok(Some(latch)));
    assert_eq!(input_start.press(), Some(start::mapping::PressFrame::Clock(press)), "1,920 frames before the latch");
    assert_eq!(latch - press, 1_920);
}

/// The #810 review, item 8: a separate input (no duplex ordinal) whose press carries a committed
/// frame, with no current map at the latch, still waits its bounded time for a map and is then
/// placed by the last validated map, latch and press alike, never by the press's fallback.
#[test]
fn a_separate_input_with_a_committed_press_frame_still_waits_and_takes_the_last_map() {
    let (key, mut fitter, map) = fitted(21);
    let callback = 1_000_000_000 + ns(21 * BLOCK);
    let (latch_host, press_host) = (callback + 10_000_000, callback - 30_000_000);
    let expected = map.host_to_frame(key, latch_host, callback + 1_000_000).unwrap();
    let press = map.host_to_frame(key, press_host, callback + 1_000_000).unwrap();
    let late = block(key, 21, 200_000_000);
    let _ = fitter.observe(late);
    assert!(fitter.map().is_none(), "the late observation leaves no current map");
    let then = late.stamp.host_callback_ns + 1_000_000;
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(810));
    let reader = control.prepare_pressed(start::Press { host_ns: press_host, fallback: Some(FALLBACK) }).unwrap();
    let (mut mapping, input_start) = start::mapping::pair(reader.clone(), key);
    assert!(!mapping.service(Some(map), Some(callback + 1_000_000)), "nothing to place before the start");
    assert!(publisher.start_placed(reader.ticket(), point(latch_host), None, false));
    assert!(!mapping.service(None, Some(then)), "a separate input waits for a current map first");
    assert_eq!(input_start.frame(), Ok(None));
    assert!(mapping.service(None, Some(then + start::mapping::WAIT_NS)));
    assert_eq!(input_start.frame(), Ok(Some(expected)), "placed by the last validated map");
    assert_eq!(input_start.press(), Some(start::mapping::PressFrame::Clock(press)), "the press by the same map, not its fallback");
    assert_eq!(reader.fallback().map(|f| f.approximate), Some(true));
}

/// A duplex latch with no validated map falls back to its ordinal at once; its press falls back
/// to its own committed frame, with the generation it was read from.
#[test]
fn a_degraded_duplex_latch_puts_its_press_at_the_committed_fallback() {
    let (key, _fitter, _map) = fitted(21);
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(5));
    let reader = control.prepare_pressed(start::Press { host_ns: 3_000, fallback: Some(FALLBACK) }).unwrap();
    let (mut mapping, input_start) = start::mapping::pair(reader.clone(), key);
    assert!(publisher.start_placed(reader.ticket(), point(0), Some(2_000), true));
    assert!(mapping.service(None, None));
    assert_eq!(input_start.frame(), Ok(Some(2_000)));
    assert_eq!(input_start.press(), Some(start::mapping::PressFrame::Fallback(FALLBACK)));
}

/// Without a press nothing is placed for one, on any path.
#[test]
fn a_start_without_a_press_places_none() {
    let (key, _fitter, map) = fitted(21);
    let callback = 1_000_000_000 + ns(21 * BLOCK);
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(6));
    let reader = control.prepare().unwrap();
    let (mut mapping, input_start) = start::mapping::pair(reader.clone(), key);
    assert!(publisher.start(reader.ticket(), point(callback - 5_000_000)));
    assert!(mapping.service(Some(map), Some(callback + 1_000_000)));
    assert!(input_start.frame().unwrap().is_some());
    assert_eq!(input_start.press(), None);
}
