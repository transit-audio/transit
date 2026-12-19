//! ADR 0073 rule 3.13: the press of a punch in on the fly is placed on the input by the same path
//! as its latch. Where the latch falls back to its duplex ordinal, the press falls back to its own
//! committed frame, with the input history generation it was read from. A start without a press
//! places none, on any path.
use super::*;
use crate::device_clock::{self, ClockKey, Direction};

const RATE: u64 = 48_000;
const BLOCK: u64 = 2048;

fn input_key() -> ClockKey {
    let (_, clock) = device_clock::stream_clock(Direction::Input, RATE as u32).unwrap();
    clock.key()
}

fn ns(frames: u64) -> u64 {
    (u128::from(frames) * 1_000_000_000 / u128::from(RATE)) as u64
}

fn point(host_ns: u64) -> start::Point {
    start::Point { host_ns, output_frame: 9_000, position: crate::timeline_map::Position { sample: 0, fraction: 0, denominator: 1 } }
}

const FALLBACK: start::PressFallback = start::PressFallback { generation: 77, frame: 1_234 };

/// A duplex latch with no timing of its own falls back to its ordinal at once; its press falls
/// back to its own committed frame, with the generation it was read from.
#[test]
fn a_degraded_duplex_latch_puts_its_press_at_the_committed_fallback() {
    let key = input_key();
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(5));
    let reader = control.prepare_pressed(start::Press { host_ns: 3_000, fallback: Some(FALLBACK) }).unwrap();
    let (mut mapping, input_start) = start::mapping::pair(reader.clone(), key);
    control.input_progress().publish(BLOCK, BLOCK);
    assert!(publisher.start_placed(reader.ticket(), point(0), Some(2_000), true));
    let history = start::observed::History::clean_for_test(key, RATE as u32, BLOCK as u32, 1_000_000_000, 2 * BLOCK);
    assert!(mapping.service(Some(&history), None));
    assert_eq!(input_start.frame(), Ok(Some(2_000)));
    assert_eq!(input_start.press(), Some(start::mapping::PressFrame::Fallback(FALLBACK)));
}

/// Without a press nothing is placed for one, on any path.
#[test]
fn a_start_without_a_press_places_none() {
    let key = input_key();
    let history = start::observed::History::clean_for_test(key, RATE as u32, BLOCK as u32, 1_000_000_000, 40 * BLOCK);
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(6));
    let reader = control.prepare().unwrap();
    let (mut mapping, input_start) = start::mapping::pair(reader.clone(), key);
    assert!(publisher.start(reader.ticket(), point(1_000_000_000 + ns(21 * BLOCK))));
    assert!(mapping.service(Some(&history), Some(1_000_000_000 + ns(40 * BLOCK) + 5_000_000)));
    assert_eq!(input_start.frame(), Ok(Some(21 * BLOCK)));
    assert_eq!(input_start.press(), None);
}
