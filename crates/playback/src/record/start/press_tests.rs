//! The press of a punch in on the fly on the record-start state (ADR 0073 definition 1.6, rule
//! 3.13): it travels with its ticket, from Main's preparation to the writer and the audio thread.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

const PRESS: Press = Press { host_ns: 5_000_000, fallback: Some(PressFallback { generation: 7, frame: 99 }) };

#[test]
fn a_press_travels_with_its_ticket_and_no_other_ticket_has_it() {
    let (mut control, publisher) = pair(EngineEpoch(1));
    let pressed = control.prepare_pressed(PRESS).unwrap();
    assert_eq!(pressed.press(), Some(PRESS));
    assert_eq!(publisher.pending_press(), Some((pressed.ticket(), PRESS.host_ns)), "the audio thread sees the pending press");
    // A later ticket without a press: the old reader no longer names a press, the new one has none.
    let plain = control.prepare().unwrap();
    assert_eq!(pressed.press(), None, "a superseded ticket's press is gone");
    assert_eq!(plain.press(), None);
    assert_eq!(publisher.pending_press(), None);
}

#[test]
fn the_press_stays_with_a_started_pass_and_is_pending_only_before_its_latch() {
    let (mut control, mut publisher) = pair(EngineEpoch(1));
    let reader = control.prepare_pressed(Press { host_ns: 42, fallback: None }).unwrap();
    assert!(publisher.waiting(reader.ticket()));
    assert_eq!(publisher.pending_press(), Some((reader.ticket(), 42)), "a start waiting for the clock still has its press pending");
    let point = Point { host_ns: 1, output_frame: 2, position: crate::timeline_map::Position { sample: 3, fraction: 0, denominator: 1 } };
    assert!(publisher.start(reader.ticket(), point));
    assert_eq!(publisher.pending_press(), None, "latched: no longer pending");
    assert_eq!(reader.press(), Some(Press { host_ns: 42, fallback: None }), "the writer reads it after the latch");
}

#[test]
fn reading_a_pending_press_allocates_nothing() {
    let (mut control, publisher) = pair(EngineEpoch(1));
    let _reader = control.prepare_pressed(PRESS).unwrap();
    let (seen, heap) = transit_rt::testing::measure(|| publisher.pending_press());
    assert!(heap.is_zero(), "{heap:?}");
    assert!(seen.is_some());
}
