//! D11 (ruled 2026-12-12): a bridge clock's lateness tolerance is the local period of the crossing it
//! stands for, as an ordinary clock's is, so the same musical lateness is never acceptable or fatal
//! merely because a queue overflow turned crossings into a bridge. Its SPACING (the clamps) keeps its
//! own period, between the spacing and twice it. Set up directly, as `bridge_only_tests` does: a
//! running clock at 120 BPM (local period 20.833 ms) whose current run is given a bridge of three
//! clocks spaced `s`, its first clock sent `late` after its deadline. The fixture of the sender
//! tests (48 kHz).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::super::tests::{H0, Rig, record, song};
use super::*;
use crate::player::midi_out::sync::{Outcome, PortConfig};

/// The host time presenting frame `frame`, rounded up (the clock's deadlines).
fn at(frame: u64) -> u64 {
    H0 + (frame * 62_500).div_ceil(3)
}

/// 120 BPM's local period, ns.
const P: f64 = 60e9 / (120.0 * 24.0);

/// Faults after the first clock of a three-clock bridge spaced `s` ns, standing for crossings of
/// local period [`P`], is sent `late` ns after its deadline.
fn first_bridge_clock_late(s: f64, late: u64) -> u64 {
    let mut rig = Rig::new(PortConfig { clock: true, ..song() });
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    // Crossings 0 to 11 sent (one every 1000 frames from 48 000), crossing 12 at frame 60 000 next.
    let _ = rig.run_all(H0, at(59_500));
    let from = at(59_900) as f64;
    {
        let runs = &mut rig.sender.ports[0].clock.runs;
        let mut run = runs.pop_back().unwrap();
        let period = P.clamp(s, 2.0 * s);
        run.bridge = Bridge { count: 3, sent: 0, from, to: from + 3.0 * s, period, first_period: P, last_period: P, read_ns: H0 };
        runs.push_back(run);
    }
    let due = rig.sender.next_deadline().unwrap();
    assert_eq!(due, from.ceil() as u64, "the bridge's first clock is next");
    rig.sender.dispatch(due + late, &mut |_| Outcome::Sent);
    rig.sender.counts(0).faults
}

/// P < s (the bridge's clocks spaced 30 ms, standing for crossings 20.833 ms apart): sent 20 ms late
/// it goes, sent 21 ms late the port faults, as an ordinary clock at that crossing; the spacing
/// period would have allowed 30 ms. P > 2s (spaced 5 ms): sent 20 ms late it goes, 21 ms faults,
/// as an ordinary clock; the clamped spacing period (10 ms) would have faulted at 10 ms. Base
/// failure (the tolerance was the spacing period): the P < s case does not fault at 21 ms, the P > 2s
/// case faults at 20 ms. Control: `Tick::tolerance` taken from the spacing period again.
#[test]
fn a_bridge_clocks_lateness_tolerance_is_its_crossings_local_period_whatever_its_spacing() {
    for s in [30_000_000.0, 5_000_000.0] {
        assert_eq!(first_bridge_clock_late(s, 20_000_000), 0, "spacing {:.1} ms: 20 ms late goes", s / 1e6);
        assert_eq!(first_bridge_clock_late(s, 21_000_000), 1, "spacing {:.1} ms: 21 ms late faults", s / 1e6);
    }
    assert!(P > 20_000_000.0 && P < 21_000_000.0);
}
