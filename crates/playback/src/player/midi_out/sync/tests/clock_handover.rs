//! Audio-device handovers of the idle clock (ADR 0043 section 5, "Audio-device handover": "At an
//! orderly close convert the exact next D crossing through the last valid fit into H ... At open keep
//! H until the new D-to-H fit is valid, then convert that same next crossing into the new D domain.
//! Preserve its host deadline, fractional phase and per-port delay (applied exactly once), within one
//! new domain unit of rounding; never reset the grid, duplicate a tick or catch up skipped ticks";
//! installment 2b). An audio device reopen replaces the output worker: the old sender hands each
//! port's carry to the new one with the port's lease ([`Sender::carry_out`], [`Sender::carry_in`]).
//! Every record, time and outcome is injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocked};
use super::*;

/// One clock period at 120 BPM, nanoseconds.
const P120: f64 = 1e9 / 48.0;

/// The old grid's crossing `j` in host time (a nominal 48 kHz device presenting frame 0 at `H0`):
/// exact, nanoseconds after `H0`.
fn exact(j: u64) -> f64 {
    j as f64 * P120
}

/// The old sender: idle clock on a 48 kHz device (frame 0 at `H0`), output delay `delay_ms`,
/// sending up to `until`; then its orderly end at `until` and the carry it leaves.
fn old_sender(delay_ms: f64, until: u64, retempo: Option<(u64, f64)>) -> (Vec<Wire>, Option<IdleCarry>) {
    let mut rig = Rig::new(PortConfig { output_delay_ms: delay_ms, ..clocked() });
    rig.feed(record(0, AppliedKind::Span, 0, false, 0), H0);
    rig.sender.set_idle_tempo(120.0, H0);
    let mut wires = Vec::new();
    match retempo {
        Some((when, bpm)) => {
            wires.extend(rig.run_all(H0, when));
            rig.sender.set_idle_tempo(bpm, when);
            wires.extend(rig.run_all(when, until));
        }
        None => wires.extend(rig.run_all(H0, until)),
    }
    // The carry is the same host instant whether it is taken from the device-frame grid or after
    // the grid was converted into host time.
    let before = rig.sender.carry_out(0, until);
    rig.sender.clock_retired(until);
    let carry = rig.sender.carry_out(0, until);
    assert_eq!(before, carry, "the carry is in host time either way");
    (wires, carry)
}

/// The new sender takes `carry` (from its first pass at `from`), runs in host time, then observes a
/// 44.1 kHz device presenting frame 0 at `device_at` with a stopped span at `observed`.
fn new_sender(delay_ms: f64, carry: IdleCarry, from: u64, observed: u64, device_at: u64, until: u64, bpm: f64) -> (Vec<Wire>, Rig) {
    let mut rig = Rig::new(PortConfig { output_delay_ms: delay_ms, ..clocked() });
    rig.sender.carry_in(0, carry);
    rig.sender.set_idle_tempo(bpm, from);
    let mut wires = rig.run_all(from, observed);
    let mut span = record(0, AppliedKind::Span, 0, false, 0);
    span.host_ns = Some(device_at);
    span.sample_rate = 44_100;
    span.device_rate = 44_100;
    rig.feed(span, observed);
    wires.extend(rig.run_all(observed, until));
    (wires, rig)
}

fn ticks(wires: &[Wire]) -> Vec<u64> {
    wires.iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect()
}

/// A reopen faster than a period, with a +5 ms port delay and a change of device rate (48 to 44.1
/// kHz): the old sender's next crossing goes once, from the new sender, at its host deadline (within
/// a nanosecond in host time, then within one 44.1 kHz frame once the new device's clock is
/// observed), with the delay applied once; the receiver sees one Clock per crossing, every interval a
/// period within one new device frame: no doubled, bunched or longer interval.
#[test]
fn a_fast_reopen_hands_the_next_crossing_over_once_through_host_time() {
    let d = 5_000_000u64;
    let close = at(10_500) + d;
    let (old, carry) = old_sender(5.0, close, None);
    let carry = carry.unwrap();
    assert_eq!(ticks(&old), (1..=10).map(|j| at(1000 * j) + d).collect::<Vec<_>>());
    // The new worker's first pass at frame 10 800's host time; the new device observed at 40 ms.
    let (new, rig) = new_sender(5.0, carry, at(10_800) + d, at(12_000), H0 + 7_777_777_777, at(40_000) + d, 120.0);
    let new = ticks(&new);
    assert_eq!(new[0], H0 + exact(11).ceil() as u64 + d, "crossing 11 once, at its host deadline, the delay once");
    for (n, &t) in new.iter().enumerate() {
        let truth = H0 as f64 + exact(11 + n as u64) + d as f64;
        assert!((t as f64 - truth).abs() <= 22_676.0, "crossing {}: {t} against {truth:.0}", 11 + n);
    }
    let all: Vec<u64> = ticks(&old).into_iter().chain(new.iter().copied()).collect();
    for pair in all.windows(2) {
        let interval = (pair[1] - pair[0]) as f64;
        assert!((interval - P120).abs() <= 22_676.0, "{interval} ns between {} and {}", pair[0], pair[1]);
    }
    assert_eq!(rig.sender.counts(0).faults, 0);
}

/// A reopen of two and a half periods: the crossings that passed while no worker held the port are
/// skipped, never caught up; the next tick is the old grid's crossing at or after the reopen, so the
/// receiver sees one longer interval (four periods here) and then the grid on its old phase.
#[test]
fn a_slow_reopen_skips_the_passed_crossings_and_keeps_the_phase() {
    let close = at(10_500);
    let (old, carry) = old_sender(0.0, close, None);
    let reopen = H0 + (exact(11) + 2.5 * P120) as u64;
    let (new, rig) = new_sender(0.0, carry.unwrap(), reopen, at(20_000), H0 + 3_141_592_653, at(30_000), 120.0);
    let new = ticks(&new);
    assert_eq!(*ticks(&old).last().unwrap(), at(10_000));
    assert_eq!(new[0], at(14_000), "crossing 14, the first at or after the reopen");
    assert_eq!(new[1], at(15_000));
    assert!(new.windows(2).all(|p| ((p[1] - p[0]) as f64 - P120).abs() <= 22_676.0));
    assert_eq!(rig.sender.counts(0).faults, 0);
}

/// A tempo change pending at the close (adopted between ticks 10 and 11: 60 BPM from crossing 11):
/// the new sender sends crossing 11 at its deadline and the new period from it.
#[test]
fn a_tempo_change_pending_at_the_close_latches_at_the_handed_over_crossing() {
    let (old, carry) = old_sender(0.0, at(10_500), Some((at(10_200), 60.0)));
    assert_eq!(*ticks(&old).last().unwrap(), at(10_000));
    let (new, _rig) = new_sender(0.0, carry.unwrap(), at(10_800), at(30_000), H0 + 1_000_000_000, at(30_000) - 1, 60.0);
    let new = ticks(&new);
    assert_eq!(new[..4], [at(11_000), at(13_000), at(15_000), at(17_000)]);
}

/// After a running tick (transit was playing at the reopen) the carry is that tick as the grid's
/// origin, as at a Stop; a port held after a reconnection stays held; a faulted port carries
/// nothing.
#[test]
fn the_carry_after_a_running_tick_a_held_port_and_a_faulted_one() {
    let mut rig = Rig::new(clocked());
    rig.sender.set_idle_tempo(120.0, H0);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    rig.run_all(H0, at(52_000));
    let carry = rig.sender.carry_out(0, at(52_000) + 1).unwrap();
    let mut next = Rig::new(clocked());
    next.sender.carry_in(0, carry);
    next.sender.set_idle_tempo(120.0, at(52_000) + 1);
    assert_eq!(ticks(&next.run_all(at(52_000) + 1, at(54_000)))[..2], [at(53_000), at(54_000)], "one period after the last running tick");

    let mut held = Rig::new(clocked());
    held.sender.hold_idle(0);
    held.sender.set_idle_tempo(120.0, H0);
    let carry = held.sender.carry_out(0, H0).unwrap();
    let mut next = Rig::new(clocked());
    next.sender.carry_in(0, carry);
    next.sender.set_idle_tempo(120.0, H0);
    assert!(next.run_all(H0, at(10_000)).is_empty(), "a reconnection hold survives the reopen");

    let mut faulted = Rig::new(clocked());
    faulted.sender.set_idle_tempo(120.0, H0);
    faulted.run_all(H0, at(2_000));
    faulted.watch.lose();
    faulted.run_all(at(2_000), at(3_000));
    assert_eq!(faulted.sender.status(0, at(3_000)), Status::Fault);
    assert!(faulted.sender.carry_out(0, at(3_000)).is_none(), "a faulted port carries nothing");
}

/// A new runtime bound by the same sender retires the old device's clock: the grid's next crossing
/// continues in host time (within a frame) until the new runtime's clock is observed, so the old
/// runtime's observation, no longer renewed, never expires under it (a full second of idle clock
/// after the bind, past four span intervals, without a fault).
#[test]
fn binding_a_new_runtime_converts_the_grid_into_host_time() {
    let mut rig = Rig::new(clocked());
    let mut span = record(0, AppliedKind::Span, 0, false, 0);
    span.span_frames = 4_800;
    rig.feed(span, H0);
    rig.sender.set_idle_tempo(120.0, H0);
    let mut wires = rig.run_all(H0, at(5_500));
    rig.sender.bind_at(2, LossWatch::detached(2), at(5_500));
    wires.extend(rig.run_all(at(5_500), at(60_000)));
    assert_eq!(ticks(&wires), (1..=60).map(|j| at(1000 * j)).collect::<Vec<_>>());
    assert_eq!(rig.sender.counts(0).faults, 0);
}
