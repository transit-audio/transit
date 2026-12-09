//! Running MIDI clock across map revisions while transit plays (ADR 0043 section 5, "Deadline
//! changes and port faults"): ordinary tempo edits take the next-tick rule (the next tick keeps its
//! deadline and the new tempo's period applies from it), so a tempo nudge never faults; a lost
//! presentation mapping never stops the clock silently; records closer together than the record
//! lead each keep their own crossings. Every record, time and outcome is injected (the fixture of
//! `tests.rs`: 48 kHz, 120 BPM, one clock period is 1000 samples).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocked};
use super::clock_review::{receive, run_stamped};
use super::*;

/// How far ahead of its presentation a record is observed.
const LATENCY: u64 = 10_000_000;

/// The exact instant (ns) of output frame `frame` at 48 kHz from `H0`, unrounded.
fn instant(frame: f64) -> f64 {
    H0 as f64 + frame * 1e9 / 48_000.0
}

/// Play from song zero at frame 48000; 20 s in (frame 1 008 300, position 960 300, between crossing
/// 960 at position 960 000 and crossing 961), the session's only tempo event (at tick 0) is set to
/// `bpm`; the record is observed one latency ahead. Returns the wires with their send stamps.
fn tempo_edit(bpm: f64) -> (Rig, Vec<(u64, Wire)>, u64) {
    let mut rig = Rig::new(clocked());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let edit = 1_008_300u64;
    let observed = host(edit) - LATENCY;
    let mut stamped = run_stamped(&mut rig.sender, H0, observed);
    let mut map = TempoMap::default();
    map.set_tempo(0, bpm).unwrap();
    rig.map = Arc::new(map);
    rig.feed(record(1, AppliedKind::Basis, 960_300, true, edit), observed);
    let until = observed + 10_000_000_000;
    stamped.extend(run_stamped(&mut rig.sender, observed, until));
    (rig, stamped, until)
}

/// Review round 2, must-fix 4: a tempo edit of the session's only tempo event while playing (a 1
/// BPM and a 0.1 BPM nudge, a large slowdown and a large speed-up) moves transit's musical position
/// at the playhead, but takes the next-tick rule: nothing faults; the receiver counts every Clock in
/// order (its count goes on from where it was); the next crossing keeps its deadline (crossing 961,
/// frame 1 009 000), and from it the Clocks follow the new tempo, each within one device frame at
/// or after its exact instant.
#[test]
fn a_tempo_edit_while_playing_takes_the_next_tick_rule_and_never_faults() {
    for bpm in [121.0, 120.1, 60.0, 240.0] {
        let (rig, stamped, until) = tempo_edit(bpm);
        let what = format!("120 to {bpm} BPM");
        assert_eq!(rig.sender.counts(0).faults, 0, "{what}");
        assert_eq!(rig.sender.status(0, until), Status::Running, "{what}");
        let wires: Vec<Wire> = stamped.iter().map(|(_, w)| *w).collect();
        let counted = receive(&wires);
        for (n, &(k, _)) in counted.iter().enumerate() {
            assert_eq!(k, n as i64, "{what}: the receiver counts every Clock in order");
        }
        let next = counted
            .iter()
            .position(|&(_, d)| d == at(1_009_000))
            .unwrap_or_else(|| panic!("{what}: the next crossing keeps its deadline: {counted:?}"));
        assert_eq!(counted[next - 1].1, at(1_008_000), "{what}: the last tick before the edit");
        let samples = 48_000.0 * 60.0 / (24.0 * bpm);
        let after = &counted[next..];
        assert!(after.len() as f64 > 9.0 * 1e9 / (samples / 48.0 * 1e6) - 2.0, "{what}: {} ticks after the edit", after.len());
        for (j, &(_, deadline)) in after.iter().enumerate() {
            let exact = instant(1_009_000.0 + j as f64 * samples);
            let error = deadline as f64 - exact;
            assert!(
                (-1.0..1e9 / 48_000.0 + 1.0).contains(&error),
                "{what}: tick {j} after the edit at {deadline}, {error:.1} ns from its exact instant"
            );
        }
    }
}

/// A playing record with no presentation mapping (`host_ns` unknown) at `frame`.
fn unmapped(publication: u64, kind: AppliedKind, position: i64, frame: u64) -> AppliedEvent {
    let mut e = record(publication, kind, position, true, frame);
    e.host_ns = None;
    e
}

/// Review round 2, must-fix 2: the presentation mapping is lost for a moment while playing (a Basis
/// without host time, then a valid Basis 9000 frames later): the clock never stops; every crossing
/// goes in order at its own deadline (the lost stretch timed through the last valid mapping), and the
/// port keeps running.
#[test]
fn a_momentary_loss_of_the_presentation_mapping_never_stops_the_clock() {
    let mut rig = Rig::new(clocked());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let mut wires = rig.run_all(H0, host(60_000) - LATENCY);
    rig.feed(unmapped(1, AppliedKind::Basis, 12_000, 60_000), host(60_000) - LATENCY);
    wires.extend(rig.run_all(host(60_000) - LATENCY, host(69_000) - LATENCY));
    rig.feed(record(2, AppliedKind::Basis, 21_000, true, 69_000), host(69_000) - LATENCY);
    wires.extend(rig.run_all(host(69_000) - LATENCY, host(99_000)));
    let counted = receive(&wires);
    assert_eq!(counted.len(), 52, "every crossing from frame 48000 to 99000: {:?}", sent(&wires));
    for (n, &(k, deadline)) in counted.iter().enumerate() {
        assert_eq!(k, n as i64);
        assert_eq!(deadline, at(48_000 + 1_000 * k as u64), "clock {k} at its own crossing");
    }
    assert_eq!(rig.sender.counts(0).faults, 0);
    assert_eq!(rig.sender.status(0, host(99_000)), Status::Running);
}

/// Review round 2, must-fix 2: a lost mapping that stays lost is never silent: the clock goes on
/// through the last valid mapping only as far as a required running span may be missing (four span
/// intervals past the newest record), then the port faults visibly (its Stop, the fault status).
#[test]
fn a_presentation_mapping_that_stays_lost_faults_the_port_visibly() {
    let mut rig = Rig::new(clocked());
    let mut start = record(0, AppliedKind::Start, 0, true, 48_000);
    start.span_frames = 4_800;
    rig.feed(start, H0);
    let mut wires = rig.run_all(H0, host(50_001) - LATENCY);
    let mut lost = unmapped(1, AppliedKind::Basis, 2_001, 50_001);
    lost.span_frames = 4_800;
    rig.feed(lost, host(50_001) - LATENCY);
    wires.extend(rig.run_all(host(50_001) - LATENCY, host(120_000)));
    assert_eq!(rig.sender.status(0, host(120_000)), Status::Fault, "{:?}", sent(&wires));
    assert_eq!(wires.last().map(|w| w.message), Some(Message::Stop));
    // Crossings 0 to 21 (frames 48000 to 69000) lie within four intervals (plus one frame) of the
    // lost record's frame 50001.
    assert_eq!(receive(&wires).len(), 22, "{:?}", sent(&wires));
}

/// Two Basis records of the same tempo, 5000 frames apart, both observed before the run reaches the
/// first (output delay +200 ms): every crossing still goes in order at its own deadline; the
/// crossings between the two records are not dropped.
#[test]
fn records_closer_than_the_record_lead_each_keep_their_crossings() {
    let mut rig = Rig::new(PortConfig { output_delay_ms: 200.0, ..clocked() });
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let mut wires = rig.run_all(H0, host(99_999) - LATENCY);
    rig.map = Arc::new(TempoMap::default());
    rig.feed(record(1, AppliedKind::Basis, 52_002, true, 100_002), host(99_999) - LATENCY);
    wires.extend(rig.run_all(host(99_999) - LATENCY, host(105_000) - LATENCY));
    rig.map = Arc::new(TempoMap::default());
    rig.feed(record(2, AppliedKind::Basis, 57_000, true, 105_000), host(105_000) - LATENCY);
    wires.extend(rig.run_all(host(105_000) - LATENCY, host(120_000) + 200_000_000));
    let counted = receive(&wires);
    assert_eq!(counted.len(), 73, "{:?}", sent(&wires));
    for (n, &(k, deadline)) in counted.iter().enumerate() {
        assert_eq!(k, n as i64);
        assert_eq!(deadline, at(48_000 + 1_000 * k as u64) + 200_000_000, "clock {k} at its own crossing");
    }
    assert_eq!(rig.sender.counts(0).faults, 0);
}

/// Queuing continuations (a tempo edit, a record without a mapping, then one with it), each behind
/// the current run, and dispatching the ticks they time allocate nothing: the runs live in the
/// port's preallocated queue.
#[test]
fn continuations_and_their_ticks_allocate_nothing() {
    let mut rig = Rig::new(PortConfig { output_delay_ms: 200.0, ..clocked() });
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let mut faster = TempoMap::default();
    faster.set_tempo(0, 121.0).unwrap();
    let faster = Arc::new(faster);
    let records = [
        (record(1, AppliedKind::Basis, 12_000, true, 60_000), Arc::clone(&faster)),
        (unmapped(2, AppliedKind::Basis, 15_000, 63_000), Arc::clone(&faster)),
        (record(3, AppliedKind::Basis, 18_000, true, 66_000), faster),
    ];
    let Rig { sender, .. } = &mut rig;
    let mut n = 0usize;
    let mut send = |_: &Wire| {
        n += 1;
        Outcome::Sent
    };
    let ((), heap) = transit_rt::testing::measure(|| {
        let mut now = H0;
        for (e, map) in &records {
            let at = host(e.output_frame) - LATENCY;
            while let Some(due) = sender.next_deadline().filter(|&d| d <= at) {
                now = now.max(due);
                sender.dispatch(now, &mut send);
            }
            now = now.max(at);
            sender.observe(e, map, PlanGeneration::EMPTY, now);
        }
        while let Some(due) = sender.next_deadline().filter(|&d| d <= host(90_000)) {
            now = now.max(due);
            sender.dispatch(now, &mut send);
        }
    });
    assert!(heap.is_zero(), "{heap:?}");
    assert!(n > 30, "{n} sends");
    assert_eq!(sender.counts(0).faults, 0);
    assert!(sender.counts(0).ticks_approximate > 0, "the stretch without a mapping was timed through the last one");
}
