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
        start.bridge = Bridge {
            count: 1,
            sent: 0,
            from: bridge_at as f64,
            to: bridge_at as f64,
            period: 1e9 / 96.0,
            first_period: 1e9 / 96.0,
            last_period: 1e9 / 96.0,
            read_ns: H0,
        };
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

/// Play from bar 1 beat 3 with Clock on and output delay `delay_ms`; the Start's run (from bar 2's
/// crossing) is given a bridge of one clock at `bridge_at`, as in the test above. `waiting_ends`:
/// the waiting clock's run ends at that session position, as the record of the run dropped into the
/// bridge ended it (the bridge clock is that run's), so once it has sent its crossings it is
/// promoted and the Start's run, its bridge clock still to send, is the current one.
fn play_with_a_bridged_start(delay_ms: f64, bridge_at: u64, waiting_ends: Option<f64>) -> Rig {
    let mut rig = Rig::new(PortConfig { song_position: false, clock: true, output_delay_ms: delay_ms, ..song() });
    rig.feed(record(0, AppliedKind::Start, 48_000, true, 48_000), H0);
    let runs = &mut rig.sender.ports[0].clock.runs;
    assert_eq!(runs.len, 2, "the waiting clock and the Start's run");
    let mut start = runs.pop_back().unwrap();
    assert!(start.awaits && start.k == 96, "the Start's run awaits it, from bar 2's crossing");
    start.bridge = Bridge {
        count: 1,
        sent: 0,
        from: bridge_at as f64,
        to: bridge_at as f64,
        period: 1e9 / 96.0,
        first_period: 1e9 / 96.0,
        last_period: 1e9 / 96.0,
        read_ns: H0,
    };
    if let Some(end) = waiting_ends {
        runs.front_mut().unwrap().end = end;
    }
    runs.push_back(start);
    rig
}

/// Dispatch from `read` through bar 3, every wire sent.
fn dispatch_from(rig: &mut Rig, read: u64, wires: &mut Vec<Wire>) {
    let mut now = read;
    while let Some(due) = rig.sender.next_deadline().filter(|&d| d <= host(144_000)) {
        now = now.max(due);
        rig.sender.dispatch(now, &mut |w| {
            wires.push(*w);
            Outcome::Sent
        });
    }
}

/// The front state: the waiting clock, ended at 59 400 (as the record of the run dropped into the
/// bridge ended it), has sent 48 to 59 and been promoted; the canceled Start's bridge clock at 59 450
/// is still to send. A Tempo record at 60 000 read at 59 100 is then taken as `Sender::react` takes it
/// on a Song Position port when `keep_song_start_before` replans the start but no run is queued for
/// it (its messages not queued, or no sixteenth left in the lap): the record ends the runs, then
/// `clock_end_at` and `clock_tempo` (called directly here). The start's run is canceled to its bridge,
/// which is now the only run, so the Tempo run is numbered from it ([`Runs::latest`]) and queued
/// directly behind it, with no run before the bridge-only run to promote into it. Only the bridge-only
/// run's own numbering, none (`into_bridge` sets its next crossing below every crossing), keeps the
/// Tempo run from taking the canceled start's crossing (96, bar 2) as reached when the bridge-only
/// run is promoted out: the device gets 48 to 59, the bridge clock, then 60 on. Control (run):
/// `into_bridge` keeps the start's `k` (the line `self.k = i64::MIN;` deleted): the Tempo run takes 96
/// as reached and the port faults.
#[test]
fn a_run_queued_directly_behind_a_canceled_starts_bridge_takes_no_crossing_from_it() {
    let bridge_at = at(59_450);
    let mut rig = play_with_a_bridged_start(0.0, bridge_at, Some(59_400.0));
    let read = host(59_100);
    let mut wires: Vec<Wire> = rig.run_all(H0, read);
    {
        let runs = &rig.sender.ports[0].clock.runs;
        let only = runs.len == 1 && runs.front().is_some_and(|r| r.awaits && r.bridge.left() == 1);
        assert!(only, "the Start's run, its bridge clock unsent, is the only run");
    }
    let tempo = record(1, AppliedKind::Tempo, 60_000, true, 60_000);
    let map = Arc::clone(&rig.map);
    rig.sender.clock_record(0, &tempo, &map, false);
    rig.sender.clock_end_at(0, tempo.output_frame);
    rig.sender.clock_tempo(0, &tempo, &map, read);
    {
        let runs = &rig.sender.ports[0].clock.runs;
        assert_eq!(runs.len, 2, "the bridge-only run and the Tempo run");
        assert!(runs.front().is_some_and(Run::bridge_only), "the canceled start's bridge first");
        assert!(runs.back().is_some_and(|r| r.continuous && r.k == 60), "the Tempo run numbered from 60, behind it");
    }
    dispatch_from(&mut rig, read, &mut wires);
    let counts = rig.sender.counts(0);
    assert_eq!(counts.faults, 0, "no fault");
    let clocks: Vec<u64> = wires.iter().filter(|w| w.message == Message::Clock && w.deadline_ns < host(94_500)).map(|w| w.deadline_ns).collect();
    let mut grid: Vec<u64> = (48..95u64).map(|k| at(1_000 * k)).collect();
    grid.insert(12, bridge_at);
    assert_eq!(clocks, grid, "48 to 59, the bridge clock, 60 to 94, each once");
}

/// With an output delay of -50 ms the waiting clock sends its crossings 2400 samples ahead, so when
/// a Basis record at 60 000 is read at 57 900 (it replans the Start: the Start's run is canceled to
/// its bridge, and the waiting clock continues behind it) the waiting clock has already sent
/// crossing 60, which the new waiting clock behind the bridge-only run is numbered from. What the
/// run before reached (61) passes through the bridge-only run (`promote`) and the new waiting clock
/// does not send 60 again: the device gets 48 to 60, the bridge clock, 61 to 95, each once, and the
/// Start on bar 2. Control (run): `promote` passes nothing through a bridge-only run (its three
/// `next.* = done.*` lines deleted), or both `bridge_only()` branches forced false: crossing 60 is
/// sent a second time, clamped after the bridge clock, so the device counts one clock too many.
#[test]
fn what_the_waiting_clock_sent_ahead_passes_through_a_canceled_starts_bridge_and_is_not_sent_again() {
    const DELAY: u64 = 50_000_000;
    let bridge_at = at(58_050);
    let mut rig = play_with_a_bridged_start(-50.0, bridge_at, None);
    let read = host(57_900);
    let mut wires: Vec<Wire> = rig.run_all(H0, read);
    rig.feed(record(1, AppliedKind::Basis, 60_000, true, 60_000), read);
    dispatch_from(&mut rig, read, &mut wires);
    let counts = rig.sender.counts(0);
    assert_eq!((counts.faults, counts.gaps), (0, 0), "no fault, no gap");
    let starts: Vec<(Message, u64)> = wires.iter().filter(|w| w.message != Message::Clock).map(|w| (w.message, w.deadline_ns)).collect();
    let start_at = host(96_000) - DELAY - LEAD;
    assert_eq!(starts, [(Message::Start, start_at)], "the Start on bar 2, 50 ms ahead");
    let start = wires.iter().position(|w| w.message == Message::Start).unwrap();
    let clocks: Vec<u64> = wires[..start].iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect();
    let mut grid: Vec<u64> = (48..96u64).map(|k| (at(1_000 * k) - DELAY).min(start_at)).collect();
    grid.insert(13, bridge_at);
    assert_eq!(clocks, grid, "48 to 60, the bridge clock, 61 to 95, each once");
}

/// Related defect (k) on #784: the front state above reached through the real Pattern replan (the
/// Basis record at 60 000 fed, read at 59 100): the waiting clock has sent 48 to 59 and been
/// promoted, the canceled Start's bridge clock is still to send, and the replan starts a fresh
/// waiting run from the start's record, whose first crossing it can still use is 60. The wire is
/// right (48 to 59, the bridge clock, 60 to 95, the Start on bar 2) and no preparation gap is
/// counted: crossings 48 to 59 were sent by the run before. Base failure: `counts.gaps` is 1 (60 > 48
/// counted as skipped). Control: `clock_run_from` counts every skipped crossing (`sent_already`
/// forced false).
#[test]
fn a_replanned_waiting_clock_counts_no_gap_for_crossings_the_run_before_it_sent() {
    let bridge_at = at(59_450);
    let mut rig = play_with_a_bridged_start(0.0, bridge_at, Some(59_400.0));
    let read = host(59_100);
    let mut wires: Vec<Wire> = rig.run_all(H0, read);
    rig.feed(record(1, AppliedKind::Basis, 60_000, true, 60_000), read);
    dispatch_from(&mut rig, read, &mut wires);
    let counts = rig.sender.counts(0);
    assert_eq!((counts.faults, counts.gaps), (0, 0), "no fault, no gap");
    let starts: Vec<(Message, u64)> = wires.iter().filter(|w| w.message != Message::Clock).map(|w| (w.message, w.deadline_ns)).collect();
    let start_at = host(96_000) - LEAD;
    assert_eq!(starts, [(Message::Start, start_at)], "the Start on bar 2");
    let start = wires.iter().position(|w| w.message == Message::Start).unwrap();
    let clocks: Vec<u64> = wires[..start].iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect();
    let mut grid: Vec<u64> = (48..96u64).map(|k| at(1_000 * k).min(start_at)).collect();
    grid.insert(12, bridge_at);
    assert_eq!(clocks, grid, "48 to 59, the bridge clock, 60 to 95, each once");
}
