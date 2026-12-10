//! ADR 0066 section 6: the running MIDI clock across a Tempo record (a tempo change during play
//! that kept the playhead's beat). The run numbers straight on by beat under the new map; crossings
//! a negative Delay sent ahead stay sent and counted, and the clamp times the ones after them; a
//! crossing that cannot be sent by its grid deadline is sent on its mandated deadline with no
//! lateness fault, and a Basis record during that recovery keeps the clamp. The fixture of
//! `tests.rs`: 48 kHz, every record, time and outcome injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocked};
use super::clock_review::{receive, run_stamped};
use super::*;

/// How far ahead of its presentation a record is observed (the record lead).
const LEAD_NS: u64 = 10_000_000;

fn map(bpm: f64) -> Arc<TempoMap> {
    Arc::new(TempoMap::new(bpm, 4, 4).unwrap())
}

fn delayed(ms: f64) -> PortConfig {
    PortConfig { output_delay_ms: ms, ..clocked() }
}

/// Play from song zero at frame 48 000 under `from` BPM with Delay `delay_ms`; at output frame
/// `edit` (the old position `edit - 48 000`) the tempo becomes `to` BPM, re-anchored to the same
/// tick, the Tempo record observed one lead ahead. Returns the rig, every wire with its send time,
/// and the re-anchored position.
fn tempo_case(from: f64, to: f64, delay_ms: f64, edit: u64) -> (Rig, Vec<(u64, Wire)>, i64) {
    let mut rig = Rig::new(delayed(delay_ms));
    rig.map = map(from);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let observed = host(edit) - LEAD_NS;
    let mut stamped = run_stamped(&mut rig.sender, H0, observed);
    let old = (edit - 48_000) as f64;
    let moved = (old * from / to).round() as i64;
    rig.map = map(to);
    rig.feed(record(1, AppliedKind::Tempo, moved, true, edit), observed);
    stamped.extend(run_stamped(&mut rig.sender, observed, observed + 4_000_000_000));
    (rig, stamped, moved)
}

/// The deadline (ns) of the device frame presenting session position `s` after the Tempo record
/// at `edit` presenting `moved`, with Delay `delay_ms`.
fn new_grid(edit: u64, moved: i64, s: i64, delay_ms: f64) -> i64 {
    at(edit + (s - moved) as u64) as i64 + (delay_ms * 1e6) as i64
}

/// A Tempo record between two crossings at Delay 0: the receiver counts every Clock in order, the
/// first crossing after the record is the first the old run had not reached (961), timed on the new
/// map's grid from the record, and every crossing after it follows the new period. The interval
/// across the change lies between the two periods; no fault, no transport byte.
#[test]
fn a_tempo_record_numbers_the_clock_straight_on_by_beat() {
    for to in [60.0, 240.0, 121.0] {
        let edit = 1_008_300;
        let (rig, stamped, moved) = tempo_case(120.0, to, 0.0, edit);
        let what = format!("120 to {to} BPM");
        assert_eq!(rig.sender.counts(0).faults, 0, "{what}");
        let wires: Vec<Wire> = stamped.iter().map(|(_, w)| *w).collect();
        let counted = receive(&wires);
        for (n, &(k, _)) in counted.iter().enumerate() {
            assert_eq!(k, n as i64, "{what}: every Clock in order");
        }
        let spc = 48_000.0 * 60.0 / (to * 24.0);
        let last_old = counted.iter().position(|&(_, d)| d == at(1_008_000)).expect("crossing 960 on the old grid");
        assert_eq!(counted[last_old].0, 960);
        for (k, d) in counted.iter().skip(last_old + 1).take(20) {
            let s = (*k as f64 * spc).round() as i64;
            let expected = new_grid(edit, moved, s, 0.0);
            assert!((*d as i64 - expected).abs() <= 21_000, "{what}: crossing {k} at {d}, its new grid {expected}");
        }
        assert!(wires.iter().all(|w| w.message == Message::Clock || w.message == Message::Start), "{what}: no Stop or Song Position");
    }
}

/// The finding's speedup (revision 5): Delay -100 ms, a 10 ms record lead, 60 to 120 BPM at a
/// crossing-aligned boundary B. The crossings at B, B + 41.7 and B + 83.3 ms went at 60 BPM before
/// the record was read; the next on the new grid (B + 62.5 ms) lies before the last one sent, which
/// the spacing check would fault. The clamp sends B + 93.75, 104.17 and 114.58 ms and is on the
/// grid at B + 125 ms (presentation times; the wire deadlines are 100 ms earlier), with no fault and
/// the count exact.
#[test]
fn clocks_sent_ahead_under_a_negative_delay_keep_their_count_through_a_speedup_without_a_fault() {
    // B: old position 192 000 at 60 BPM (crossing 96), frame 240 000.
    let edit = 240_000;
    let (rig, stamped, moved) = tempo_case(60.0, 120.0, -100.0, edit);
    assert_eq!(moved, 96_000);
    assert_eq!(rig.sender.counts(0).faults, 0, "no fault");
    let wires: Vec<Wire> = stamped.iter().map(|(_, w)| *w).collect();
    let counted = receive(&wires);
    for (n, &(k, _)) in counted.iter().enumerate() {
        assert_eq!(k, n as i64, "every Clock in order");
    }
    let b = at(edit) as f64 - 100e6;
    let deadline = |k: i64| counted.iter().find(|c| c.0 == k).map(|c| c.1 as f64 - b).unwrap();
    for (k, presented_ms) in [(96, 0.0), (97, 41.667), (98, 83.333), (99, 93.75), (100, 104.167), (101, 114.583), (102, 125.0), (103, 145.833)] {
        let d = deadline(k) / 1e6;
        assert!((d - presented_ms).abs() < 0.03, "crossing {k} due {d} ms after B's wire time, not {presented_ms}");
    }
}

/// The finding's slowdown: Delay -100 ms, 120 to 60 BPM at a crossing-aligned boundary. Crossings
/// at B to B + 83.3 ms went at 120 BPM; the next, on the 60 BPM grid at B + 208.3 ms, would leave a
/// 125 ms gap: the clamp sends it at B + 166.7 ms (two new periods after the last), then B + 250 ms
/// on its grid.
#[test]
fn clocks_sent_ahead_under_a_negative_delay_keep_their_count_through_a_slowdown() {
    // B: old position 96 000 at 120 BPM (crossing 96), frame 144 000.
    let edit = 144_000;
    let (rig, stamped, moved) = tempo_case(120.0, 60.0, -100.0, edit);
    assert_eq!(moved, 192_000);
    assert_eq!(rig.sender.counts(0).faults, 0);
    let wires: Vec<Wire> = stamped.iter().map(|(_, w)| *w).collect();
    let counted = receive(&wires);
    for (n, &(k, _)) in counted.iter().enumerate() {
        assert_eq!(k, n as i64);
    }
    let b = at(edit) as f64 - 100e6;
    let deadline = |k: i64| counted.iter().find(|c| c.0 == k).map(|c| c.1 as f64 - b).unwrap();
    for (k, presented_ms) in [(96, 0.0), (100, 83.333), (101, 166.667), (102, 250.0), (103, 291.667)] {
        let d = deadline(k) / 1e6;
        assert!((d - presented_ms).abs() < 0.03, "crossing {k} due {d} ms after B's wire time, not {presented_ms}");
    }
}

/// Revision 6: the 60 to 120 BPM recovery at Delay -100 ms, a Basis record (frame at B + 20 ms,
/// read at B + 10 ms) while it runs: crossing 101 goes at B + 114.58 ms and 102 at B + 125 ms, its
/// grid deadline, as with no Basis record, and nothing faults.
#[test]
fn a_basis_record_during_a_clock_recovery_keeps_the_clamp() {
    let edit = 240_000;
    let mut rig = Rig::new(delayed(-100.0));
    rig.map = map(60.0);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let observed = host(edit) - LEAD_NS;
    let mut stamped = run_stamped(&mut rig.sender, H0, observed);
    rig.map = map(120.0);
    rig.feed(record(1, AppliedKind::Tempo, 96_000, true, edit), observed);
    let basis_frame = edit + 960;
    let read = host(edit) + 10_000_000;
    stamped.extend(run_stamped(&mut rig.sender, observed, read));
    rig.feed(record(2, AppliedKind::Basis, 96_000 + 960, true, basis_frame), read);
    stamped.extend(run_stamped(&mut rig.sender, read, read + 2_000_000_000));
    assert_eq!(rig.sender.counts(0).faults, 0);
    let wires: Vec<Wire> = stamped.iter().map(|(_, w)| *w).collect();
    let counted = receive(&wires);
    for (n, &(k, _)) in counted.iter().enumerate() {
        assert_eq!(k, n as i64);
    }
    let b = at(edit) as f64 - 100e6;
    let deadline = |k: i64| counted.iter().find(|c| c.0 == k).map(|c| c.1 as f64 - b).unwrap();
    for (k, presented_ms) in [(100, 104.167), (101, 114.583), (102, 125.0), (103, 145.833)] {
        let d = deadline(k) / 1e6;
        assert!((d - presented_ms).abs() < 0.03, "crossing {k} due {d} ms, not {presented_ms}");
    }
}

/// Revision 8's case: 60 to 600 BPM at Delay -100 ms, a 10 ms lead, a crossing-aligned boundary.
/// The first unsent crossing's clamped deadline has already passed when the record is read on time:
/// it goes at once, the later ones at the minimum spacing (2.08 ms), until a crossing is sent on its
/// grid deadline; none is faulted for lateness, and the count is exact.
#[test]
fn a_recovery_whose_deadlines_have_passed_sends_them_at_once_without_a_lateness_fault() {
    let edit = 240_000;
    let (rig, stamped, moved) = tempo_case(60.0, 600.0, -100.0, edit);
    assert_eq!(moved, 19_200);
    assert_eq!(rig.sender.counts(0).faults, 0, "no fault in the recovery");
    let wires: Vec<Wire> = stamped.iter().map(|(_, w)| *w).collect();
    let counted = receive(&wires);
    for (n, &(k, _)) in counted.iter().enumerate() {
        assert_eq!(k, n as i64, "every Clock once, in order");
    }
    let b = at(edit) as f64 - 100e6;
    let sends: Vec<(i64, f64)> = {
        let mut n = -1i64;
        let mut out = Vec::new();
        let mut running = false;
        for (t, w) in &stamped {
            match w.message {
                Message::Start => (running, n) = (true, -1),
                Message::Clock if running => {
                    n += 1;
                    out.push((n, *t as f64 - b));
                }
                _ => {}
            }
        }
        out
    };
    let send = |k: i64| sends.iter().find(|s| s.0 == k).unwrap().1 / 1e6;
    // Crossing 99 goes when the record is read (B - 10 ms presented 100 ms later: 90 ms after B's
    // wire time), then every 2.08 ms; the recovery ends on the grid (crossing 137: 4.17 ms apart).
    assert!((send(99) - 90.0).abs() < 0.01, "crossing 99 sent at once: {}", send(99));
    for k in 100..130 {
        let gap = send(k) - send(k - 1);
        assert!((gap - 2.0833).abs() < 0.01, "crossing {k} {gap} ms after the one before");
    }
    let last = sends.iter().map(|s| s.0).max().unwrap();
    let tail: Vec<f64> = (last - 10..last).map(|k| send(k + 1) - send(k)).collect();
    assert!(tail.iter().all(|g| (g - 4.1667).abs() < 0.01), "back on the 600 BPM grid: {tail:?}");
}
