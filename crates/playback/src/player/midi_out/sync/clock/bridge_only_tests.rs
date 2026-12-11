//! Review r2 of ADR 0066 T2, a note on Pattern mode: a Pattern start canceled before its Start went
//! keeps the clocks of a bridge it carried as a run of their own ([`Run::into_bridge`]). That run
//! numbers nothing: a record continues from the run before it ([`Runs::latest`]), and what the runs
//! before it reached passes through it ([`PortClock::current`], [`PortClock::promote`]), so a waiting
//! device's clock never skips to the canceled start's bar-line crossing. Here inside the clock
//! module, because the state is set up directly: it needs a full queue at the moment the Pattern
//! start was queued, which the records of a test reach only with difficulty. The fixture of the
//! sender tests: 48 kHz, 120 BPM in 4/4, a bar is 96 000 samples and a clock period 1000.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::super::tests::{H0, LEAD, Rig, host, record, song};
use super::*;
use crate::player::midi_out::sync::{Message, Outcome, PortConfig, Wire};

/// The host time presenting frame `frame`, rounded up (the clock's deadlines).
fn at(frame: u64) -> u64 {
    H0 + (frame * 62_500).div_ceil(3)
}

/// Play from bar 1 beat 3 (sample 48 000) with Clock on: the device runs on the waiting clock and
/// the Start waits for bar 2 (96 000). The Start's run is given a bridge of one clock (as if it had
/// been queued into a full queue, between crossings 59 and 60 of the waiting clock), then a Basis
/// record at 60 000 replans the Start, which cancels that run and keeps its bridge clock as a run of
/// its own, and continues the waiting clock in a new run behind it. The device gets every crossing
/// of the waiting clock from 48 to 95 once, the bridge clock in its place, and the Start on bar 2.
/// Base failure: the new run took the canceled start's crossing (96, bar 2) as reached and the
/// waiting clock skipped crossings 60 to 95. Control (run): `into_bridge` keeps the start's `k` and
/// `promote` passes nothing through a bridge-only run, the behavior before; the clock stops after
/// the bridge clock.
#[test]
fn a_canceled_pattern_starts_bridge_is_not_taken_as_reached_and_the_waiting_clock_reaches_its_start() {
    let mut rig = Rig::new(PortConfig { song_position: false, clock: true, ..song() });
    rig.feed(record(0, AppliedKind::Start, 48_000, true, 48_000), H0);
    let bridge_at = at(59_450);
    {
        let runs = &mut rig.sender.ports[0].clock.runs;
        assert_eq!(runs.len, 2, "the waiting clock and the Start's run");
        let mut start = runs.pop_back().unwrap();
        assert!(start.awaits && start.k == 96, "the Start's run awaits it, from bar 2's crossing");
        // A bridge of one clock 0.45 of a period after crossing 59, checked with half a period (so
        // the clamp, half the smaller period after the clock before, moves neither it nor 60).
        start.bridge = Bridge { count: 1, sent: 0, from: bridge_at as f64, to: bridge_at as f64, period: 1e9 / 96.0, read_ns: H0 };
        runs.push_back(start);
    }
    let read = host(58_500);
    let mut wires: Vec<Wire> = rig.run_all(H0, read);
    rig.feed(record(1, AppliedKind::Basis, 60_000, true, 60_000), read);
    let mut now = read;
    while let Some(due) = rig.sender.next_deadline().filter(|&d| d <= host(144_000)) {
        now = now.max(due);
        rig.sender.dispatch(now, &mut |w| {
            wires.push(*w);
            Outcome::Sent
        });
    }
    let counts = rig.sender.counts(0);
    assert_eq!((counts.faults, counts.gaps), (0, 0), "no fault, no gap");
    let starts: Vec<(Message, u64)> = wires.iter().filter(|w| w.message != Message::Clock).map(|w| (w.message, w.deadline_ns)).collect();
    let start_at = host(96_000) - LEAD;
    assert_eq!(starts, [(Message::Start, start_at)], "the Start on bar 2");
    let start = wires.iter().position(|w| w.message == Message::Start).unwrap();
    let waiting: Vec<u64> = wires[..start].iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect();
    let mut grid: Vec<u64> = (48..96u64).map(|k| at(1_000 * k).min(start_at)).collect();
    grid.insert(12, bridge_at);
    assert_eq!(waiting, grid, "every crossing of the waiting clock once, the bridge clock between 59 and 60");
}
