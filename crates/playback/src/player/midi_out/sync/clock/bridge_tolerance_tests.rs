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
}

/// Faults after an ordinary clock of the same running clock (crossing 12, local period [`P`]) is
/// sent `late` ns after its deadline.
fn ordinary_clock_late(late: u64) -> u64 {
    let mut rig = Rig::new(PortConfig { clock: true, ..song() });
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let _ = rig.run_all(H0, at(59_500));
    let due = rig.sender.next_deadline().unwrap();
    assert_eq!(due, at(60_000), "crossing 12 is next");
    rig.sender.dispatch(due + late, &mut |_| Outcome::Sent);
    rig.sender.counts(0).faults
}

/// The ruling's third test: a sweep of lateness from on time to 30 ms in 0.25 ms steps, through
/// both sides of the period (20.833 ms), on a bridge clock spaced 30 ms (P < s), 5 ms (P > 2s) and
/// one period, against an ordinary clock of the same run at the same lateness: the bridge clock
/// faults exactly when the ordinary one does, no fault the ordinary clock would not raise and no
/// acceptance it would not grant. Base failure (the spacing tolerance): the 30 ms bridge accepts
/// 21 to 29.75 ms, the 5 ms bridge faults from 10 ms. Control: as above.
#[test]
fn a_late_worker_sweep_faults_a_bridge_clock_exactly_where_it_faults_an_ordinary_clock() {
    for late in (0..=120u64).map(|i| i * 250_000) {
        let ordinary = ordinary_clock_late(late);
        for s in [30_000_000.0, 5_000_000.0, P] {
            assert_eq!(
                first_bridge_clock_late(s, late),
                ordinary,
                "{:.2} ms late, a bridge spaced {:.2} ms against an ordinary clock",
                late as f64 / 1e6,
                s / 1e6
            );
        }
    }
}

/// How many pulses ahead of transit's own count a bridge's clock `j` goes: `j` against transit's
/// fractional count at its deadline, the crossings at the times `c` (crossing i is count i).
fn early(b: &Bridge, c: &[f64], j: i64) -> f64 {
    let t = b.deadline(j);
    let i = c.iter().rposition(|&x| x <= t).unwrap_or(0);
    let next = c.get(i + 1).copied().unwrap_or(b.to.max(c[i] + 1e-9));
    j as f64 - (i as f64 + (t - c[i]) / (next - c[i]))
}

/// Limit (a)'s earliness bound and where it holds (review r2 of the limits, N1). A bridge spaces its
/// clocks evenly over the span it stands for. With its crossings a pulse apart (one tempo, or a
/// slowdown) clock `j` of `n` comes less than `j / n` of a pulse early: under one pulse for any `n`.
/// A tempo that rises inside one bridged span breaks that premise: one crossing at 120 BPM then
/// three `r` times faster (four clocks, the count kept: one clock per crossing) come up to 0.875
/// pulse early at 1.5x, exactly 1 at 2x, 1.125 at 2.5x and 1.5 at 4x (the reviewer's probe,
/// reproduced on the product's `Bridge::deadline`). Base: holds (pins the measure). Control: the
/// spacing taken over `count - 1` (fails the values).
#[test]
fn a_bridge_is_under_a_pulse_early_at_one_tempo_and_up_to_one_and_a_half_across_a_fourfold_rise() {
    let bridge = |c: &[f64]| Bridge {
        count: c.len() as i64,
        sent: 0,
        from: c[0],
        to: c[c.len() - 1] + 1.0,
        period: P,
        first_period: P,
        last_period: P,
        read_ns: 0,
    };
    let worst = |c: &[f64]| {
        let b = bridge(c);
        assert_eq!(b.count as usize, c.len(), "one clock per crossing: the count is kept");
        (0..b.count).map(|j| early(&b, c, j)).fold(f64::MIN, f64::max)
    };
    for n in [2usize, 3, 8, 50] {
        let c: Vec<f64> = (0..n).map(|i| i as f64 * P).collect();
        let w = worst(&c);
        assert!(w < 1.0 && w <= (n - 1) as f64 / n as f64 + 1e-6, "one tempo, {n} clocks: {w} pulses early");
    }
    for (r, want) in [(1.5f64, 0.875), (2.0, 1.0), (2.5, 1.125), (4.0, 1.5)] {
        let c = [0.0, P, P + P / r, P + 2.0 * P / r];
        let w = worst(&c);
        eprintln!("limit (a): a {r}x rise inside one bridged span: {w:.4} pulses early at worst");
        assert!((w - want).abs() < 1e-3, "a {r}x rise: {w} pulses early, measured {want}");
    }
}

/// D11 through `Run::bridge_into` across a real tempo change (review r2 of the limits, N3): a run at
/// 60 BPM whose map turns to 120 BPM at crossing 2 is dropped at the run limit by a record after
/// its crossing 4. Its bridge stands for crossings 0 to 4: five clocks; its tolerance is the local
/// period of the crossing each stands for at the ends (41.67 ms at crossing 0, 20.83 ms at crossing
/// 4), not the spacing period the clamps keep. Base: holds. Control: `first_period` and
/// `last_period` taken as the spacing period (the end assertions fail).
#[test]
fn a_bridge_made_across_a_tempo_change_carries_its_crossings_periods() {
    let mut map = TempoMap::new(60.0, 4, 4).unwrap();
    map.set_tempo(80, 120.0).unwrap();
    let map = Arc::new(map);
    let dropped = Run::new(record(0, AppliedKind::Basis, 0, true, 48_000), Arc::clone(&map), 0, false);
    // Crossings 0 and 1 at 60 BPM (2 000 frames apart), 2 at frame 52 000, then 1 000 apart.
    let incoming = Run::new(record(1, AppliedKind::Basis, 6_003, true, 54_003), Arc::clone(&map), 5, true);
    let b = dropped.bridge_into(&incoming, 0, H0).expect("a bridge");
    let p60 = 60e9 / (60.0 * 24.0);
    assert_eq!(b.count, 5, "crossings 0 to 4");
    assert!((b.first_period - p60).abs() < 1.0 && (b.last_period - P).abs() < 1.0, "ends: {} and {}", b.first_period, b.last_period);
    assert!((b.tolerance(0) - p60).abs() < 1.0 && (b.tolerance(4) - P).abs() < 1.0, "clock 0 and clock 4 take their crossings' periods");
    eprintln!(
        "a bridge across 60 to 120 BPM: spacing period {:.3} ms, tolerances {:.3} to {:.3} ms",
        b.period / 1e6,
        b.first_period / 1e6,
        b.last_period / 1e6
    );
}

/// The balance rule on a bridge clock inside a recovery (review r2 of the limits, N3): the lag may
/// rise up to the local period of the crossing the clock stands for (20.83 ms here), as for an
/// ordinary clock, not the bridge's spacing period (10 ms for clocks spaced 5 ms). A bridge of three
/// clocks spaced 5 ms in a recovery, the previous clock sent just at the bridge's start, so its first
/// clock's mandated deadline is 5 ms behind its grid (lag 5 ms); its second clock sent 15 ms after its mandated deadline (lag
/// 20 ms: a rise of 15 ms, under the crossing's period): no fault. Base failure: the balance bound
/// took the spacing period and faulted at the 15 ms rise. Control: the bound back on `tick.period`.
#[test]
fn a_bridge_clock_in_a_recovery_may_fall_behind_by_its_crossings_period_not_its_spacing() {
    let mut rig = Rig::new(PortConfig { clock: true, ..song() });
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let _ = rig.run_all(H0, at(59_500));
    let s = 5_000_000.0;
    let from = at(59_900) as f64;
    {
        let port = &mut rig.sender.ports[0];
        port.clock.sent_at = Some(from as u64);
        port.clock.recovering = true;
        let mut run = port.clock.runs.pop_back().unwrap();
        run.bridge =
            Bridge { count: 3, sent: 0, from, to: from + 3.0 * s, period: P.clamp(s, 2.0 * s), first_period: P, last_period: P, read_ns: H0 };
        port.clock.runs.push_back(run);
    }
    let first = rig.sender.next_deadline().unwrap();
    assert!(first as f64 >= from + s, "the first bridge clock is held half its spacing period: a recovery");
    rig.sender.dispatch(first, &mut |_| Outcome::Sent);
    assert!(rig.sender.ports[0].clock.recovering, "the recovery goes on");
    let second = rig.sender.next_deadline().unwrap();
    rig.sender.dispatch(second + 15_000_000, &mut |_| Outcome::Sent);
    let lag = rig.sender.ports[0].clock.lag;
    assert_eq!(rig.sender.counts(0).faults, 0, "a 15 ms rise of the lag (now {lag:?}) under the crossing's 20.83 ms period: no fault");
    assert_eq!(lag, Some(20_000_000), "the second clock sent 20 ms behind its grid");
}

/// The balance rule's faulting side on the bridge of the test above (review of the limits' delta,
/// F1): after the 15 ms rise its third clock goes 7 ms after its mandated deadline (itself 20 ms
/// behind the grid, held half the spacing period after the late second clock): lag 27 ms, a rise of
/// 22 ms above the lowest (5 ms), more than the crossing's 20.83 ms period, though only 7 ms late:
/// the port faults on balance (behind), not on lateness. Controls: the balance clause deleted, the
/// port goes on.
#[test]
fn a_bridge_clock_in_a_recovery_whose_lag_rises_more_than_its_crossings_period_faults_on_balance() {
    let mut rig = Rig::new(PortConfig { clock: true, ..song() });
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let _ = rig.run_all(H0, at(59_500));
    let s = 5_000_000.0;
    let from = at(59_900) as f64;
    {
        let port = &mut rig.sender.ports[0];
        port.clock.sent_at = Some(from as u64);
        port.clock.recovering = true;
        let mut run = port.clock.runs.pop_back().unwrap();
        run.bridge =
            Bridge { count: 3, sent: 0, from, to: from + 3.0 * s, period: P.clamp(s, 2.0 * s), first_period: P, last_period: P, read_ns: H0 };
        port.clock.runs.push_back(run);
    }
    let first = rig.sender.next_deadline().unwrap();
    rig.sender.dispatch(first, &mut |_| Outcome::Sent);
    let second = rig.sender.next_deadline().unwrap();
    rig.sender.dispatch(second + 15_000_000, &mut |_| Outcome::Sent);
    assert_eq!(rig.sender.counts(0).faults, 0, "the 15 ms rise goes");
    let third = rig.sender.next_deadline().unwrap();
    assert_eq!(third as f64, (from + 2.0 * s + 20e6).ceil(), "the third clock's mandated deadline is 20 ms behind its grid");
    rig.sender.dispatch(third + 7_000_000, &mut |_| Outcome::Sent);
    let counts = rig.sender.counts(0);
    assert_eq!((counts.faults, counts.behind, counts.missed), (1, 1, 0), "a 22 ms rise faults on balance, not on lateness");
}

/// The balance bound on a bridge whose clocks are spaced wider than the crossings they stand for
/// (P < s: spaced 30 ms, crossings 20.83 ms apart at 120 BPM): the bound is the crossing's period,
/// not the 30 ms spacing period, so the bridge allows no more drift than an ordinary clock. In a
/// recovery whose lowest lag was 0, the first bridge clock is held half the spacing period after a
/// previous send `held` ns after the bridge's start: sent on its mandated deadline (not late), its
/// lag is `held` + 15 ms. 20 ms goes; 25 ms faults on balance, where the spacing bound (and a bound
/// that never tightens below it) allowed up to 30 ms. Controls: the bound at
/// `tick.tolerance.max(tick.period)`, and the balance clause deleted: 25 ms goes.
#[test]
fn a_wide_bridges_lag_may_rise_by_its_crossings_period_not_its_wider_spacing() {
    let rise = |held: f64| {
        let mut rig = Rig::new(PortConfig { clock: true, ..song() });
        rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
        let _ = rig.run_all(H0, at(59_500));
        let s = 30_000_000.0;
        let from = at(59_900) as f64;
        {
            let port = &mut rig.sender.ports[0];
            port.clock.sent_at = Some((from + held) as u64);
            port.clock.recovering = true;
            port.clock.lag = Some(0);
            port.clock.lag_low = Some(0);
            let mut run = port.clock.runs.pop_back().unwrap();
            run.bridge =
                Bridge { count: 3, sent: 0, from, to: from + 3.0 * s, period: P.clamp(s, 2.0 * s), first_period: P, last_period: P, read_ns: H0 };
            port.clock.runs.push_back(run);
        }
        let first = rig.sender.next_deadline().unwrap();
        assert_eq!(first as f64, (from + held + s / 2.0).ceil(), "held half the spacing period after the previous send");
        rig.sender.dispatch(first, &mut |_| Outcome::Sent);
        let counts = rig.sender.counts(0);
        (counts.faults, counts.behind, counts.missed)
    };
    assert_eq!(rise(5_000_000.0), (0, 0, 0), "a 20 ms rise goes");
    assert_eq!(rise(10_000_000.0), (1, 1, 0), "a 25 ms rise faults on balance, above the crossing's 20.83 ms period");
}
