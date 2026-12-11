//! ADR 0066's known limits of the running clock, pinned to their documented bounds (the maintainer's
//! acceptance on #784: "Each must have regression coverage and documented bounds"): (a) the
//! earliness of a run-limit bridge and the lateness tolerance of its clocks. The fixture of
//! `tests.rs` and the play harness of `clock_bridge.rs`: 48 kHz, 120 BPM (one clock period is 1000
//! frames, 20.833 ms), every record, time and outcome injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::clocked;
use super::clock_bridge::{Play, bases, delayed};
use super::clock_review::receive;
use super::*;

/// One clock period at 120 BPM, frames.
const PERIOD: u64 = 1000;

/// The frame at or after `frame` that `host` can present exactly (a multiple of 3).
fn whole(frame: u64) -> u64 {
    frame.div_ceil(3) * 3
}

/// Limit (a), the earliness of a merged bridge (section 6, the run limit): at Delay +300 ms the
/// queue holds the Start's run and seven Basis runs (crossings 49 to 55); then `m` records, one per
/// crossing, each just after it, drop the newest queued run in turn, so each drop folds the bridge
/// the dropped run carried into the incoming one. The last record's run carries one bridge of
/// n = m + 1 clocks for crossings 55 to 55 + m, evenly spaced from crossing 55's deadline to its own
/// boundary, which lies a frame or two after crossing 55 + m. At one tempo clock j of the bridge comes
/// j times (period - spacing) early: the last, n - 1, comes just under (n - 1)/n of a period early,
/// the record's bound, never a whole pulse, never late; the clock after the bridge is on its beat;
/// the count is exact. Measured worst (m = 1 to 7): 0.8741 of a period at n = 8 (bound 0.875).
/// Base failure: none (the bound holds since T2); the guard is against a bridge that spaces its
/// clocks over more than the dropped span. Control: `Bridge::deadline` spaces over `count - 1`
/// instead of `count` (the last clock lands on the boundary: a whole spacing early, past the bound).
#[test]
fn a_merged_bridge_comes_less_than_n_minus_one_over_n_of_a_period_early_and_the_next_clock_is_on_its_beat() {
    let delay = 300.0;
    let mut worst = 0.0f64;
    for m in 1..=7u64 {
        let mut play = Play::new(delayed(clocked(), delay), None);
        play.run_to(host(96_000));
        bases(&mut play, 1, 6, None);
        // R7 from crossing 55 (frame 103 000).
        play.feed(record(7, AppliedKind::Basis, 54_600, true, 102_600));
        // R8 .. R(7 + m), each a frame or two after crossing 55 + j.
        let mut last = 0;
        for j in 1..=m {
            last = whole(103_000 + PERIOD * j + 1);
            play.feed(record(7 + j, AppliedKind::Basis, last as i64 - 48_000, true, last));
        }
        play.run_to(host(last) + 1_000_000_000);
        let counts = play.rig.sender.counts(0);
        let what = format!("{m} chained drops");
        assert_eq!((counts.faults, counts.gaps, counts.bridged), (0, 0, m), "{what}: every drop bridged, no fault, no gap");
        let counted = receive(&play.wires);
        for (i, &(k, _)) in counted.iter().enumerate() {
            assert_eq!(k, i as i64, "{what}: every Clock once, in order");
        }
        let n = m + 1;
        let period_ns = play.due(48_000 + PERIOD, delay) - play.due(48_000, delay);
        let bound = (n - 1) as f64 / n as f64;
        for j in 0..n {
            let k = 55 + j;
            let (_, t) = counted[k as usize];
            let grid = play.due(48_000 + PERIOD * k, delay);
            let early = (grid as f64 - t as f64) / period_ns as f64;
            assert!(early > -1e-6, "{what}: bridge clock {j} (crossing {k}) is never late: {early} of a period");
            assert!(early < bound, "{what}: bridge clock {j} (crossing {k}) {early} of a period early, bound {bound}");
            worst = worst.max(early);
        }
        // The last bridge clock comes close to the bound: within three frames' worth of the spacing.
        let (_, t) = counted[(55 + m) as usize];
        let early = (play.due(48_000 + PERIOD * (55 + m), delay) as f64 - t as f64) / period_ns as f64;
        assert!(early > bound - 0.01 * m as f64, "{what}: the last bridge clock {early} of a period early, near the bound {bound}");
        // The clock after the bridge is on its beat.
        let k = 56 + m;
        let (_, t) = counted[k as usize];
        assert!(t.abs_diff(play.due(48_000 + PERIOD * k, delay)) <= 2, "{what}: crossing {k} on its beat");
    }
    eprintln!("limit (a): worst earliness of a merged bridge clock at one tempo: {worst:.4} of a period");
}

/// Limit (a), a bridge clock's lateness tolerance as the code has it (`Run::bridge_into`: one clock
/// takes max(P, s), P the dropped run's own period, s the spacing; the port faults when a clock is
/// that tolerance late or more, `send_tick`'s `too_late`). The lone bridge clock of
/// `a_lone_bridge_clock_sent_late_does_not_fault_the_port` (crossing 55 owed 23 frames before the
/// boundary: s = 0.48 ms, P = 20.833 ms): sent one nanosecond under P late it goes, reported late,
/// with no fault; sent P late the port faults. Base failure: none. Control: the one-clock tolerance
/// taken as the spacing (`period.max(spacing)` replaced by `spacing`): the first case faults.
#[test]
fn a_lone_bridge_clock_faults_at_its_dropped_runs_period_late_and_not_before() {
    let delay = 200.0;
    let period: f64 = 60e9 / (120.0 * 24.0);
    for (late, faults) in [(period.ceil() as u64 - 1, 0u64), (period.ceil() as u64, 1)] {
        let mut play = Play::new(delayed(clocked(), delay), None);
        play.run_to(host(96_000));
        bases(&mut play, 1, 6, None);
        play.feed(record(7, AppliedKind::Basis, 54_600, true, 102_600));
        play.feed(record(8, AppliedKind::Basis, 55_023, true, 103_023));
        let bridge = play.due(103_000, delay);
        play.run_to_late(host(103_023) + 1_000_000_000, bridge - 1_000, late);
        let counts = play.rig.sender.counts(0);
        assert_eq!(counts.bridged, 1, "R7 dropped and bridged");
        assert_eq!(counts.faults, faults, "a lone bridge clock {late} ns late against a {period} ns tolerance");
    }
}
