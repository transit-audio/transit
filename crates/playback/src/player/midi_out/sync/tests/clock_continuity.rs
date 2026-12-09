//! Idle-to-Start continuity (ADR 0043 section 5, wire ordering: "From idle, choose a future crossing
//! on the existing grid with this preparation lead, send FA, then the next emitted F8 at that
//! crossing as q=0 ... Preserve already-sent idle ticks and cancel only superseded queued entries,
//! with one producer owning each boundary tick. No idle F8 may slip between FA and the designated
//! first running F8"; installment 2b), and the amendment's follow-up for a Pattern recovery while
//! playing. The start records are placed on the idle grid as the callback places a prepared local
//! start; the receivers are the record's song-position and pattern-style models. Every record, time
//! and outcome is injected (48 kHz, 120 BPM: a period of 1000 frames; the stopped span at frame 0
//! presents it at `H0`, so grid crossing `j` is device frame `1000 j`).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clock_only, clock_only_rig, clocked};
use super::clock_late::receive_pattern;
use super::clock_review::receive;
use super::*;

/// The stopped span that anchors the idle grid in device frames: frame 0 presented at `H0`.
fn anchor() -> AppliedEvent {
    record(0, AppliedKind::Span, 0, false, 0)
}

/// A record presenting `position` at output frame `frame` (any frame: its host time rounded up to a
/// nanosecond).
fn rec(publication: u64, kind: AppliedKind, position: i64, playing: bool, frame: u64) -> AppliedEvent {
    let mut e = record(publication, kind, position, playing, 0);
    e.output_frame = frame;
    e.host_ns = Some(at(frame));
    e
}

/// A rig for `config`, its idle grid anchored at `H0` (seeded there at 120 BPM).
fn idle_rig(config: PortConfig, transport: bool) -> Rig {
    let mut rig = if transport { Rig::new(config) } else { clock_only_rig(config) };
    rig.feed(anchor(), H0);
    rig.sender.set_idle_tempo(120.0, H0);
    rig.run_all(H0, H0);
    rig
}

/// `got` is `expected` message for message, each deadline within a nanosecond (a record's host time
/// is its frame's presentation rounded up to a nanosecond, and the newest record is the device clock
/// observation the grid is read through).
fn assert_close(got: &[(Message, u64)], expected: &[(Message, u64)], what: &str) {
    let messages = |w: &[(Message, u64)]| w.iter().map(|(m, _)| *m).collect::<Vec<_>>();
    assert_eq!(messages(got), messages(expected), "{what}: {got:?}");
    for (g, e) in got.iter().zip(expected) {
        assert!(g.1.abs_diff(e.1) <= 1, "{what}: {g:?} against {e:?}");
    }
}

/// Wires with the readout they were sent at.
fn stamped(rig: &mut Rig, from: u64, until: u64) -> Vec<(u64, Wire)> {
    super::clock_review::run_stamped(&mut rig.sender, from, until)
}

/// After N idle ticks (N in 0, 1, 37, 192) a start from song zero prepared on the grid at crossing
/// N+1: the idle Clock at crossing N, then Start right after it (at the origin for N = 0), then the
/// first running Clock at crossing N+1 exactly 1000 frames later and the next one 1000 frames after
/// that: the full preparation lead, q=0 for that Clock whatever N (both receiver models), q=1/24 at
/// the next, no idle Clock after Start, one Clock per crossing (every interval exactly one period).
#[test]
fn a_start_from_idle_takes_the_next_grid_crossing_as_q0_with_the_lead_after_the_last_idle_tick() {
    for n in [0u64, 1, 37, 192] {
        for song in [true, false] {
            let what = format!("after {n} idle ticks, song {song}");
            let mut rig = idle_rig(PortConfig { song_position: song, ..clocked() }, true);
            // Observed just before the idle tick at crossing N is due (before the origin for N = 0).
            let observed = if n == 0 { H0 - 1 } else { at(1000 * n) - 1 };
            let mut wires = if n == 0 { Vec::new() } else { rig.run_all(H0, observed) };
            rig.feed(rec(1, AppliedKind::Start, 0, true, 1000 * (n + 1)), observed);
            wires.extend(rig.run_all(observed, at(1000 * (n + 3)) + 2));
            let mut expected: Vec<(Message, u64)> = (1..=n).map(|j| (Message::Clock, at(1000 * j))).collect();
            expected.push((Message::Start, at(1000 * n)));
            expected.extend((n + 1..=n + 3).map(|j| (Message::Clock, at(1000 * j))));
            assert_close(&sent(&wires), &expected, &what);
            let start_at = wires.iter().position(|w| w.message == Message::Start).unwrap();
            assert!(wires[start_at + 1].deadline_ns - wires[start_at].deadline_ns >= LEAD - 2, "{what}: the full preparation lead");
            for counted in [receive(&wires), receive_pattern(&wires)] {
                assert_eq!(counted.first().map(|c| c.0), Some(0), "{what}: q=0 is the first running Clock");
                assert!(counted[0].1.abs_diff(at(1000 * (n + 1))) <= 1, "{what}: q=0 at crossing N+1");
                assert_eq!(counted.get(1).map(|c| c.0), Some(1), "{what}: q=1/24 the next crossing");
                assert!(counted[1].1.abs_diff(at(1000 * (n + 2))) <= 1, "{what}");
            }
            assert_eq!(rig.sender.counts(0).gaps, 0, "{what}");
        }
    }
}

/// Continue likewise: a start at sixteenth 5 prepared on the grid sends Song Position 5 and Continue
/// right after the idle Clock a lead before it; the receiver counts that crossing as sixteenth 5's.
#[test]
fn a_continue_from_idle_takes_the_next_grid_crossing_with_its_song_position() {
    let mut rig = idle_rig(clocked(), true);
    let observed = at(9_000) - 1;
    let mut wires = rig.run_all(H0, observed);
    rig.feed(rec(1, AppliedKind::Start, 5 * SIXTEENTH, true, 10_000), observed);
    wires.extend(rig.run_all(observed, at(12_000) + 2));
    let mut expected: Vec<(Message, u64)> = (1..=9).map(|j| (Message::Clock, at(1000 * j))).collect();
    expected.extend([(Message::SongPosition(5), at(9_000)), (Message::Continue, at(9_000))]);
    expected.extend([10_000, 11_000, 12_000].map(|f| (Message::Clock, at(f))));
    assert_close(&sent(&wires), &expected, "Continue");
    let first = receive(&wires)[0];
    assert!(first.0 == 30 && first.1.abs_diff(at(10_000)) <= 1, "sixteenth 5 is clock 30: {first:?}");
}

/// A Clock-only port: the first running tick is the grid crossing after the last idle one, with no
/// gap at all; ports with output delays of -5 and +5 ms each send their Start right after their own
/// idle tick, and every port keeps one Clock per crossing through the start.
#[test]
fn clock_only_and_delayed_ports_continue_the_grid_through_a_start() {
    let mut rig = idle_rig(clock_only(), false);
    let observed = at(4_000) - 1;
    let mut wires = rig.run_all(H0, observed);
    rig.feed(rec(1, AppliedKind::Start, 0, true, 5_000), observed);
    wires.extend(rig.run_all(observed, at(8_000) + 2));
    assert_close(&sent(&wires), &(1..=8).map(|j| (Message::Clock, at(1000 * j))).collect::<Vec<_>>(), "Clock-only: no gap");

    for delay in [-5.0, 5.0] {
        let d = (delay * 1e6) as i64;
        let mut rig = idle_rig(PortConfig { output_delay_ms: delay, ..clocked() }, true);
        let observed = at(4_000).saturating_add_signed(d) - 1;
        let mut wires = rig.run_all(H0, observed);
        rig.feed(rec(1, AppliedKind::Start, 0, true, 5_000), observed);
        wires.extend(rig.run_all(observed, at(8_000) + 10_000_000));
        let mut expected: Vec<(Message, u64)> = (1..=4).map(|j| (Message::Clock, at(1000 * j).saturating_add_signed(d))).collect();
        expected.push((Message::Start, at(4_000).saturating_add_signed(d)));
        expected.extend((5..=8).map(|j| (Message::Clock, at(1000 * j).saturating_add_signed(d))));
        assert_close(&sent(&wires), &expected, &format!("delay {delay} ms"));
    }
}

/// At 1000 BPM (a period of 2.5 ms, 120 frames) the 5 ms preparation lead takes two periods: the idle
/// slot between Start and the first running Clock is suppressed (one counted preparation gap), Start
/// goes right after the idle tick two crossings before, and every later Clock is on the same grid:
/// no phase reset, no burst.
#[test]
fn at_1000_bpm_the_preparation_gap_suppresses_one_slot_and_keeps_the_grid() {
    let mut rig = Rig::new(clocked());
    rig.map = Arc::new(TempoMap::new(1000.0, 4, 4).unwrap());
    rig.feed(anchor(), H0);
    rig.sender.set_idle_tempo(1000.0, H0);
    let observed = at(600) - 1;
    let mut wires = rig.run_all(H0, observed);
    // The start at grid crossing 7 (frame 840).
    rig.feed(rec(1, AppliedKind::Start, 0, true, 840), observed);
    wires.extend(rig.run_all(observed, at(1_320) + 2));
    let mut expected: Vec<(Message, u64)> = (1..=5).map(|j| (Message::Clock, at(120 * j))).collect();
    expected.push((Message::Start, at(600)));
    expected.extend((7..=11).map(|j| (Message::Clock, at(120 * j))));
    assert_close(&sent(&wires), &expected, "1000 BPM");
    assert_eq!(rig.sender.counts(0).gaps, 1, "the suppressed slot is a counted preparation gap");
}

/// A start the callback did not place on the grid (here half a period off it) keeps the behavior
/// without continuity: idle ends before Start, the first running Clock is the start's own crossing.
#[test]
fn a_start_off_the_grid_keeps_the_start_boundary_rule() {
    let mut rig = idle_rig(clocked(), true);
    let observed = at(4_000) - 1;
    let mut wires = rig.run_all(H0, observed);
    rig.feed(rec(1, AppliedKind::Start, 0, true, 5_502), observed);
    wires.extend(rig.run_all(observed, at(7_502) + 2));
    let mut expected: Vec<(Message, u64)> = (1..=4).map(|j| (Message::Clock, at(1000 * j))).collect();
    expected.push((Message::Start, at(5_502) - LEAD));
    expected.extend([5_502, 6_502, 7_502].map(|f| (Message::Clock, at(f))));
    assert_close(&sent(&wires), &expected, "off the grid");
}

/// A Stop after a start on the grid hands back to idle on the same grid: one Clock per crossing from
/// before the start to after the Stop.
#[test]
fn stop_after_a_start_on_the_grid_returns_to_the_same_grid() {
    let mut rig = idle_rig(clocked(), true);
    let observed = at(2_000) - 1;
    let mut wires = rig.run_all(H0, observed);
    rig.feed(rec(1, AppliedKind::Start, 0, true, 3_000), observed);
    wires.extend(rig.run_all(observed, at(7_000) - 1));
    rig.feed(rec(2, AppliedKind::Stop, 4_500, false, 7_500), at(7_000) - 1);
    wires.extend(rig.run_all(at(7_000) - 1, at(10_000) + 2));
    let ticks: Vec<(Message, u64)> = wires.iter().filter(|w| w.message == Message::Clock).map(|w| (w.message, w.deadline_ns)).collect();
    assert_close(&ticks, &(1..=10).map(|j| (Message::Clock, at(1000 * j))).collect::<Vec<_>>(), "Stop to idle");
    assert_eq!(wires.iter().filter(|w| w.message != Message::Clock).map(|w| w.message).collect::<Vec<_>>(), [Message::Start, Message::Stop]);
}

/// The amendment's follow-up: a Pattern Resync while playing, from a record about 90 ms old, starts
/// the pattern at the first crossing at least 5 ms after the request (a counted preparation gap),
/// never at a crossing already past: Start at once, its first Clock on its own deadline, nothing
/// late, no compressed tick.
#[test]
fn a_pattern_resync_while_playing_starts_at_the_first_crossing_five_ms_out() {
    let pattern = PortConfig { song_position: false, ..clocked() };
    let mut rig = Rig::new(pattern);
    rig.feed(rec(0, AppliedKind::Start, 0, true, 48_000), H0);
    rig.run_all(H0, at(50_000));
    let mut basis = rec(1, AppliedKind::Basis, 2_502, true, 50_502);
    basis.compensation = 480;
    rig.feed(basis, at(50_000) + 1);
    rig.run_all(at(50_000) + 1, at(54_800));
    assert_eq!(rig.sender.status(0, at(54_800)), Status::Fault);
    // The latest record is the Basis at frame 50 502: its crossings are frame 48 000 + 1000 k plus
    // 10 ms of compensation. The Resync comes at frame 55 000's host time (about 90 ms after it).
    let now = at(55_000);
    let gaps = rig.sender.counts(0).gaps;
    assert_eq!(rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, now), ResyncOutcome::Recovered);
    let wires = stamped(&mut rig, now, now + 100_000_000);
    let start = wires.iter().position(|(_, w)| w.message == Message::Start).unwrap();
    let ticks: Vec<(u64, u64)> = wires[start..].iter().filter(|(_, w)| w.message == Message::Clock).map(|(t, w)| (*t, w.deadline_ns)).collect();
    // The first crossing whose deadline is at least 5 ms after `now`: frame 55 000's, with its 10 ms
    // of compensation, at `now` + 10 ms; frame 54 000's was due 10.8 ms before `now`.
    assert_eq!(ticks[0].1, at(55_000) + 10_000_000, "{:?}", sent(&wires.iter().map(|(_, w)| *w).collect::<Vec<_>>()));
    assert!(ticks.iter().all(|(t, d)| t == d), "every Clock on its deadline: {ticks:?}");
    assert_eq!(rig.sender.counts(0).gaps, gaps + 1, "the skipped crossings are a counted preparation gap");
    assert_eq!(receive_pattern(&wires.iter().map(|(_, w)| *w).collect::<Vec<_>>()).first().map(|c| c.0), Some(0));
}
