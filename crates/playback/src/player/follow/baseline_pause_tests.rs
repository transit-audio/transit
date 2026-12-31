//! The received unit over pauses: silence between Stop and Continue, a master that goes on clocking
//! while stopped, silence while running up to its limit and past it, and what returns after that.
//!
//! PRESENT BEHAVIOR, recorded so that a replacement of the estimator or of the count can be compared
//! with it. A line pinned here is not a statement that the outcome is the wanted one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::baseline_unit::In::{Clock, Continue, Poll, Start, Stop};
use super::baseline_unit::{Facts, In, Row, Unit, clocks, pinned, play};

const COLD: &str = "25.000 provisional, limit 12000.000, steps 0";
const AT_20: &str = "20.000 measured, limit 480.000, steps 0";
const HELD_20: &str = "20.000 held, limit 480.000, steps 0";
/// The silence limit at 20 ms per Clock.
const LIMIT: f64 = 480.0;
const NS: f64 = 0.000_001;

/// Start, Clocks at 0, 20, 40 and 60 ms.
fn running() -> Vec<In> {
    [vec![Start], clocks(&[0.0, 20.0, 40.0, 60.0])].concat()
}

/// The tail of what `then` says after [`running`].
fn after(then: &[In]) -> Vec<Facts> {
    play(&[&running(), then].concat()).split_off(running().len())
}

fn said(facts: &[Facts]) -> Vec<(&str, &str)> {
    facts.iter().map(|f| (f.tempo.as_str(), f.transport.as_str())).collect()
}

/// Stop, silence, Continue: whatever the pause, below the silence limit, at it or past it, the tempo
/// and the count go on as if it had not been, and nothing is lost.
#[test]
fn a_silent_pause_between_stop_and_continue_leaves_the_tempo_and_the_count() {
    for pause in [40.0, 100.0, 200.0, LIMIT, LIMIT + NS, 700.0] {
        let at = 60.0 + pause;
        let facts = after(&[Stop, Continue, Clock(at), Clock(at + 20.0), Clock(at + 40.0)]);
        let expected =
            [(AT_20, "stopped"), (AT_20, "continue pending"), (AT_20, "running, tick 4"), (AT_20, "running, tick 5"), (AT_20, "running, tick 6")];
        assert_eq!(said(&facts), expected, "a pause of {pause} ms");
    }
}

/// The same silence with no Stop: it becomes a tempo, the slower the longer it was, until the limit;
/// past it the count is lost and the tempo starts again.
#[test]
fn a_silence_while_running_is_measured_as_a_tempo_up_to_the_limit() {
    let slow = [
        (40.0, "30.000 measured, limit 720.000, steps 1", "26.000 measured, limit 624.000, steps 1"),
        (100.0, "60.000 measured, limit 1440.000, steps 1", "44.000 measured, limit 1056.000, steps 1"),
        (200.0, "110.000 measured, limit 2640.000, steps 1", "74.000 measured, limit 1776.000, steps 1"),
        (LIMIT, "250.000 measured, limit 6000.000, steps 1", "158.000 measured, limit 3792.000, steps 1"),
    ];
    for (silence, second, third) in slow {
        let at = 60.0 + silence;
        let facts = after(&[Clock(at), Clock(at + 20.0), Clock(at + 40.0)]);
        assert_eq!(said(&facts), [(AT_20, "running, tick 4"), (second, "running, tick 5"), (third, "running, tick 6")], "a silence of {silence} ms");
    }
    for silence in [LIMIT + NS, 700.0] {
        let at = 60.0 + silence;
        let facts = after(&[Clock(at), Clock(at + 20.0), Clock(at + 40.0)]);
        let expected = [
            (HELD_20, "running, tick 4, marked, no anchor, expired, broken"),
            (AT_20, "running, tick 5, marked, no anchor"),
            (AT_20, "running, tick 6, marked, no anchor"),
        ];
        assert_eq!(said(&facts), expected, "a silence of {silence} ms");
    }
}

/// A master that clocks while stopped, its Clocks shifted at the Stop and again at the Continue: the
/// shifts are not measured, and the stopped Clocks do not count.
#[test]
fn clocks_through_a_stop_keep_the_tempo_whatever_their_shift() {
    for (stopped, resumed) in [([80.0, 100.0], [120.0, 140.0]), ([88.0, 108.0], [134.0, 154.0])] {
        let facts = after(&[&[Stop], &clocks(&stopped)[..], &[Continue], &clocks(&resumed)].concat());
        let expected = [
            (AT_20, "stopped"),
            (AT_20, "stopped"),
            (AT_20, "stopped"),
            (AT_20, "continue pending"),
            (AT_20, "running, tick 4"),
            (AT_20, "running, tick 5"),
        ];
        assert_eq!(said(&facts), expected, "{stopped:?} then {resumed:?}");
    }
}

/// A master that comes back from a Stop at another tempo (30 ms per Clock after 20): the intervals
/// from before the Stop stay in the measurement, so the tempo in use is wrong for five Clocks, until a
/// step is found. After a Start, by contrast, the second Clock measures it.
#[test]
fn a_tempo_changed_during_a_stop_is_mixed_with_the_old_one() {
    let resumed: Vec<f64> = (0..10).map(|n| 200.0 + 30.0 * f64::from(n)).collect();
    let periods = |instructions: &[In]| -> Vec<String> {
        let facts = after(&[instructions, &clocks(&resumed)].concat());
        facts[instructions.len()..].iter().map(|f| f.tempo.split(", ").next().unwrap().to_string()).collect()
    };
    let measured = |ms: &[&str]| ms.iter().map(|ms| format!("{ms} measured")).collect::<Vec<_>>();
    let mixed = ["20.000", "20.909", "22.857", "25.000", "25.000", "30.000", "30.000", "30.000", "30.000", "30.000"];
    assert_eq!(periods(&[Stop, Continue]), measured(&mixed));
    let started = periods(&[Stop, Start]);
    assert_eq!((started[0].as_str(), &started[1..]), ("20.000 held", &measured(&["30.000"; 9])[..]));
}

/// A late Clock is held out of the measurement until the next one; when a Stop and a Continue come
/// first, it joins it instead, and the gap before it reads as a slower tempo for four Clocks after the
/// Continue. (Without the late Clock the same stream keeps 20 ms, as every pause above.)
#[test]
fn a_late_clock_before_a_stop_joins_the_measurement_at_the_continue() {
    let resumed: Vec<f64> = (0..10).map(|n| 300.0 + 20.0 * f64::from(n)).collect();
    let facts = after(&[&[Clock(130.0), Stop, Continue], &clocks(&resumed)[..]].concat());
    let periods: Vec<&str> = facts.iter().map(|f| f.tempo.split(' ').next().unwrap()).collect();
    assert_eq!(periods[..3], ["20.000"; 3], "the late Clock, the Stop, the Continue");
    assert_eq!(periods[3..7], ["30.000", "29.524", "28.333", "26.667"]);
    assert_eq!(periods[7..], ["20.000"; 6], "a step");
    assert_eq!(facts.last().unwrap().tempo, "20.000 measured, limit 480.000, steps 1");
}

/// A Continue while the master runs changes no position, and still keeps the interval it falls in out
/// of the measurement: a 100 ms gap with it is not a tempo, and without it is one.
#[test]
fn a_continue_while_running_only_parts_the_measurement() {
    let facts = after(&[Continue, Clock(160.0), Clock(180.0)]);
    assert_eq!(said(&facts), [(AT_20, "running, tick 3"), (AT_20, "running, tick 4"), (AT_20, "running, tick 5")]);
}

/// The unit's silence limit is 24 periods in force: not at it, one nanosecond past it. A stall keeps
/// the count and takes the anchor; the Clock that ends it leaves the count marked and without one, and
/// a Continue does not bring it back; Stop then Continue does.
#[test]
fn a_silence_past_the_limit_loses_the_anchor_until_stop_and_continue() {
    let rows: [Row; 15] = [
        (Start, COLD, "start pending"),
        (Clock(0.0), COLD, "running, tick 0"),
        (Clock(20.0), AT_20, "running, tick 1"),
        (Clock(40.0), AT_20, "running, tick 2"),
        (Clock(60.0), AT_20, "running, tick 3"),
        (Poll(540.0), AT_20, "running, tick 3"),
        (Poll(540.000_001), AT_20, "running, tick 3, no anchor, stalled, expired"),
        (Poll(900.0), AT_20, "running, tick 3, no anchor, stalled"),
        (Clock(1000.0), HELD_20, "running, tick 4, marked, no anchor, broken"),
        (Clock(1020.0), AT_20, "running, tick 5, marked, no anchor"),
        (Continue, AT_20, "running, tick 5, marked, no anchor"),
        (Clock(1040.0), AT_20, "running, tick 6, marked, no anchor"),
        (Stop, AT_20, "stopped"),
        (Continue, AT_20, "continue pending"),
        (Clock(1060.0), AT_20, "running, tick 7, marked"),
    ];
    pinned("silence, Clock, Continue, Stop, Continue", &rows);
}

/// An instruction before any Clock returns ends the stall: after a Start or a Stop then Continue the
/// next Clock counts with an anchor and unmarked; a Continue alone changes nothing.
#[test]
fn an_instruction_during_a_stall_decides_what_the_next_clock_is() {
    let past = Poll(60.0 + LIMIT + NS);
    let stalled = (AT_20, "running, tick 3, no anchor, stalled, expired");
    assert_eq!(
        said(&after(&[past, Start, Clock(1000.0), Clock(1020.0)])),
        [stalled, (HELD_20, "start pending, ended by instruction"), (HELD_20, "running, tick 0"), (AT_20, "running, tick 1")]
    );
    assert_eq!(
        said(&after(&[past, Stop, Continue, Clock(1000.0)])),
        [stalled, (AT_20, "stopped, ended by instruction"), (AT_20, "continue pending"), (AT_20, "running, tick 4")]
    );
    assert_eq!(
        said(&after(&[past, Continue, Clock(1000.0)])),
        [stalled, (AT_20, "running, tick 3, no anchor, stalled"), (HELD_20, "running, tick 4, marked, no anchor, broken")]
    );
}

/// The limit after each pinned tempo change is 24 of the period it left in force, whatever the tempo
/// before was: a step to a faster tempo shortens it, a gap taken for a slow tempo stretches it.
#[test]
fn the_silence_limit_follows_the_newest_measurement() {
    let cases: [(&[In], f64); 7] = [
        (&[], 480.0),
        (&[Clock(68.0)], 192.0),
        (&[Clock(70.0)], 480.0),
        (&[Clock(70.0), Clock(80.0)], 240.0),
        (&[Start, Clock(100.0), Clock(110.0)], 240.0),
        (&[Clock(160.0), Clock(180.0)], 1_440.0),
        (&[Clock(160.0), Clock(180.0), Clock(200.0), Clock(220.0)], 480.0),
    ];
    for (then, limit) in cases {
        let script = [&running(), then].concat();
        let Some(In::Clock(newest)) = script.last().copied() else { panic!("ends with a Clock") };
        let mut unit = Unit::open(Some(25.0));
        for &input in &script {
            unit.send(input);
        }
        let at = unit.send(Poll(newest + limit)).transport;
        assert!(!at.contains("expired"), "{then:?}: expired at {limit} ms: {at}");
        let past = unit.send(Poll(newest + limit + NS)).transport;
        assert!(past.ends_with("no anchor, stalled, expired"), "{then:?}: 1 ns past {limit} ms: {past}");
        let back = unit.send(Clock(newest + limit + 10.0)).transport;
        assert!(back.ends_with("marked, no anchor, broken"), "{then:?}: the Clock after it: {back}");
    }
}

/// Before any measurement the unit waits 24 ticks at 5 BPM, 12 s; the saved tempo does not shorten it.
#[test]
fn a_cold_source_expires_after_twelve_seconds() {
    pinned(
        "Start, 0, silence",
        &[
            (Start, COLD, "start pending"),
            (Clock(0.0), COLD, "running, tick 0"),
            (Poll(12_000.0), COLD, "running, tick 0"),
            (Poll(12_000.000_001), COLD, "running, tick 0, no anchor, stalled, expired"),
            (Clock(12_010.0), COLD, "running, tick 1, marked, no anchor, broken"),
            (Clock(12_030.0), AT_20, "running, tick 2, marked, no anchor"),
        ],
    );
}

/// A source that is stopped, or waits for a Start's or a Continue's first Clock, is never lost.
#[test]
fn a_stopped_or_pending_source_never_expires() {
    for wait in [&[Stop][..], &[Stop, Continue], &[Start]] {
        let facts = after(&[wait, &[Poll(60_000.0)]].concat());
        let last = facts.last().unwrap();
        assert!(!last.transport.contains("expired") && !last.transport.contains("stalled"), "{wait:?}: {last:?}");
    }
}
