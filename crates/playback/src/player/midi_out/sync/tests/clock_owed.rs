//! ADR 0066 section 6 (transport bytes are ordered behind owed clocks) on a Song Position port with
//! Clock on: once the clamp can move a crossing past the boundary where a jump's or a stop's Stop
//! is due, the Stop still waits for every crossing the ended run owes (the judge's case of the sync
//! modes installment M2: the last Clock at 0 ms, the next crossing's grid deadline 5.417 ms, clamped
//! to 10.417 ms, the record's boundary at 10 ms). The fixture of `tests.rs`: 48 kHz, every record,
//! time and outcome injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocked};
use super::clock_review::receive;
use super::*;
use transit_time::Range;

/// Crossing 9's output frame (position 9000, the last Clock sent before the record: "0 ms").
const LAST: u64 = 57_000;
/// The record's frame and boundary: 10 ms (480 frames) after crossing 9.
const BOUNDARY: u64 = 57_480;

/// 120 BPM with 600 BPM from tick 361 to tick 398 (ADR 0066 section 6, "where the clamp binds",
/// (b)): crossing 10 (tick 400) lies 260 samples (5.417 ms) after crossing 9 (tick 360), though
/// both endpoints are at 120 BPM (period 20.833 ms), so the clamp holds it at half that period
/// after crossing 9: 10.417 ms, past the record's 10 ms boundary.
fn burst() -> Arc<TempoMap> {
    let mut map = TempoMap::default();
    map.set_tempo(361, 600.0).unwrap();
    map.set_tempo(398, 120.0).unwrap();
    Arc::new(map)
}

/// Play from song zero (looped over `cycle`, if any) under the burst map until crossing 9 went at
/// its deadline, then feed `ending` (at frame [`BOUNDARY`]) just after, and run on half a second.
/// Every wire in order.
fn ended_by(ending: AppliedEvent, cycle: Option<Range>) -> Vec<Wire> {
    let mut rig = Rig::new(clocked());
    rig.map = burst();
    let mut start = record(0, AppliedKind::Start, 0, true, 48_000);
    start.looped = cycle;
    rig.feed(start, H0);
    let mut wires = rig.run_all(H0, host(LAST));
    assert_eq!(wires.last().map(|w| (w.message, w.deadline_ns)), Some((Message::Clock, host(LAST))), "crossing 9 sent at its deadline");
    rig.feed(ending, host(LAST) + 1);
    wires.extend(rig.run_all(host(LAST) + 1, host(BOUNDARY) + 500_000_000));
    assert_eq!(rig.sender.counts(0).faults, 0, "no fault: the clamp holds the short interval");
    wires
}

/// The Stop is due at the record's boundary, but the owed crossing 10 (clamped to 10.417 ms) goes
/// first: the receiver counts crossings 0 to 10 before the Stop, and nothing between the Stop and
/// the next Start or Continue.
fn assert_clock_before_stop(wires: &[Wire], what: &str) {
    let stop = wires.iter().position(|w| w.message == Message::Stop).unwrap_or_else(|| panic!("{what}: a Stop: {:?}", sent(wires)));
    assert_eq!(wires[stop].deadline_ns, host(BOUNDARY), "{what}: the Stop is due at the boundary");
    let owed = wires[stop - 1];
    assert_eq!(owed.message, Message::Clock, "{what}: the owed Clock right before the Stop: {:?}", sent(wires));
    // Half of 20 833 333.3 ns after crossing 9, rounded up.
    assert_eq!(owed.deadline_ns, at(LAST) + 10_416_667, "{what}: crossing 10 at its clamped deadline");
    assert_eq!(receive(&wires[..stop]).len(), 11, "{what}: crossings 0 to 10 counted before the Stop");
    let resume = wires[stop..].iter().position(|w| matches!(w.message, Message::Start | Message::Continue)).map(|i| i + stop);
    if let Some(resume) = resume {
        assert!(
            wires[stop..resume].iter().all(|w| w.message != Message::Clock),
            "{what}: no Clock between the Stop and the restart: {:?}",
            sent(wires)
        );
    }
}

/// The judge's case on a playing locate, and the stop and wrap variants: a transport byte never
/// goes before a Clock the old run still owes, whatever that byte's deadline.
#[test]
fn the_stop_never_precedes_a_clamped_clock_the_old_run_still_owes() {
    let locate = record(1, AppliedKind::Locate, 20 * SIXTEENTH, true, BOUNDARY);
    assert_clock_before_stop(&ended_by(locate, None), "a locate");

    let stop = record(1, AppliedKind::Stop, 9_480, false, BOUNDARY);
    let wires = ended_by(stop, None);
    assert_clock_before_stop(&wires, "a stop");
    assert_eq!(wires.iter().filter(|w| w.message == Message::Stop).count(), 1);

    // A cycle whose end is the boundary: the wrap's Stop waits for crossing 10 of the old lap.
    let cycle = Range::new(0, 9_480);
    let wrap = looped(record(1, AppliedKind::Wrap, 0, true, BOUNDARY), cycle);
    assert_clock_before_stop(&ended_by(wrap, Some(cycle)), "a wrap");
}
