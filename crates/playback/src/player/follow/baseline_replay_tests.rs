//! The received unit's tempo estimate on short exact streams, Clock by Clock: a very early Clock, one
//! exactly half a period early, a fresh Start, a pause between Stop and Continue, a gap.
//!
//! PRESENT BEHAVIOR, recorded so that a replacement of the estimator can be compared with it. A line
//! pinned here is not a statement that the outcome is the wanted one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::baseline_unit::In::{Clock, Continue, Start, Stop};
use super::baseline_unit::{Row, pinned, play};

const COLD: &str = "25.000 provisional, limit 12000.000, steps 0";
const AT_20: &str = "20.000 measured, limit 480.000, steps 0";
const HELD_20: &str = "20.000 held, limit 480.000, steps 0";

/// Start, then Clocks at 0, 20, 40 and 60 ms: 125 BPM.
const STARTED: [Row; 5] = [
    (Start, COLD, "start pending"),
    (Clock(0.0), COLD, "running, tick 0"),
    (Clock(20.0), AT_20, "running, tick 1"),
    (Clock(40.0), AT_20, "running, tick 2"),
    (Clock(60.0), AT_20, "running, tick 3"),
];

/// The rows after [`STARTED`]; and without that Start, the same tempo facts at every line, with the
/// source stopped until an instruction of the rows themselves starts it.
fn both(what: &str, rows: &[Row]) {
    let started = [&STARTED, rows].concat();
    pinned(what, &started);
    let stopped: Vec<_> = started[1..].iter().map(|r| r.0).collect();
    let runs_from = stopped.iter().position(|i| matches!(i, Start | Continue)).unwrap_or(stopped.len());
    for (n, facts) in play(&stopped).iter().enumerate() {
        assert_eq!(facts.tempo, started[n + 1].1, "{what}, never started: line {n}, {:?}", stopped[n]);
        assert_eq!(facts.transport == "stopped", n < runs_from, "{what}, never started: line {n}, {:?}: {facts:?}", stopped[n]);
    }
}

/// 12 ms early: the new tempo at once, and the silence limit with it.
#[test]
fn a_clock_more_than_half_a_period_early_is_a_new_tempo_at_once() {
    both(
        "60, 68",
        &[
            (Clock(68.0), "8.000 measured, limit 192.000, steps 1", "running, tick 4"),
            (Clock(76.0), "8.000 measured, limit 192.000, steps 1", "running, tick 5"),
        ],
    );
}

/// 10 ms early, exactly half a period: not adopted. The tempo and the limit stay until the next
/// Clock says which it was.
#[test]
fn a_clock_exactly_half_a_period_early_waits_for_the_next() {
    both("60, 70, 80", &[(Clock(70.0), AT_20, "running, tick 4"), (Clock(80.0), "10.000 measured, limit 240.000, steps 1", "running, tick 5")]);
}

/// A Start clears the measurement: its first Clock has none, and the last measured period is used
/// until the second Clock measures afresh.
#[test]
fn a_start_measures_afresh_from_its_second_clock() {
    both(
        "60, Start, 100, 110",
        &[
            (Start, HELD_20, "start pending"),
            (Clock(100.0), HELD_20, "running, tick 0"),
            (Clock(110.0), "10.000 measured, limit 240.000, steps 0", "running, tick 1"),
        ],
    );
}

/// Two Starts before any measurement: nothing to hold but the saved tempo.
#[test]
fn a_start_before_any_measurement_leaves_the_saved_tempo() {
    pinned(
        "Start, 0, Start, 20, 40, Start",
        &[
            (Start, COLD, "start pending"),
            (Clock(0.0), COLD, "running, tick 0"),
            (Start, COLD, "start pending"),
            (Clock(20.0), COLD, "running, tick 0"),
            (Clock(40.0), AT_20, "running, tick 1"),
            (Start, HELD_20, "start pending"),
        ],
    );
}

/// A pause between Stop and Continue is not a tempo: the estimate is the same through it, and is
/// never absent.
#[test]
fn a_pause_between_stop_and_continue_is_not_measured() {
    let rows = [
        (Stop, AT_20, "stopped"),
        (Continue, AT_20, "continue pending"),
        (Clock(260.0), AT_20, "running, tick 4"),
        (Clock(280.0), AT_20, "running, tick 5"),
    ];
    pinned("60, Stop, Continue, 260, 280", &[&STARTED[..], &rows].concat());
    // Never started, the Continue counts from transit's own position, tick 0.
    let never = play(&[Clock(0.0), Clock(20.0), Clock(40.0), Clock(60.0), Stop, Continue, Clock(260.0), Clock(280.0)]);
    assert!(never[1..].iter().all(|f| f.tempo == AT_20), "{never:?}");
    let said: Vec<&str> = never[5..].iter().map(|f| f.transport.as_str()).collect();
    assert_eq!(said, ["continue pending", "running, tick 0", "running, tick 1"]);
}

/// A 100 ms interval in a 20 ms stream: held out at first, then taken as a step to 60 ms per Clock;
/// the third Clock after the gap is then early enough to be a new tempo at once.
#[test]
fn a_gap_is_a_slow_tempo_for_two_clocks_and_then_an_early_clock() {
    both(
        "60, 160, 180, 200, 220",
        &[
            (Clock(160.0), AT_20, "running, tick 4"),
            (Clock(180.0), "60.000 measured, limit 1440.000, steps 1", "running, tick 5"),
            (Clock(200.0), "44.000 measured, limit 1056.000, steps 1", "running, tick 6"),
            (Clock(220.0), "20.000 measured, limit 480.000, steps 2", "running, tick 7"),
            (Clock(240.0), "20.000 measured, limit 480.000, steps 2", "running, tick 8"),
        ],
    );
}
