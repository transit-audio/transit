//! The estimator's rules one by one (ADR 0043 amendment 2026-12-10 (2), items 1.2 to 1.6, 2 and
//! 3, installment 3a), on given stamps only. The tables are in `table_tests.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::fit::{Fit, bpm_of, median};
use super::*;
use transit_midi_io::ClockPulse;

/// 120 BPM in whole nanoseconds per tick.
const T: u64 = 20_833_333;
const MS: u64 = 1_000_000;
const START: u64 = 1_000_000_000;

/// Pushes `n` clocks `period` apart after `last` (or from `START`); returns the last stamp and
/// snapshot.
fn steady(e: &mut Estimator, n: usize, last: Option<u64>, period: u64) -> (u64, Snapshot) {
    let mut h = last.map_or(START, |l| l + period);
    let mut snapshot = Snapshot::default();
    for i in 0..n {
        if i > 0 {
            h += period;
        }
        snapshot = e.push(h, 1);
    }
    (h, snapshot)
}

fn locked_at_120() -> (Estimator, u64, Snapshot) {
    let mut e = Estimator::new(Policy::Readout);
    let (h, s) = steady(&mut e, 200, None, T);
    assert_eq!(s.lock, Lock::Locked);
    (e, h, s)
}

#[test]
fn the_fit_inverts_to_the_tick_position_and_its_rate() {
    let fit = Fit { c_ref: 10, a: 1e9, b: 2e7, k: 1e4 };
    for d in [-5.0, 0.0, 0.5, 3.0] {
        let t = fit.predict(10.0 + d);
        assert!((fit.phi(t) - (10.0 + d)).abs() < 1e-6, "{d}");
    }
    assert!((fit.rate(fit.a) - 1.0 / 2e7).abs() < 1e-15);
    assert!(!Fit { b: 60e9 / (24.0 * 1001.0), ..fit }.valid(), "above 1000 BPM is invalid");
    assert!(!Fit { b: 60e9 / (24.0 * 4.9), ..fit }.valid(), "below 5 BPM is invalid");
    assert_eq!(median(&mut [3.0, 1.0, 2.0, 10.0]), Some(2.5), "the mean of the two middle values");
    assert_eq!(median(&mut []), None);
}

/// Item 1.6: the revision rises with every snapshot; the epoch only at a new counting run. Item
/// 3.1: Waiting before a valid fit, Acquiring from the third clock, Locked at the fourth beat.
#[test]
fn epochs_revisions_and_lock_states_from_a_clean_start() {
    let mut e = Estimator::new(Policy::Readout);
    let first = e.push(START, 7);
    assert_eq!((first.epoch, first.revision, first.opening, first.lock), (1, 1, 7, Lock::Waiting));
    assert_eq!((first.count, first.received, first.first_count), (1, 1, 1), "the first F8 is tick 1");
    let second = e.push(START + T, 7);
    assert_eq!((second.revision, second.lock), (2, Lock::Waiting));
    let third = e.push(START + 2 * T, 7);
    assert_eq!((third.revision, third.lock, third.display), (3, Lock::Acquiring, DisplayState::Measuring));
    assert_eq!(third.shown, Some(120.0));
    let mut last = third;
    for n in 4..=97u64 {
        last = e.push(START + (n - 1) * T, 7);
        let expected = if n < 97 { Lock::Acquiring } else { Lock::Locked };
        assert_eq!(last.lock, expected, "point {n}");
        assert_eq!((last.epoch, last.revision), (1, n));
    }
    // Exact stamps at a whole-nanosecond period: the fit's tempo is that period's (T is 120.0000019 BPM).
    assert!((bpm_of(last.fit.unwrap().b) - bpm_of(T as f64)).abs() < 1e-6);
}

/// Item 2.4 rule 1 (fast): a 30% step is three growing rejected arrivals, and the window restarts
/// at the first of them. The next beat fails (a restart within it), so the lock drops to Acquiring.
#[test]
fn a_large_step_restarts_at_the_first_of_three_and_unlocks_at_the_next_beat() {
    let (mut e, h, _) = locked_at_120();
    let fast = (T as f64 / 1.3) as u64;
    let mut h = h;
    let mut rules = Vec::new();
    for _ in 0..30 {
        h += fast;
        e.push(h, 1);
        rules.push(e.last_rule());
    }
    assert_eq!(rules.iter().filter(|r| **r != Rule::None).collect::<Vec<_>>(), [&Rule::Step(3)]);
    assert_eq!(rules[2], Rule::Step(3), "at the third rejected arrival");
    let s = e.snapshot(1);
    assert_eq!(s.restarts, Restarts { step: 1, ..Restarts::default() });
    assert!((bpm_of(s.fit.unwrap().b) - 156.0).abs() < 0.01, "{:?}", s.fit);
    assert_eq!(s.lock, Lock::Acquiring, "the beat after the restart failed");
}

/// `the_restart_rules_are_exclusive_and_ordered`: a run that matches the slow step at its fifth
/// point never reaches rule 2; a same-rate run takes rule 2 at its eighth (a count correction for a
/// whole period, a latency shift otherwise); a drifting one takes rule 3.
#[test]
fn the_restart_rules_are_exclusive_and_ordered() {
    // Slow step: 0.8 ms a tick faster. (At 0.6 ms the first two drifted points fall inside the band
    // and bend the fit, the measured growths drop below 0.5 ms and rule 3 acts at the eighth: the
    // record's rules, as its 2% step row shows.)
    let (mut e, mut h, _) = locked_at_120();
    let mut acted = Vec::new();
    for _ in 0..12 {
        h += T - 800_000;
        e.push(h, 1);
        if e.last_rule() != Rule::None {
            acted.push(e.last_rule());
        }
    }
    assert_eq!(acted, [Rule::Step(5)]);
    // A same-rate offset of 8 ms (not a whole period): a latency shift at the eighth arrival.
    let (mut e, h, _) = locked_at_120();
    let mut acted = Vec::new();
    for n in 1..=10 {
        e.push(h + n * T + 8 * MS, 1);
        acted.push(e.last_rule());
    }
    assert_eq!(acted[7], Rule::LatencyShift);
    assert!(acted.iter().enumerate().all(|(i, r)| i == 7 || *r == Rule::None), "{acted:?}");
    // One period late: a count correction by one.
    let (mut e, h, before) = locked_at_120();
    for n in 1..=8 {
        e.push(h + (n + 1) * T, 1);
    }
    assert_eq!(e.last_rule(), Rule::Correction(1));
    let after = e.snapshot(1);
    assert_eq!(after.count, before.count + 9, "eight arrivals and the lost tick");
    // The fit continues unchanged in time: the renumbered newest count sits where it arrived.
    let predicted = after.fit.unwrap().predict(after.count as f64);
    assert!((predicted - (h + 9 * T) as f64).abs() < 0.1 * MS as f64, "{predicted}");
    // A drift of 0.6 ms a tick: the first drifted points are accepted and bend the fit, so the
    // rejected run grows by less than 0.5 ms a point (no slow step) and is off-rate for rule 2: rule
    // 3 at its eighth point. (At 0.3 ms a tick the fit follows the change without any rejection.)
    let (mut e, mut h, _) = locked_at_120();
    let mut acted = Vec::new();
    for _ in 0..30 {
        h += T - 600_000;
        e.push(h, 1);
        if e.last_rule() != Rule::None {
            acted.push(e.last_rule());
        }
    }
    assert_eq!(acted.first(), Some(&Rule::Drift), "{acted:?}");
    assert_eq!(e.snapshot(1).restarts.corrections, 0);
}

/// `too_few_accepted_points_keep_the_previous_fit`: a fast step whose three points the seed cannot
/// all accept (the middle one 2 ms off their line) keeps the fit in force.
#[test]
fn too_few_accepted_points_keep_the_previous_fit() {
    let (mut e, h, _) = locked_at_120();
    e.push(h + T - 6 * MS, 1);
    e.push(h + 2 * T - 16 * MS, 1);
    let kept = e.snapshot(1).fit;
    assert_eq!(e.last_rule(), Rule::None, "two rejected arrivals: the run is open");
    e.push(h + 3 * T - 30 * MS, 1);
    assert_eq!(e.last_rule(), Rule::Step(3));
    let s = e.snapshot(1);
    assert_eq!(s.accepted, 2, "the middle point is 2 ms off the line of the other two");
    assert_eq!(s.fit, kept, "the previous fit is kept and extrapolated");
}

/// `a_burst_and_a_stall_never_restart_or_correct`: a two-clock burst (one clock delivered with the
/// next) and a stall (two clocks held and delivered with the third) cost a point each, nothing more.
#[test]
fn a_burst_and_a_stall_never_restart_or_correct() {
    let (mut e, h, _) = locked_at_120();
    let mut stamps: Vec<u64> = (1..=300).map(|n| h + n * T).collect();
    stamps[10] = stamps[11];
    stamps[100] = stamps[102];
    stamps[101] = stamps[102];
    for s in stamps {
        e.push(s, 1);
    }
    let s = e.snapshot(1);
    assert_eq!((s.restarts, s.uncertain, s.epoch, s.lock), (Restarts::default(), false, 1, Lock::Locked));
}

/// A single 2 ms late stamp at 120 BPM is rejected and changes nothing a reader sees.
#[test]
fn a_single_late_stamp_is_rejected_with_no_effect() {
    let (mut e, h, before) = locked_at_120();
    let late = e.push(h + T + 2 * MS, 1);
    assert!(!e.newest_accepted());
    assert_eq!((late.fit, late.restarts, late.lock, late.shown), (before.fit, before.restarts, Lock::Locked, before.shown));
    let next = e.push(h + 2 * T, 1);
    assert_eq!((next.restarts, next.uncertain, next.lock, next.shown), (Restarts::default(), false, Lock::Locked, Some(120.0)));
}

/// `a_decreasing_stamp_marks_uncertain` (item 2.5) on the source port, and lock waits for its
/// clearing; on a readout-only port it restarts that port's readout instead (item 1.2's rule for a
/// port that is not the source).
#[test]
fn a_decreasing_stamp_marks_uncertain() {
    let mut e = Estimator::new(Policy::Source);
    let (h, _) = steady(&mut e, 200, None, T);
    let s = e.push(h - 1, 1);
    assert!(s.uncertain);
    assert_eq!(s.epoch, 1, "no new counting run on the source");
    let (h, s) = steady(&mut e, 30, Some(h), T);
    assert_eq!(s.lock, Lock::Acquiring, "an uncertain count fails the beat");
    e.clear_uncertainty();
    let (_, s) = steady(&mut e, 100, Some(h), T);
    assert_eq!((s.uncertain, s.lock), (false, Lock::Locked), "an admitted Start, Continue or Song Position clears it");
    let (mut e, h, _) = locked_at_120();
    let s = e.push(h - 1, 1);
    assert_eq!((s.uncertain, s.epoch, s.lock, s.count), (false, 2, Lock::Waiting, 1));
}

/// `a_gap_in_the_clock_ordinal_takes_the_overflow_policy_and_a_seq_gap_from_a_note_does_not`.
#[test]
fn a_gap_in_the_clock_ordinal_takes_the_overflow_policy_and_a_seq_gap_from_a_note_does_not() {
    let pulse = |ordinal: u64, seq: u64| ClockPulse { seq, ordinal, host_ns: START + ordinal * T };
    let mut port = PortFollow::default();
    let mut seq = 0;
    for ordinal in 1..=120 {
        seq += if ordinal % 3 == 0 { 5 } else { 1 };
        assert_eq!(port.push(pulse(ordinal, seq), 4).epoch, 1, "notes between clocks consume seq only");
    }
    assert_eq!(port.estimator().lock(), Lock::Locked);
    let s = port.push(pulse(123, seq + 1), 4);
    assert_eq!((s.epoch, s.lock, s.uncertain), (2, Lock::Waiting, false), "a readout port restarts its readout");
    let mut source = PortFollow::new(Policy::Source);
    for ordinal in 1..=120 {
        source.push(pulse(ordinal, ordinal), 4);
    }
    let s = source.push(pulse(122, 122), 4);
    assert_eq!((s.epoch, s.uncertain), (1, true), "the source port takes the overflow policy");
}

/// Item 1.8 and 3.2: strictly more than one beat without a clock is clock loss; the clock that
/// returns starts a new counting run (a new epoch), Waiting with the last measured tempo shown, and
/// relocks while stopped (`clock_while_stopped_locks_and_feeds_the_idle_grid_and_the_field`'s
/// estimator half, `clock_lost_while_stopped_is_waiting_not_freewheel`'s).
#[test]
fn clock_lost_for_more_than_a_beat_starts_a_new_run_and_relocks() {
    let (mut e, h, before) = locked_at_120();
    let beat = (24.0 * before.fit.unwrap().b).floor() as u64;
    let at = e.push(h + beat, 1);
    assert_eq!(at.epoch, 1, "exactly one beat is not loss");
    let back = e.push(h + 2 * beat + 1, 1);
    assert_eq!((back.epoch, back.lock, back.display, back.shown), (2, Lock::Waiting, DisplayState::Waiting, Some(120.0)));
    assert!((back.provisional_b.unwrap() - before.fit.unwrap().b).abs() < 1.0, "the last measured period is the provisional one");
    let (_, relocked) = steady(&mut e, 97, Some(h + 2 * beat + 1), T);
    assert_eq!((relocked.epoch, relocked.lock, relocked.shown), (2, Lock::Locked, Some(120.0)));
}

/// `a_rejected_early_clock_keeps_the_provisional_rate_until_a_valid_fit` (item 1.4): at 126 BPM,
/// arrivals at 0, 23.841 and 39.683 ms leave no valid fit at the third clock (the second is
/// rejected by the seed): Waiting, the provisional tempo shown as last measured, the provisional
/// timeline through the first clock. Two more on-time clocks make the fit valid.
#[test]
fn a_rejected_early_clock_keeps_the_provisional_rate_until_a_valid_fit() {
    let (mut e, h, before) = locked_at_120();
    let base = h + 5_000_000_000;
    let mut s = Snapshot::default();
    for at in [0, 23_841_000, 39_683_000] {
        s = e.push(base + at, 1);
    }
    assert_eq!((s.epoch, s.fit, s.lock, s.display, s.shown), (2, None, Lock::Waiting, DisplayState::Waiting, Some(120.0)));
    let provisional = before.fit.unwrap().b;
    assert_eq!(s.provisional_b, Some(provisional), "the last tempo measured from this device");
    let phi = s.phi(base as f64 + 2.0 * provisional).unwrap();
    assert!((phi - 3.0).abs() < 1e-9, "the provisional timeline through the first clock: {phi}");
    e.push(base + 59_524_000, 1);
    let s = e.push(base + 79_365_000, 1);
    assert_eq!(s.lock, Lock::Acquiring);
    assert!((bpm_of(s.fit.unwrap().b) - 126.0).abs() < 0.1, "{:?}", s.fit);
}

/// The cold start (item 1.4): the first three on-time clocks of a new device make a valid fit at
/// the third; before it the timeline is the provisional one, after it the fit's.
#[test]
fn a_cold_start_runs_the_provisional_timeline_until_the_third_clock() {
    let period = 60e9 / (24.0 * 126.0);
    let mut e = Estimator::new(Policy::Readout);
    let one = e.push(START, 1);
    assert_eq!((one.fit, one.provisional_b, one.phi(START as f64)), (None, None, None), "a new device: no provisional rate here");
    e.push(START + period as u64, 1);
    let three = e.push(START + (2.0 * period) as u64, 1);
    let fit = three.fit.unwrap();
    assert!((fit.bpm() - 126.0).abs() < 0.01);
    assert!((three.phi(START as f64).unwrap() - 1.0).abs() < 1e-3, "tick 1 at the first clock");
}

/// `the_provisional_rate_is_the_last_followed_tempo_of_that_device`.
#[test]
fn the_provisional_rate_is_the_last_followed_tempo_of_that_device() {
    let mut e = Estimator::new(Policy::Readout);
    let period = (60e9 / (24.0 * 126.0)) as u64;
    let (h, s) = steady(&mut e, 100, None, period);
    let back = e.push(h + 2_000_000_000, 1);
    assert_eq!(back.provisional_b, s.fit.map(|f| f.b));
}

/// Item 1.4: after a source Stop, the first clock after a source Start or Continue re-anchors (a new
/// epoch, the old fit's rate provisional) only when it comes more than 1.5 periods after the
/// previous clock (`a_clock_resumed_after_stop_re_anchors_the_phase`).
#[test]
fn a_clock_resumed_after_stop_re_anchors_the_phase() {
    let mut e = Estimator::new(Policy::Source);
    let (h, before) = steady(&mut e, 200, None, T);
    e.note_source_stop();
    e.note_source_start();
    let s = e.push(h + 2 * T, 1);
    assert_eq!((s.epoch, s.count, s.fit, s.provisional_b), (2, 1, None, before.fit.map(|f| f.b)));
    assert_eq!(s.first_stamp, h + 2 * T, "the new run begins at that clock");
}

/// `a_delayed_clock_after_continue_never_re_anchors` (a judging round's case): clocks 120 and 121 a
/// period apart, Stop, Continue, the next clock 24.834 ms after clock 121 (4 ms late, under 1.5
/// periods): no re-anchor; one late stamp, rejected, whose tick is 122 on the old grid.
#[test]
fn a_delayed_clock_after_continue_never_re_anchors() {
    let mut e = Estimator::new(Policy::Source);
    let (h, _) = steady(&mut e, 121, None, T);
    e.note_source_stop();
    e.note_source_start();
    let late = h + 24_834_000;
    let s = e.push(late, 1);
    assert_eq!(s.epoch, 1);
    assert!(!e.newest_accepted());
    assert_eq!(s.fit.unwrap().phi(late as f64).round(), 122.0);
}

/// `a_clock_running_through_a_pause_is_not_re_anchored` and `a_lost_clock_while_running_never_
/// re_anchors`: a clock on the old grid after Stop and Continue, and a gap of two periods with no
/// Stop (one lost clock, corrected at the eighth arrival), keep the epoch.
#[test]
fn a_clock_running_through_a_pause_or_a_lost_clock_never_re_anchors() {
    let mut e = Estimator::new(Policy::Source);
    let (h, _) = steady(&mut e, 200, None, T);
    e.note_source_stop();
    e.note_source_start();
    let (h, s) = steady(&mut e, 5, Some(h), T);
    assert_eq!(s.epoch, 1);
    let (_, s) = steady(&mut e, 10, Some(h + T), T);
    assert_eq!((s.epoch, s.restarts.corrections, s.uncertain), (1, 1, false));
}

/// `a_halt_and_restart_within_one_and_a_half_periods_is_corrected_by_the_latency_shift_rule`: a
/// master that halts and restarts 1.4 periods after its last clock, at a new phase, keeps the old
/// grid until the eighth arrival, where rule 2 finds an offset that is not a whole tick.
#[test]
fn a_halt_and_restart_within_one_and_a_half_periods_is_corrected_by_the_latency_shift_rule() {
    let mut e = Estimator::new(Policy::Source);
    let (h, _) = steady(&mut e, 200, None, T);
    e.note_source_stop();
    e.note_source_start();
    let restart = h + (1.4 * T as f64) as u64;
    let mut rules = Vec::new();
    for n in 0..8 {
        let s = e.push(restart + n * T, 1);
        assert_eq!(s.epoch, 1);
        rules.push(e.last_rule());
    }
    assert_eq!(rules[7], Rule::LatencyShift, "{rules:?}");
}

/// Item 2.7: a ramp moves the shown value through the tracking state and back to steady, exact at
/// the held end tempo; a restart resets the display window (Measuring until 25 points).
#[test]
fn the_display_tracks_a_ramp_and_settles_on_the_held_tempo() {
    let mut e = Estimator::new(Policy::Readout);
    let (mut h, s) = steady(&mut e, 24 * 40, None, T);
    assert_eq!((s.display, s.shown), (DisplayState::Steady, Some(120.0)));
    let mut states = Vec::new();
    // 2% per quarter for 8 quarters, then held.
    let mut period = T as f64;
    for i in 0..24 * 8 {
        if i % 24 == 0 {
            period /= 1.02;
        }
        h += period as u64;
        states.push(e.push(h, 1).display);
    }
    assert!(states.contains(&DisplayState::Tracking), "{states:?}");
    let (_, s) = steady(&mut e, 24 * 40, Some(h), period as u64);
    let end = bpm_of(period as u64 as f64);
    assert_eq!(s.display, DisplayState::Steady);
    assert!((s.shown.unwrap() - end).abs() <= 0.05 + 1e-9, "{:?} against {end}", s.shown);
    // A restart clears the display window.
    let (mut e, mut h, _) = locked_at_120();
    let fast = (T as f64 / 1.3) as u64;
    let mut after = Vec::new();
    for _ in 0..40 {
        h += fast;
        after.push(e.push(h, 1).display);
    }
    assert!(after.contains(&DisplayState::Measuring), "{after:?}");
}

/// The readout slot round-trips a snapshot exactly and an empty slot reads nothing.
#[test]
fn the_readout_slot_round_trips_a_snapshot() {
    let slot = Slot::default();
    assert_eq!(slot.read(), None);
    let (e, _, mut s) = locked_at_120();
    s.uncertain = true;
    s.provisional_b = Some(12_345.5);
    s.restarts = Restarts { step: 1, latency: 2, drift: 3, corrections: u32::MAX };
    slot.publish(&s);
    assert_eq!(slot.read(), Some(s));
    slot.publish(&e.snapshot(9));
    assert_eq!(slot.read(), Some(e.snapshot(9)));
    slot.clear();
    assert_eq!(slot.read(), None);
}

/// Pushing a stamp allocates nothing (the storage is reserved when the estimator is made), through
/// restarts, a correction, a new run and the display updates.
#[test]
fn the_estimator_allocates_nothing_per_clock() {
    let mut e = Estimator::new(Policy::Readout);
    let slot = Slot::default();
    let ((), stats) = transit_rt::testing::measure(|| {
        let (mut h, _) = steady(&mut e, 400, None, T);
        for n in 1..=8 {
            slot.publish(&e.push(h + (n + 1) * T, 1));
        }
        h += 9 * T;
        for _ in 0..40 {
            h += (T as f64 / 1.3) as u64;
            slot.publish(&e.push(h, 1));
        }
        slot.publish(&e.push(h + 3_000_000_000, 1));
    });
    assert!(stats.is_zero(), "{stats:?}");
}
