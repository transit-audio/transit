//! ADR 0066's known limits of the running clock, pinned to their documented bounds (the maintainer's
//! acceptance on #784: "Each must have regression coverage and documented bounds"): (a) the
//! earliness of a run-limit bridge and the lateness tolerance of its clocks. The fixture of
//! `tests.rs` and the play harness of `clock_bridge.rs`: 48 kHz, 120 BPM (one clock period is 1000
//! frames, 20.833 ms), every record, time and outcome injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocked};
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

/// The unsent carrier of `clock_jump.rs` (Delay +200 ms): six Basis runs, a 240 BPM Tempo run R7
/// dropped by R8, whose run carries a bridge of four clocks (frames 102 800 to 104 000, 400 frames
/// apart, its tolerance period 500 frames) and then its own crossings from 59, every 500 frames.
fn unsent_carrier() -> Play {
    let mut play = Play::new(delayed(clocked(), 200.0), None);
    play.run_to(host(96_000));
    bases(&mut play, 1, 6, None);
    play.rig.map = Arc::new(TempoMap::new(240.0, 4, 4).unwrap());
    play.feed(record(7, AppliedKind::Tempo, 27_300, true, 102_600));
    play.feed(record(8, AppliedKind::Basis, 29_100, true, 104_400));
    play
}

/// The running Clocks sent before the first Stop, with their send stamps.
fn clocks_before_stop(stamped: &[(u64, Wire)]) -> Vec<(u64, u64)> {
    let stop = stamped.iter().position(|(_, w)| w.message == Message::Stop).expect("a Stop");
    stamped[..stop].iter().filter(|(_, w)| w.message == Message::Clock).map(|(t, w)| (*t, w.deadline_ns)).collect()
}

/// Half the 240 BPM period (the smallest local period in these cases), ns.
const H_240: f64 = 60e9 / (240.0 * 24.0) / 2.0;

/// Limit (e), the spacing of the owed clocks before a jump, asserted directly (the existing tests
/// pinned it only through "no fault"). (1) The judge's case read on time: the carrier's four bridge
/// clocks and its own crossings 59 to 73 go before the Locate's Stop, each sent on its deadline;
/// consecutive deadlines 8.33 ms apart in the bridge (its spacing), 10.42 ms after it, never under
/// half the smaller local period (5.21 ms). (2) The same Locate read 9 ms after the first bridge
/// clock was due (a worker that woke late, under the 10.42 ms tolerance): the owed clocks already
/// due go at once, then each at the minimum spacing after the one before by send time (the
/// clamp), until they are back on their deadlines; never closer, no fault, the count exact.
/// Measured: (1) minimum interval 8.33 ms; (2) the first sends 9 ms late, then 5.21, 5.21, 5.58 ms
/// apart, then on the grid (16.67 ms to the next).
/// Base failure: none (guard). Control: `next_tick`'s hold removed (`hold` always 0): in (2) the
/// overdue clocks go together at the readout.
#[test]
fn owed_clocks_before_a_jump_keep_their_spacing_on_time_and_after_a_late_read() {
    // (1) On time.
    let mut play = unsent_carrier();
    play.feed(record(9, AppliedKind::Locate, 4 * SIXTEENTH, true, 112_200));
    let stamped = super::clock_review::run_stamped(&mut play.rig.sender, play.now, host(112_200) + 1_000_000_000);
    assert_eq!(play.rig.sender.counts(0).faults, 0, "on time: no fault");
    let owed: Vec<(u64, u64)> = clocks_before_stop(&stamped);
    assert!(owed.iter().all(|(t, d)| t == d), "on time: every owed clock on its deadline");
    let min = owed.windows(2).map(|w| w[1].1 - w[0].1).min().unwrap();
    assert!(min as f64 >= H_240, "on time: deadlines {min} ns apart at least");
    let bridge = (at(102_800) + 200_000_000, 400.0 * 62_500.0 / 3.0);
    let at_bridge: Vec<u64> = owed.iter().map(|o| o.1).filter(|&d| d >= bridge.0 && d < bridge.0 + 4 * 8_400_000).collect();
    assert_eq!(at_bridge.len(), 4, "the four bridge clocks: {at_bridge:?}");
    for w in at_bridge.windows(2) {
        assert!(((w[1] - w[0]) as f64 - bridge.1).abs() <= 2.0, "the bridge's spacing: {w:?}");
    }
    eprintln!("limit (e) on time: minimum interval {:.2} ms", min as f64 / 1e6);

    // (2) The Locate read 9 ms after the first bridge clock was due.
    let mut play = unsent_carrier();
    let first = bridge.0;
    play.run_to(first - 1);
    let read = first + 9_000_000;
    play.rig.feed(record(9, AppliedKind::Locate, 4 * SIXTEENTH, true, 112_200), read);
    let stamped = super::clock_review::run_stamped(&mut play.rig.sender, read, host(112_200) + 1_000_000_000);
    assert_eq!(play.rig.sender.counts(0).faults, 0, "late read: no fault");
    let mut all: Vec<Wire> = play.wires.clone();
    all.extend(stamped.iter().map(|(_, w)| *w));
    let (counted, stop) = {
        let stop = all.iter().position(|w| w.message == Message::Stop).unwrap();
        (receive(&all[..stop]).len(), stop)
    };
    assert_eq!(counted, 74, "late read: crossings 0 to 73 before the Stop");
    assert!(all[stop..].iter().take_while(|w| w.message != Message::Continue).all(|w| w.message != Message::Clock));
    let owed = clocks_before_stop(&stamped);
    assert_eq!(owed[0].0, read, "the first overdue bridge clock goes at the read");
    let gaps: Vec<f64> = owed.windows(2).map(|w| (w[1].0 - w[0].0) as f64).collect();
    assert!(gaps.iter().all(|g| *g >= H_240 - 1.0), "late read: sends never closer than the minimum spacing: {gaps:?}");
    assert!((gaps[0] - H_240).abs() <= 1.0, "late read: the next one at the minimum spacing, {} ns", gaps[0]);
    assert!(owed.last().is_some_and(|(t, d)| t == d), "back on its deadline before the Stop");
    eprintln!("limit (e) late read: first send 9 ms late, then gaps {:?} ms", gaps.iter().take(4).map(|g| g / 1e6).collect::<Vec<_>>());
}
