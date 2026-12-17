//! The next lap predicted ahead of its wrap's record on a Pattern port with a negative Delay (ADR
//! 0043 amendment 2026-12-09, items 3 and 9; #804): the Wrap record that matches the prediction
//! confirms it in place; one that does not is refused, and the record takes main's path. Every
//! record, time and outcome is injected (the fixture of `tests.rs`: 48 kHz, 120 BPM, one clock
//! period is 1000 samples).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocks};
use super::*;

/// How far ahead of its presentation a record is observed.
const LATENCY: u64 = 10_000_000;
/// The port's Delay: 40 ms, beyond the record lead.
const DELAY_NS: u64 = 40_000_000;

/// A one-bar loop from song zero.
fn bar() -> Range {
    Range { start: 0, end: 96_000 }
}

/// A Pattern port with Clock and Delay -40 ms, played into the loop at frame 48 000 (lap 1 ends at
/// frame 144 000) and run until 10 ms before that wrap's presentation: the first two Clocks of lap
/// 2 (due 40 and 19.2 ms before it) are out.
fn played() -> Rig {
    let config = PortConfig { transport: true, song_position: false, clock: true, idle_clock: true, output_delay_ms: -40.0 };
    let mut rig = Rig::new(config);
    rig.sender.set_idle_tempo(120.0, H0);
    rig.feed(looped(record(0, AppliedKind::Start, 0, true, 48_000), bar()), H0);
    let sent = clocks(&rig.run_all(H0, at(144_000) - LATENCY));
    assert_eq!(&sent[sent.len() - 2..], [at(144_000) - DELAY_NS, at(145_000) - DELAY_NS], "lap 2's first two Clocks predicted");
    rig
}

/// The Wrap record at the predicted frame confirms the prediction: lap 2's Clocks go on their
/// deadlines, each once. A Wrap record 100 ms (4800 frames) away from the predicted frame is not
/// that wrap: it is refused, the prediction removed and the record carried as on main (its lap's
/// crossings already past when it is read grow the run's constant lateness, counted, with no
/// fault). Adopted as the predicted wrap instead, the run would be retimed from a record that is
/// not its wrap and catch its 100 ms up silently (nothing counted).
#[test]
fn only_the_wrap_predicted_confirms_the_prediction() {
    let mut rig = played();
    rig.feed(looped(record(1, AppliedKind::Wrap, 0, true, 144_000), bar()), at(144_000) - LATENCY);
    let after = clocks(&rig.run_all(at(144_000) - LATENCY, at(150_000)));
    let expected: Vec<u64> =
        (2..10).map(|j| at(144_000 + 1_000 * j) - DELAY_NS).filter(|&d| d >= at(144_000) - LATENCY && d <= at(150_000)).collect();
    assert_eq!(&after[..expected.len()], expected, "confirmed: lap 2 on its deadlines");
    assert_eq!((rig.sender.counts(0).faults, rig.sender.counts(0).late_runs), (0, 0));

    let mut rig = played();
    rig.feed(looped(record(1, AppliedKind::Wrap, 0, true, 139_200), bar()), at(144_000) - LATENCY);
    let _ = rig.run_all(at(144_000) - LATENCY, at(200_000));
    let counts = rig.sender.counts(0);
    assert_eq!(counts.faults, 0, "the mismatched Wrap was refused and carried as on main: {counts:?}");
    assert_eq!(counts.late_runs, 1, "its overdue crossings grew the constant lateness once: {counts:?}");
}
