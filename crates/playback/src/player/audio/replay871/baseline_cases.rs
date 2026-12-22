//! Legacy-side baselines for a declared difference (the fixture README's legacy section): an
//! arithmetic failure in the OUTPUT stream's fit. Today the fit takes it as a possible step and the
//! map returns once the newest points span the minimum fit span; the shared library keeps the
//! failure as its own outcome and its window, so its map returns later. These cases freeze what
//! transit does today and are re-recorded at adoption with a reviewed diff, so each runs only a few
//! events past its point.
//!
//! The input that produces it here: the output's backend clock jumps forward by 2^40 + 1 ns (about
//! 18.3 minutes) while host time runs on, so one fit window holds backend times further apart than
//! the fit's local arithmetic represents.
use super::placement_cases::{Placement, SETTLE, callback_at};
use super::synth::{DAW, Gen, MS, Mod, OPENED, READ, Script, TICK};
use super::{first_difference, read_fixture, witness};
use crate::device_clock::Direction;

const JUMP: i64 = (1 << 40) + 1;
const NOTE: &str = "a baseline for a declared difference: transit's legacy handling of an arithmetic failure in the fit";

/// (c) The fit alone: 60 steady callbacks, then the backend clock jumps and valid observations go
/// on. Frozen: every update's outcome (the arithmetic failures, the step restart, warming up), the
/// step at which a map is readable again, what a reader holding the snapshot from before the
/// failure gets at times through its horizon, and each step's drained count.
#[test]
fn replay871_baseline_output_fit_arithmetic_failure() {
    let mut s = Script::new(
        "replay871_baseline_output_fit_arithmetic_failure",
        "the output's backend clock jumps 2^40 + 1 ns at callback 60, host time running on",
    );
    s.note(NOTE);
    let mut g = Gen::new("o", 71, Direction::Output, 48_000, 256, 100);
    g.mods = vec![(60, Mod::Backend(JUMP))];
    s.stream(g.clone(), g.start);
    let end = g.callback(g.callbacks - 1).0;
    s.worker("o", OPENED + TICK, end + TICK, TICK);
    // The snapshot just before the failure, queried through its horizon.
    let last = g.callback(59).0;
    let jumped = g.callback(60).0;
    s.at(jumped - 1, READ, format!("read o now={}", jumped - 1));
    for now in [jumped + 10 * MS, last + 100 * MS, last + 100 * MS + 1] {
        s.at(jumped - 1, READ, format!("f2h o now={now} frame=15000"));
    }
    // Readers after the failure, every 10 ms until the map is back and a little after.
    let mut t = jumped + 10 * MS;
    while t <= end {
        s.read("o", t, &[], &[]);
        t += 10 * MS;
    }
    witness(&s);
}

/// (d) A take committed before the arithmetic failure: its lines checked before and after are the
/// same.
#[test]
fn replay871_baseline_committed_take_then_arithmetic_failure() {
    let mut p = Placement::new(
        "replay871_baseline_committed_take_then_arithmetic_failure",
        "the take is checked 280 ms after Record; the output's backend clock jumps 2^40 + 1 ns at 300 ms; checked again",
    );
    p.s.note(NOTE);
    let jump = p.record + 300 * MS;
    p.o.mods = vec![(callback_at(&p.o, jump), Mod::Backend(JUMP))];
    p.until = jump + 250 * MS;
    let check = p.record + 280 * MS;
    witness(&p.build(false, "", |s| s.at(check, DAW, "daw.check".to_string())));
    let expected = read_fixture("replay871_baseline_committed_take_then_arithmetic_failure.expected");
    let takes: Vec<&str> = expected.lines().filter(|l| l.contains(" daw.take ")).map(|l| l.split_once(' ').unwrap().1).collect();
    assert_eq!(takes.len(), 2);
    assert!(takes[0].contains("input=frame="), "the take was placed before the failure: {}", takes[0]);
    assert!(first_difference(takes[0], takes[1]).is_none(), "the committed take moved:\n{}\n{}", takes[0], takes[1]);
}

/// (e) Record pressed in the interval without a map after the failure (the jump 30 ms before
/// Record): the wait or the fallback, the latch, the placement and the stored quality, for a
/// separate input with valid stamps and for a duplex interface.
fn record_during(name: &'static str, duplex: bool) {
    let mut p = if duplex {
        Placement::bare(name, "a duplex interface; the output's backend clock jumps 2^40 + 1 ns 30 ms before Record")
    } else {
        Placement::new(name, "a separate input; the output's backend clock jumps 2^40 + 1 ns 30 ms before Record")
    };
    if duplex {
        p.s.note("o and i: one duplex driver at 48 kHz, 1024-frame blocks, one callback per block: capture delivered, then render");
        p.o.after_block = true;
        p.shared = true;
        p.duplex = true;
    }
    p.s.note(NOTE);
    p.o.mods = vec![(callback_at(&p.o, p.record - 30 * MS), Mod::Backend(JUMP))];
    p.until = p.record + 200 * MS + SETTLE;
    witness(&p.build(false, "", |_| {}));
}

#[test]
fn replay871_baseline_record_during_arithmetic_failure() {
    record_during("replay871_baseline_record_during_arithmetic_failure", false);
}

#[test]
fn replay871_baseline_record_during_arithmetic_failure_duplex() {
    record_during("replay871_baseline_record_during_arithmetic_failure_duplex", true);
}
