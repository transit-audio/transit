//! ADR 0066 limit (b) as ruled (2026-12-12): recovery clocks come at most at twice the NEW rate.
//! Across a slowdown read while a speedup's recovery is still behind its grid, the first interval
//! under the new tempo is at least half the NEW (longer) period, in the deadline rule (the clamp's
//! lower bound) and in the send spacing (the recovery deadline and the hold) alike, never half the
//! old shorter one. The fixture of `tests.rs` (48 kHz, every record, time and outcome injected).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;

/// The speedup's frame B: old position 192 000 at 60 BPM (crossing 96), crossing-aligned.
const EDIT: u64 = 240_000;
/// The slowdown's frame: 1 200 frames (six 600 BPM crossings) after B, crossing 102.
const SLOW: u64 = EDIT + 1_200;
const LEAD_NS: u64 = 10_000_000;

fn map(bpm: f64) -> Arc<TempoMap> {
    Arc::new(TempoMap::new(bpm, 4, 4).unwrap())
}

fn period(bpm: f64) -> f64 {
    60e9 / (24.0 * bpm)
}

/// Every Clock with its send time, an on-time worker, Delay -100 ms: 60 to 600 BPM at B (the run
/// recovers: crossings 96 to 98 went ahead), then 600 to `slow` BPM at [`SLOW`], each record read one
/// lead before its frame. `(crossing, sent)` from the Start, and the fault count.
fn speedup_then_slowdown(slow: f64) -> (Vec<(i64, u64)>, u64) {
    let first = host(EDIT) - LEAD_NS;
    let mut rig = Rig::new(PortConfig { output_delay_ms: -100.0, ..super::clock::clocked() });
    rig.map = map(60.0);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let mut stamped = Vec::new();
    stamped.extend(super::clock_review::run_stamped(&mut rig.sender, H0, first));
    rig.map = map(600.0);
    rig.feed(record(1, AppliedKind::Tempo, 19_200, true, EDIT), first);
    let second = host(SLOW) - LEAD_NS;
    stamped.extend(super::clock_review::run_stamped(&mut rig.sender, first, second));
    // Position at SLOW under the new map: 4 quarters plus 1 200 / 4 800 of a quarter.
    let quarter = 48_000.0 * 60.0 / slow;
    rig.map = map(slow);
    rig.feed(record(2, AppliedKind::Tempo, (4.25 * quarter) as i64, true, SLOW), second);
    stamped.extend(super::clock_review::run_stamped(&mut rig.sender, second, second + 1_000_000_000));
    let (mut n, mut out) = (-1i64, Vec::new());
    for (t, w) in &stamped {
        match w.message {
            Message::Start => n = -1,
            Message::Clock => {
                n += 1;
                out.push((n, *t));
            }
            _ => {}
        }
    }
    (out, rig.sender.counts(0).faults)
}

/// 600 to 500 and to 400 BPM read while the 60 to 600 BPM recovery is still about 50 ms behind its
/// grid (the run stays behind its new grid: the recovery goes on under the new tempo): the
/// compressed 600 BPM clocks before the record's read keep their 2.083 ms spacing; the first
/// interval under the new tempo, and every later one, is at least half the new period (2.5 and
/// 3.125 ms). 600 to 120 BPM puts the clocks already sent ahead of the new grid instead (the upper
/// clamp times the next ones: 37 ms, then 41.7 ms, measured).
/// Printed: the intervals around the transition, and when the clock is back on its new grid (the
/// cost of the rule). Base failure: the first clocks of the new run go 2.083 ms (half the OLD
/// period) apart. Control: the clamp's lower bound and the spacing at half the smaller period.
#[test]
fn across_a_slowdown_inside_a_recovery_the_first_interval_is_half_the_new_period() {
    let read = host(SLOW) - LEAD_NS;
    for slow in [500.0, 400.0, 120.0] {
        let (clocks, faults) = speedup_then_slowdown(slow);
        assert_eq!(faults, 0, "{slow} BPM: no fault");
        let split = clocks.iter().position(|c| c.1 >= read).unwrap();
        let gap = |i: usize| (clocks[i].1 - clocks[i - 1].1) as f64;
        let around: Vec<f64> = (split - 3..split + 6).map(|i| gap(i) / 1e6).collect();
        eprintln!(
            "600 to {slow} BPM inside the recovery: crossing {} is the first after the read; intervals around it {around:?} ms",
            clocks[split].0
        );
        assert!(gap(split - 1) <= period(600.0) / 2.0 + 2.0, "{slow} BPM: the recovery's spacing before the read: {around:?}");
        let back = (split..clocks.len()).find(|&i| (gap(i) - period(slow)).abs() < 2.0).map(|i| (clocks[i].0, (clocks[i].1 - read) as f64 / 1e6));
        eprintln!("600 to {slow} BPM: back on the new grid at (crossing, ms after the read) {back:?}");
        let half = period(slow) / 2.0;
        for w in clocks[split - 1..].windows(2).take(20) {
            let gap = (w[1].1 - w[0].1) as f64;
            assert!(
                gap >= half - 1.0,
                "{slow} BPM: crossing {} {:.3} ms after the last: under half the new period ({:.3} ms)",
                w[1].0,
                gap / 1e6,
                half / 1e6
            );
        }
    }
}
