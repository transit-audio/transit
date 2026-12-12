//! The run kept at its loop end while the clock waits for the record that takes over (#804, the
//! running-clock correction): a Stop ends the wait whatever its settlement, so idle clock resumes.
//! Every record, time and outcome is injected (the fixture of `tests.rs`: 48 kHz, 120 BPM, one clock period is 1000
//! samples).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocked, clocks};
use super::*;

/// How far ahead of its presentation a record is observed.
const LATENCY: u64 = 10_000_000;

/// A one-bar loop from song zero.
fn bar() -> Range {
    Range { start: 0, end: 96_000 }
}

/// Play into the loop at frame 48 000 on a port configured `config`, with idle clock at 120 BPM,
/// and run until just after lap 1's last crossing (frame 143 000).
fn played(config: PortConfig) -> Rig {
    let mut rig = Rig::new(config);
    rig.sender.set_idle_tempo(120.0, H0);
    rig.feed(looped(record(0, AppliedKind::Start, 0, true, 48_000), bar()), H0);
    let _ = rig.run_all(H0, at(143_500));
    rig
}

/// A Song Position port: Cycle turned off in the wrap's own block (one Loop record at the new
/// lap's start, no Wrap record), so the clock waits with its run kept; then Stop, with the Stop
/// record unsettled (a plan adopted in its block: no boundary can be computed) or settled. Idle
/// clock must resume after the Stop, as it does on main where no run was kept.
#[test]
fn a_stop_ends_the_wait_at_the_loop_end_so_idle_clock_resumes() {
    for settled in [false, true] {
        let mut rig = played(clocked());
        let fold = record(1, AppliedKind::Loop, 0, true, 144_000);
        rig.feed(fold, at(144_000) - LATENCY);
        let _ = rig.run_all(at(144_000) - LATENCY, at(150_000) - LATENCY);
        let mut stop = record(2, AppliedKind::Stop, 6_000, false, 150_000);
        stop.settled = settled;
        rig.feed(stop, at(150_000) - LATENCY);
        let after = clocks(&rig.run_all(at(150_000) - LATENCY, at(198_000)));
        assert!(after.len() >= 40, "settled {settled}: {} idle Clocks in the second after the Stop: {after:?}", after.len());
    }
}
