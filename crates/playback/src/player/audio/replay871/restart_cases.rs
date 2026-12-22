//! A take across a stream restart (required before device clock adoption).
//!
//! The restart cases close the recorded input and reopen it under a new generation between arming
//! and the latch, while the take's placement is pending, and after it committed, with the output map
//! continuous; and, the mirror, close the output across the latch and open a new generation. In
//! production a device change rebuilds the callback state with the new generation's key
//! (`player/device/open.rs` 302-363), which the replay does not drive: here the callback keeps the
//! key it was built with and is handed the new generation's snapshots, so the output case freezes
//! the transport's generation fence, not a device change. The existing
//! `restart_a_b_a_never_reuses_old_observations_events_or_take_placement` (`device_clock/tests.rs`)
//! pins what these do not: a fitter refusing another generation's observations (counted as
//! stale), both conversions refusing another generation's key on fitted maps built directly, and
//! the test-only host-event placement refusing an old key; these pin what it does not: the take's
//! placement and stored quality across the restart through the worker, the latch and the reader.
use super::placement_cases::{Placement, SETTLE};
use super::synth::{CALLBACK, Gen, MS, STEP, TICK};
use super::witness;
use crate::device_clock::Direction;

/// The input closes at `close` and generation 53 opens 10 ms later; the take stays armed on the
/// closed generation.
fn input_restart(name: &'static str, note: &str, close_after_record: i64, run_after_record: u64) {
    let mut p = Placement::new(name, note);
    let close = u64::try_from(i128::from(p.record) + i128::from(close_after_record)).unwrap();
    p.until = p.record + run_after_record;
    p.input_until = Some(close - 1);
    let mut again = Gen::new("i2", 53, Direction::Input, 48_000, 1_024, 0);
    again.start = close + 10 * MS;
    again.callbacks = (0..).take_while(|&k| again.callback(k).0 <= p.until).count() as u64;
    let until = p.until;
    witness(&p.build(false, "", |s| {
        s.at(close, CALLBACK, "close i".to_string());
        s.stream(again.clone(), again.start);
        s.worker("i2", again.start + 2 * TICK, until, 2 * TICK);
    }));
}

/// The input restarts between arming and the latch (100 ms before Record).
#[test]
fn replay871_input_restart_between_arming_and_the_latch() {
    input_restart(
        "replay871_input_restart_between_arming_and_the_latch",
        "the input closes 100 ms before Record and reopens as generation 53 10 ms later; the take was armed on generation 52",
        -100 * MS as i64,
        SETTLE,
    );
}

/// The input restarts while the latched take's placement is pending (40 ms after Record).
#[test]
fn replay871_input_restart_while_the_placement_is_pending() {
    input_restart(
        "replay871_input_restart_while_the_placement_is_pending",
        "the input closes 40 ms after Record, before the placement commits, and reopens as generation 53",
        40 * MS as i64,
        SETTLE,
    );
}

/// The input restarts after the take's placement committed (400 ms after Record).
#[test]
fn replay871_input_restart_after_the_placement_committed() {
    input_restart(
        "replay871_input_restart_after_the_placement_committed",
        "the input closes 400 ms after Record, after the placement committed, and reopens as generation 53",
        400 * MS as i64,
        500 * MS,
    );
}

/// The mirror: the output closes 30 ms before Record and generation 61 opens 5 ms later; the
/// callback, built for generation 51, polls the new generation's reader (see the module note).
#[test]
fn replay871_output_restart_across_the_latch() {
    let mut p = Placement::new(
        "replay871_output_restart_across_the_latch",
        "the output closes 30 ms before Record; generation 61 opens 5 ms later and its reader feeds the callback built for generation 51",
    );
    let close = p.record - 30 * MS;
    p.until = p.record + SETTLE;
    p.output_until = Some(close - 1);
    let mut again = Gen::new("o2", 61, Direction::Output, 48_000, 1_024, 0);
    again.start = close + 5 * MS;
    again.callbacks = (0..).take_while(|&k| again.callback(k).0 <= p.until).count() as u64;
    let until = p.until;
    witness(&p.build(false, "", |s| {
        s.at(close, CALLBACK, "close o".to_string());
        let times = s.stream(again.clone(), again.start);
        for t in times {
            s.after(t, "obs o2 ", format!("daw.render o2 now={t} frames=1024"));
        }
        let mut t = again.start + 4 * TICK;
        while t <= until {
            s.at(t, STEP, format!("step o2 now={t}"));
            t += 4 * TICK;
        }
    }));
}
