//! Item 2's tables (ADR 0043 amendment 2026-12-10 (2)) on stamps alone, installment 3a: the tempo,
//! accepted counts, restarts, corrections, uncertainty and shown values of each named fixture,
//! grid phase and seed. The phase columns are installment 3b's (they need the audio callback).
//!
//! Lock lands at the 97th Clock: item 2.6 requires a full window of 25 points and section 3
//! evaluates a beat every 24 new intervals (the steady table's lock column, corrected 2026-12-11
//! from the simulation's 96).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::fit::bpm_of;
use super::fixtures::{PyRandom, Trace, adversarial, din, grid, ns, phases, pulses_const, pulses_tempo, trace, usb};

/// The point at which item 2.6's fourth consistent beat lands from a clean start: beats at points
/// 25, 49, 73 and 97 (item 2's steady table, as corrected 2026-12-11).
const LOCKED_AT: u64 = 97;

fn no_restarts(t: &Trace, what: &str) {
    assert_eq!(t.restarts, Default::default(), "{what}: restarts or corrections {:?} at {:?}", t.restarts, t.rules);
    assert!(!t.uncertain, "{what}: uncertainty");
    assert_eq!(t.new_runs, 0, "{what}: a new counting run");
}

/// Item 2's steady table: lock by the fourth beat, no beat failing after it, the fewest accepted of
/// 25 (25 on the grid, 23 on USB), no restart, correction or uncertainty, and the shown value exact
/// from 10 s to two minutes, over the twenty grid phases.
#[test]
fn steady_tempos_on_the_grid_and_usb_lock_and_show_the_tempo_exactly() {
    for bpm in [60.0, 120.0, 250.0, 300.0] {
        for usb_fixture in [false, true] {
            let mut fewest = u32::MAX;
            for phase in phases() {
                let source = pulses_const(bpm, (bpm * 24.0 / 60.0 * 120.0) as usize);
                let stamps = if usb_fixture { usb(&source, phase) } else { grid(&source, phase) };
                let what = format!("{bpm} BPM, usb {usb_fixture}, phase {phase}");
                let t = trace(&stamps);
                assert_eq!(t.locked_at, Some(LOCKED_AT), "{what}");
                assert_eq!(t.beats_failed_after_lock, 0, "{what}");
                no_restarts(&t, &what);
                assert_eq!(t.shown_after(ns(stamps[0]), 10_000_000_000), [bpm], "{what}");
                fewest = fewest.min(t.fewest_accepted.unwrap());
            }
            assert_eq!(fewest, if usb_fixture { 23 } else { 25 }, "{bpm} BPM, usb {usb_fixture}");
        }
    }
}

/// The record's text after the steady table: the shown value is exact at 60.1, 120.1, 133.3, 250.1
/// and 300.1 BPM from 12 s to 60 s, three random grid phases each (Python seeds 1, 2 and 3, as the
/// simulation drew them); 250.1 is also among item 11.2's steady cases.
#[test]
fn tenths_of_a_bpm_are_shown_exactly_after_twelve_seconds() {
    for bpm in [60.1, 120.1, 133.3, 250.1, 300.1] {
        for seed in 1..=3 {
            let phase = PyRandom::new(seed).random();
            let source = pulses_const(bpm, (bpm * 24.0 / 60.0 * 60.0) as usize);
            let stamps = grid(&source, phase);
            let t = trace(&stamps);
            let what = format!("{bpm} BPM, seed {seed}");
            no_restarts(&t, &what);
            assert_eq!(t.locked_at, Some(LOCKED_AT), "{what}");
            assert_eq!(t.shown_after(ns(stamps[0]), 12_000_000_000), [bpm], "{what}");
        }
    }
}

fn delayed_at_300(delays: &[f64], phase: f64) -> Vec<f64> {
    let source = pulses_const(300.0, 300 * 24 / 60 * 30);
    let mut stamps = grid(&source, phase);
    for (j, d) in delays.iter().enumerate() {
        stamps[1000 + j] = (source[1000 + j] + phase + d).floor() - phase;
    }
    // Deliveries kept in order: a clock delivered late is stamped no earlier than the one before it
    // (9 ms late at 300 BPM would otherwise be stamped after the next, on-time clock).
    for i in 1..stamps.len() {
        stamps[i] = stamps[i].max(stamps[i - 1]);
    }
    stamps
}

/// A judging round's delivery sequences at 300 BPM (ticks 1000 onward delayed): no restart, no
/// count correction, no uncertainty, at the four phases of the table.
#[test]
fn the_judges_delivery_sequences_never_restart_correct_or_mark_uncertain() {
    for delays in [&[7.0, 7.0, 7.0, 7.0][..], &[8.0, 7.0, 8.0, 9.0], &[2.0, 3.0, 4.0], &[1.0, 2.0, 3.0, 4.0], &[4.0, 4.0, 4.0, 4.0]] {
        for phase in [0.0, 0.37, 0.5, 0.9] {
            let t = trace(&delayed_at_300(delays, phase));
            no_restarts(&t, &format!("delays {delays:?}, phase {phase}"));
        }
    }
}

/// Outside the tested envelope: five ticks delayed 2 to 6 ms (the table's row) and 1 to 5 ms (item
/// 11.2 and the known limit) at 300 BPM do not qualify as a step: no restart, no uncertainty.
#[test]
fn five_growing_delays_at_300_bpm_are_not_taken_for_a_step() {
    for delays in [[2.0, 3.0, 4.0, 5.0, 6.0], [1.0, 2.0, 3.0, 4.0, 5.0]] {
        for phase in [0.0, 0.37, 0.8] {
            let t = trace(&delayed_at_300(&delays, phase));
            no_restarts(&t, &format!("delays {delays:?}, phase {phase}"));
        }
    }
}

/// The adversarial table: runs of 2 to 4 ticks each delayed up to 4 ms, 20 phases times 3 seeds,
/// 90 s each, with the simulation's own random draws. No step restart, count correction or
/// uncertainty; the latency-shift restarts as measured on the built estimator (1 at 60 BPM, 5 at
/// 120, none faster; the table read 6 at 120 until its 2026-12-11 correction: the script banded with
/// 0.08*b and seeded at the arrival count, where the record says the seed band R and the newest
/// remaining point; with those two script choices the build gives the script's 6).
#[test]
fn adversarial_delivery_never_takes_a_step_or_corrects_the_count() {
    for (bpm, latency_shifts) in [(60.0, 1), (120.0, 5), (250.0, 0), (300.0, 0)] {
        let (mut steps, mut corrections, mut shifts) = (0, 0, 0);
        for phase in phases() {
            for seed in 0..3u64 {
                let mut rng = PyRandom::new(1000 * seed + (phase * 100.0) as u64 + bpm as u64);
                let source = pulses_const(bpm, (bpm * 24.0 / 60.0 * 90.0) as usize);
                let t = trace(&adversarial(&source, phase, &mut rng));
                assert!(!t.uncertain && t.new_runs == 0, "{bpm} BPM, phase {phase}, seed {seed}");
                steps += t.step_restarts();
                corrections += t.restarts.corrections;
                shifts += t.restarts.latency;
            }
        }
        assert_eq!((steps, corrections), (0, 0), "{bpm} BPM");
        assert_eq!(shifts, latency_shifts, "{bpm} BPM latency-shift restarts");
    }
}

/// The lost and duplicated table: one lost, two lost and one duplicated tick at tick 1200, 120 and
/// 300 BPM, 20 phases: each corrected by rule 2 at the eighth arrival after a loss and the ninth
/// after a duplicate (item 11.3: by the ninth), never uncertain, no restart.
#[test]
fn a_lost_two_lost_or_a_duplicated_tick_is_corrected_by_the_ninth_arrival() {
    for bpm in [120.0, 300.0] {
        for (case, expected_k, detected_after) in [("lost", 1, 7), ("two lost", 2, 7), ("duplicated", -1, 8)] {
            for phase in phases() {
                let source = pulses_const(bpm, (bpm * 24.0 / 60.0 * 60.0) as usize);
                let mut stamps = grid(&source, phase);
                let at = 1200;
                match case {
                    "lost" => {
                        stamps.remove(at);
                    }
                    "two lost" => {
                        stamps.remove(at);
                        stamps.remove(at);
                    }
                    _ => stamps.insert(at, stamps[at]),
                }
                let t = trace(&stamps);
                let what = format!("{case} at {bpm} BPM, phase {phase}");
                assert!(!t.uncertain && t.new_runs == 0, "{what}");
                assert_eq!(t.step_restarts() + t.restarts.latency, 0, "{what}: {:?}", t.rules);
                assert_eq!(t.rules, [(at + detected_after, super::Rule::Correction(expected_k))], "{what}");
            }
        }
    }
}

/// The DIN fixture (alternating 250 us) at 120 BPM: locked, no restart, the tempo shown exactly.
#[test]
fn the_din_fixture_locks_without_a_restart() {
    let source = pulses_const(120.0, 120 * 24 / 60 * 120);
    let stamps = din(&source);
    let t = trace(&stamps);
    no_restarts(&t, "DIN");
    assert_eq!(t.locked_at, Some(LOCKED_AT));
    assert_eq!(t.shown_after(ns(stamps[0]), 10_000_000_000), [120.0]);
}

fn ramp(rate: f64, up: bool) -> Vec<f64> {
    let quarters = (250.0f64 / 50.0).ln() / (1.0 + rate).ln();
    let (from, to) = if up { (50.0, 250.0) } else { (250.0, 50.0) };
    let hold_from = move |_: f64| from;
    let hold_to = move |_: f64| to;
    let sweep = move |q: f64| if up { 50.0 * (1.0 + rate).powf(q) } else { 250.0 / (1.0 + rate).powf(q) };
    pulses_tempo(&[(8.0, &hold_from), (quarters, &sweep), (16.0, &hold_to)])
}

/// The sweep table (`tempo_ramp_50_to_250`): 2%, 5% and 10% per quarter, up and down, 10 grid
/// phases: no uncertainty or correction; restarts as measured on the built estimator (none at 2% and
/// 5%; 8 up and 1 down at 10%: the table read 7 up until its 2026-12-11 correction, for the same two
/// script choices as the adversarial row). At 2% per quarter also the DIN fixture, without a restart.
/// The source times use `ln` and `powf`: these exact counts are to be proven on Linux once.
#[test]
fn tempo_sweeps_follow_with_the_tables_restarts_and_never_uncertain() {
    for (rate, up_restarts, down_restarts) in [(0.02, 0, 0), (0.05, 0, 0), (0.10, 8, 1)] {
        for (up, expected) in [(true, up_restarts), (false, down_restarts)] {
            let source = ramp(rate, up);
            let mut restarts = 0;
            for phase in phases().into_iter().step_by(2) {
                let t = trace(&grid(&source, phase));
                let what = format!("{rate} per quarter, up {up}, phase {phase}");
                assert!(!t.uncertain && t.new_runs == 0 && t.restarts.corrections == 0, "{what}: {:?}", t.rules);
                restarts += t.step_restarts();
                // The final tempo is followed: the last fit within 1% of the held end tempo.
                let end = if up { 250.0 } else { 50.0 };
                assert!((bpm_of(t.last.fit.unwrap().b) - end).abs() < 0.01 * end, "{what}");
            }
            assert_eq!(restarts, expected, "{rate} per quarter, up {up}");
        }
    }
    for up in [true, false] {
        let t = trace(&din(&ramp(0.02, up)));
        no_restarts(&t, &format!("DIN sweep, up {up}"));
    }
}

/// The step table, `a_tempo_step_never_marks_the_count_uncertain_or_corrects_the_count`: steps of
/// 2%, 5%, 10% and 30% from 120 BPM after 32 quarters plus a quarter of the step phase, 20 grid
/// phases times 4 step phases: step restarts per case 0, 1 to 2, 1 and 1; never uncertain, no count
/// correction; the new tempo followed.
#[test]
fn a_tempo_step_never_marks_the_count_uncertain_or_corrects_the_count() {
    for (pct, lo, hi) in [(2.0, 0, 0), (5.0, 1, 2), (10.0, 1, 1), (30.0, 1, 1)] {
        let after = 120.0 * (1.0 + pct / 100.0);
        for phase in phases() {
            for step_phase in 0..4 {
                let before = |_: f64| 120.0;
                let new = move |_: f64| after;
                let source = pulses_tempo(&[(32.0 + f64::from(step_phase) / 4.0, &before), (32.0, &new)]);
                let t = trace(&grid(&source, phase));
                let what = format!("{pct}% step, phase {phase}, step phase {step_phase}");
                assert!(!t.uncertain && t.new_runs == 0, "{what}");
                assert_eq!((t.restarts.corrections, t.restarts.latency), (0, 0), "{what}: {:?}", t.rules);
                assert!((lo..=hi).contains(&t.step_restarts()), "{what}: {:?}", t.rules);
                // The record's requirement after a step: re-lock, and the displayed tempo reads the new
                // tempo. Bound: the shown value is B_long rounded to 0.1 BPM, moved only when 0.08 BPM
                // away, so it sits within 0.08 + 0.05 of B_long; B_long over the 8 s display window on a
                // 1 ms grid resolves about B * 1 ms / 8 s (0.02 BPM at 156 BPM): 0.15 BPM in all. The
                // fit's own period is not bounded here: on a 1 ms grid the slope trend jitters it by
                // up to about 0.7% (implementation notes, for 3b's phase bounds).
                assert_eq!(t.last.lock, super::Lock::Locked, "{what}");
                assert!((t.last.shown.unwrap() - after).abs() <= 0.15, "{what}: shown {:?}", t.last.shown);
            }
        }
    }
}
