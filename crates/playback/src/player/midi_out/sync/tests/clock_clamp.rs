//! ADR 0066 section 6: where the clock clamp binds and how a run returns to its grid. A record
//! read in time with nothing sent ahead never binds it; a clock interval that holds tempo events of
//! its own shorter than the spacing limit is held at the limit without a fault; and after crossings
//! sent ahead under a negative Delay, the deadlines follow the stated clamp, crossing by crossing,
//! through a piecewise new map, onto the grid at the stated condition. The fixture of `tests.rs`:
//! 48 kHz, every record, time and outcome injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocked};
use super::clock_review::{receive, run_stamped};
use super::*;

const LEAD_NS: u64 = 10_000_000;
/// One device frame in ms: the sender's deadlines are frame-exact, the models below are not.
const FRAME_MS: f64 = 1000.0 / 48_000.0;

fn delayed(ms: f64) -> PortConfig {
    PortConfig { output_delay_ms: ms, ..clocked() }
}

/// The wire deadline (ns, as f64) of crossing `k` under `m` for a run from song zero at frame
/// 48 000 with Delay `delay_ms`.
fn grid_from_start(m: &TempoMap, k: i64, delay_ms: f64) -> f64 {
    let s = m.tick_to_samples_f(40 * k, transit_time::SampleRate::HZ_48000);
    H0 as f64 + (48_000.0 + s) * 1e9 / 48_000.0 + delay_ms * 1e6
}

/// The local period (ns) at crossing `k` under `m` (the tempo at its tick).
fn period(m: &TempoMap, k: i64) -> f64 {
    60e9 / (m.tempo_at_tick(40 * k) * 24.0)
}

/// Every running Clock's crossing number and deadline, the count checked (every Clock once, in
/// order).
fn deadlines(stamped: &[(u64, Wire)]) -> Vec<(i64, f64)> {
    let wires: Vec<Wire> = stamped.iter().map(|(_, w)| *w).collect();
    let counted = receive(&wires);
    for (n, &(k, _)) in counted.iter().enumerate() {
        assert_eq!(k, n as i64, "every Clock once, in order");
    }
    counted.iter().map(|&(k, d)| (k, d as f64)).collect()
}

/// Revision 7: a Tempo record read in time at Delay 0 (nothing sent ahead) whose maps hold no tempo
/// event inside a clock interval never binds the clamp: every crossing after it is on its new grid
/// within a frame, through three records in a row. Inside a clock interval holding tempo events of
/// its own (120 BPM at ticks 0 and 40 of the interval, 600 BPM from tick 1 to 38: about 5.4 ms
/// against a 10.42 ms limit), a timely read binds it there and only there (see the next test).
/// Base: holds (guard). Control: the clamp applied with the larger period as its lower limit (every
/// interval held at half the old period, so a speedup's crossings fall off the grid).
#[test]
fn the_clamp_binds_on_a_timely_read_only_inside_a_clock_interval_holding_tempo_events() {
    let mut rig = Rig::new(delayed(0.0));
    rig.map = Arc::new(TempoMap::new(120.0, 4, 4).unwrap());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let mut stamped = Vec::new();
    // (frame, new BPM): each edit's old position re-anchored to the same tick under the new map.
    let (mut now, mut frame0, mut pos0, mut bpm0) = (H0, 48_000u64, 0f64, 120.0);
    let mut records = Vec::new();
    for (i, (frame, bpm)) in [(300_300u64, 90.0), (500_100, 150.0), (700_200, 133.0)].into_iter().enumerate() {
        let observed = host(frame) - LEAD_NS;
        stamped.extend(run_stamped(&mut rig.sender, now, observed));
        let old = pos0 + (frame - frame0) as f64;
        let moved = (old * bpm0 / bpm).round();
        rig.map = Arc::new(TempoMap::new(bpm, 4, 4).unwrap());
        rig.feed(record(1 + i as u64, AppliedKind::Tempo, moved as i64, true, frame), observed);
        records.push((frame, moved, bpm));
        (now, frame0, pos0, bpm0) = (observed, frame, moved, bpm);
    }
    stamped.extend(run_stamped(&mut rig.sender, now, now + 2_000_000_000));
    assert_eq!(rig.sender.counts(0).faults, 0);
    let got = deadlines(&stamped);
    // Every crossing's deadline is its grid deadline under the record in force at its frame.
    let mut checked = 0;
    for &(k, d) in &got {
        let Some(&(frame, moved, bpm)) = records.iter().rev().find(|r| d >= at(r.0) as f64) else { continue };
        let spc = 48_000.0 * 60.0 / (bpm * 24.0);
        let grid = at(frame) as f64 + (k as f64 * spc - moved) * 1e9 / 48_000.0;
        assert!((d - grid).abs() / 1e6 <= FRAME_MS, "crossing {k} due {d}, its grid {grid} under {bpm} BPM");
        checked += 1;
    }
    assert!(checked > 100, "the crossings after the records checked ({checked})");
}

/// Revision 6 (b): 120 BPM, with 600 BPM from tick 4001 to 4038 inside the clock interval between
/// crossings 100 and 101 (ticks 4000 and 4040). On the grid that interval is about 5.4 ms, under
/// half the smaller endpoint period (10.42 ms), which today's spacing test faults; the clamp holds
/// crossing 101 at the limit, 10.42 ms after crossing 100, with no fault, and crossing 102 is on
/// its grid again. Base: holds (guard; the clamp is the first pass's). Control: crossing 101 sent
/// at its grid deadline (the clamp's lower limit removed), which faults the port.
#[test]
fn a_clock_interval_holding_tempo_events_is_held_at_the_spacing_limit_without_a_fault() {
    let mut m = TempoMap::new(120.0, 4, 4).unwrap();
    m.set_tempo(4_001, 600.0).unwrap();
    m.set_tempo(4_038, 120.0).unwrap();
    let mut rig = Rig::new(delayed(0.0));
    rig.map = Arc::new(m.clone());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let stamped = run_stamped(&mut rig.sender, H0, H0 + 4_000_000_000);
    assert_eq!(rig.sender.counts(0).faults, 0, "no fault");
    let got = deadlines(&stamped);
    let d = |k: i64| got.iter().find(|g| g.0 == k).unwrap().1;
    let interval = (grid_from_start(&m, 101, 0.0) - grid_from_start(&m, 100, 0.0)) / 1e6;
    assert!(interval < 6.0, "the grid interval is short: {interval} ms");
    assert!((d(100) - grid_from_start(&m, 100, 0.0)).abs() / 1e6 <= FRAME_MS, "crossing 100 on its grid");
    let held = (d(101) - d(100)) / 1e6;
    assert!((held - 10.4167).abs() <= FRAME_MS, "crossing 101 held at the limit: {held} ms after crossing 100");
    for k in 102..110 {
        assert!((d(k) - grid_from_start(&m, k, 0.0)).abs() / 1e6 <= FRAME_MS, "crossing {k} on its grid again");
    }
}

/// Section 6's return to the grid, checked crossing by crossing against the stated clamp: Delay
/// -100 ms, a 10 ms lead, a crossing-aligned boundary B (crossing 96, old position 96 000 at 120
/// BPM), the new map piecewise inside the sent-ahead window (a second tempo at tick 3900, between
/// B and the last crossing sent ahead). After the crossings sent ahead (96 to 100), each deadline
/// is d_k = max(g_k, d_prev + min(p_prev, p_k)/2) while the last tick sent was on or behind its
/// grid (e >= 0), and min(that, d_prev + 2 max(p_prev, p_k)) while ahead (e < 0), with the lag e
/// of the last tick sent; once a crossing is on its grid every later one is. A slowdown (60 then 90
/// BPM: ahead) and a speedup (240 then 200 BPM: behind). Base: holds (guard). Control: the lag taken
/// from the run's first crossing instead of the last tick sent (`PortClock::last`), which changes
/// the second crossing after the window.
#[test]
fn the_clamp_return_to_the_grid_follows_the_stated_conditions() {
    let edit = 144_000u64;
    for (first, second, label) in [(60.0, 90.0, "slowdown, ahead"), (240.0, 200.0, "speedup, behind")] {
        let mut new = TempoMap::new(first, 4, 4).unwrap();
        new.set_tempo(3_900, second).unwrap();
        let old = TempoMap::new(120.0, 4, 4).unwrap();
        let mut rig = Rig::new(delayed(-100.0));
        rig.map = Arc::new(old.clone());
        rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
        let observed = host(edit) - LEAD_NS;
        let mut stamped = run_stamped(&mut rig.sender, H0, observed);
        let ahead = stamped.iter().filter(|(_, w)| w.message == Message::Clock).count() as i64 - 1;
        assert_eq!(ahead, 100, "{label}: crossings 96 to 100 sent ahead");
        let moved = new.tick_to_samples(3_840, transit_time::SampleRate::HZ_48000);
        rig.map = Arc::new(new.clone());
        rig.feed(record(1, AppliedKind::Tempo, moved, true, edit), observed);
        stamped.extend(run_stamped(&mut rig.sender, observed, observed + 3_000_000_000));
        assert_eq!(rig.sender.counts(0).faults, 0, "{label}: no fault");
        let got = deadlines(&stamped);
        let d = |k: i64| got.iter().find(|g| g.0 == k).unwrap().1;
        // Crossing k's grid deadline under the new map from the record (wire time).
        let grid =
            |k: i64| at(edit) as f64 + (new.tick_to_samples_f(40 * k, transit_time::SampleRate::HZ_48000) - moved as f64) * 1e9 / 48_000.0 - 100e6;
        let (mut d_prev, mut p_prev, mut g_prev) = (d(100), period(&old, 100), grid(100));
        let mut on_grid = None;
        for k in 101..130 {
            let (g, p) = (grid(k), period(&new, k));
            let lo = d_prev + p_prev.min(p) / 2.0;
            let e = d_prev - g_prev;
            let want = if e >= 0.0 { g.max(lo) } else { g.max(lo).min(d_prev + 2.0 * p_prev.max(p)) };
            assert!(
                (d(k) - want).abs() / 1e6 <= FRAME_MS,
                "{label}: crossing {k} due {} ms after B, the clamp says {} ms",
                (d(k) - grid(96)) / 1e6,
                (want - grid(96)) / 1e6
            );
            if (want - g).abs() / 1e6 <= FRAME_MS {
                on_grid.get_or_insert(k);
            } else {
                assert!(on_grid.is_none(), "{label}: crossing {k} off its grid after the run was on it");
            }
            (d_prev, p_prev, g_prev) = (d(k), p, g);
        }
        assert!(on_grid.is_some_and(|k| k > 101), "{label}: the clamp bound and the run then returned to its grid ({on_grid:?})");
    }
}
