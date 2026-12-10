//! The switch from idle clock to a start (ADR 0043 amendment 2026-12-09, item 9; amendment
//! 2026-12-09 (3), item 4): transit places no start on the idle grid, so every fresh start ends idle
//! before its preparation boundary and the receiver sees one switch interval of at least half a period
//! and at most max(lead, latency) plus one period (latency: output latency plus plug-in delay
//! compensation plus the output's Delay). These tests observe the Start record exactly one lead
//! ahead (latency at least one lead, the on-time case), so the interval is longer than a period, at
//! most one lead plus one period (for a Clock-only port a running period plus an idle period); with
//! latency below one lead every start is late and the interval is anywhere from half a period up
//! (the real-callback tests in `audio/applied_idle_start_tests.rs`); the first running Clock is the start's own crossing (q=0, or the
//! sixteenth's crossing). A start that lands exactly on an idle grid crossing behaves the same as one
//! off the grid (no recognition by arithmetic: amendment 2026-12-09 (3), ruling F). Also the
//! amendment's follow-up for a Pattern recovery while playing. The receivers are the record's
//! song-position and pattern-style models. Every record, time and outcome is injected (48 kHz,
//! 120 BPM: a period of 1000 frames; the stopped span at frame 0 presents it at `H0`, so grid crossing
//! `j` is device frame `1000 j`).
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

/// One clock period at 120 BPM, ns.
const PERIOD: f64 = 1e9 / 48.0;

/// The Clock deadlines of `wires` keep one period (within 2 ns) except for exactly one interval, the
/// one around the start sequence: longer than a period and at most `longest` (ns, within 2 ns), with
/// every start message inside it and the first running Clock at least the minimum preparation lead
/// (5 ms) after them. `period` is the clock period in ns.
fn assert_one_longer_interval(wires: &[Wire], period: f64, longest: f64, what: &str) {
    let ticks: Vec<u64> = wires.iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect();
    let starts: Vec<u64> = wires.iter().filter(|w| matches!(w.message, Message::Start | Message::Continue)).map(|w| w.deadline_ns).collect();
    let longer: Vec<usize> = (1..ticks.len()).filter(|&i| (ticks[i] - ticks[i - 1]) as f64 > period + 2.0).collect();
    assert_eq!(longer.len(), 1, "{what}: one longer interval: {ticks:?}");
    for i in 1..ticks.len() {
        let d = (ticks[i] - ticks[i - 1]) as f64;
        assert!(d >= period - 2.0, "{what}: no interval shorter than a period: {ticks:?}");
        if i == longer[0] {
            assert!(d <= longest + 2.0, "{what}: the longer interval {d} ns is at most {longest} ns");
        }
    }
    let (before, first) = (ticks[longer[0] - 1], ticks[longer[0]]);
    for start in starts {
        assert!(before <= start && start < first, "{what}: the start sequence inside the longer interval");
        assert!(first - start >= 5_000_000, "{what}: the first running Clock at least 5 ms after the start");
    }
}

/// After N idle ticks (N in 1, 37, 192) a start from song zero whose first crossing lands exactly on
/// grid crossing N+1: the idle Clocks up to crossing N-1, then Start one lead before crossing N+1
/// (where idle crossing N would have gone), then the first running Clock at crossing N+1 and one per
/// crossing after it: q=0 for that Clock whatever N (both receiver models), q=1/24 at the next, no
/// idle Clock after Start, one interval of two periods (the lead plus a period) at the switch.
#[test]
fn a_start_from_idle_on_a_grid_crossing_gives_one_longer_interval_and_q0_on_its_crossing() {
    for n in [1u64, 37, 192] {
        for song in [true, false] {
            let what = format!("after {n} idle ticks, song {song}");
            let mut rig = idle_rig(PortConfig { song_position: song, ..clocked() }, true);
            // Observed just before the idle tick at crossing N is due.
            let observed = at(1000 * n) - 1;
            let mut wires = rig.run_all(H0, observed);
            rig.feed(rec(1, AppliedKind::Start, 0, true, 1000 * (n + 1)), observed);
            wires.extend(rig.run_all(observed, at(1000 * (n + 3)) + 2));
            let mut expected: Vec<(Message, u64)> = (1..n).map(|j| (Message::Clock, at(1000 * j))).collect();
            expected.push((Message::Start, at(1000 * (n + 1)) - LEAD));
            expected.extend((n + 1..=n + 3).map(|j| (Message::Clock, at(1000 * j))));
            assert_close(&sent(&wires), &expected, &what);
            if n > 1 {
                assert_one_longer_interval(&wires, PERIOD, 2.0 * PERIOD, &what);
            }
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

/// Continue likewise: a start at sixteenth 5 whose crossing lands on a grid crossing sends Song
/// Position 5 and Continue one lead before it, after the idle Clock before that; the receiver
/// counts that crossing as sixteenth 5's; one longer interval at the switch.
#[test]
fn a_continue_from_idle_on_a_grid_crossing_gives_one_longer_interval_and_its_song_position() {
    let mut rig = idle_rig(clocked(), true);
    let observed = at(9_000) - 1;
    let mut wires = rig.run_all(H0, observed);
    rig.feed(rec(1, AppliedKind::Start, 5 * SIXTEENTH, true, 10_000), observed);
    wires.extend(rig.run_all(observed, at(12_000) + 2));
    let mut expected: Vec<(Message, u64)> = (1..=8).map(|j| (Message::Clock, at(1000 * j))).collect();
    expected.extend([(Message::SongPosition(5), at(10_000) - LEAD), (Message::Continue, at(10_000) - LEAD)]);
    expected.extend([10_000, 11_000, 12_000].map(|f| (Message::Clock, at(f))));
    assert_close(&sent(&wires), &expected, "Continue");
    assert_one_longer_interval(&wires, PERIOD, 2.0 * PERIOD, "Continue");
    let first = receive(&wires)[0];
    assert!(first.0 == 30 && first.1.abs_diff(at(10_000)) <= 1, "sixteenth 5 is clock 30: {first:?}");
}

/// A Clock-only port: idle ends one running period before the first running tick, so the switch has
/// one interval of a running period plus an idle period; ports with output delays of -5 and +5 ms
/// each send their Start one lead before their first running Clock, after their own idle Clock
/// before that, with one longer interval each.
#[test]
fn clock_only_and_delayed_ports_have_one_longer_interval_through_a_start() {
    let mut rig = idle_rig(clock_only(), false);
    let observed = at(4_000) - 1;
    let mut wires = rig.run_all(H0, observed);
    rig.feed(rec(1, AppliedKind::Start, 0, true, 5_000), observed);
    wires.extend(rig.run_all(observed, at(8_000) + 2));
    let expected: Vec<(Message, u64)> = [1, 2, 3, 5, 6, 7, 8].map(|j| (Message::Clock, at(1000 * j))).to_vec();
    assert_close(&sent(&wires), &expected, "Clock-only");
    assert_one_longer_interval(&wires, PERIOD, 2.0 * PERIOD, "Clock-only");

    for delay in [-5.0, 5.0] {
        let d = (delay * 1e6) as i64;
        let what = format!("delay {delay} ms");
        let mut rig = idle_rig(PortConfig { output_delay_ms: delay, ..clocked() }, true);
        let observed = at(4_000).saturating_add_signed(d) - 1;
        let mut wires = rig.run_all(H0, observed);
        rig.feed(rec(1, AppliedKind::Start, 0, true, 5_000), observed);
        wires.extend(rig.run_all(observed, at(8_000) + 10_000_000));
        let mut expected: Vec<(Message, u64)> = (1..=3).map(|j| (Message::Clock, at(1000 * j).saturating_add_signed(d))).collect();
        expected.push((Message::Start, (at(5_000) - LEAD).saturating_add_signed(d)));
        expected.extend((5..=8).map(|j| (Message::Clock, at(1000 * j).saturating_add_signed(d))));
        assert_close(&sent(&wires), &expected, &what);
        assert_one_longer_interval(&wires, PERIOD, 2.0 * PERIOD, &what);
    }
}

/// At 1000 BPM (a period of 2.5 ms, 120 frames) the 5 ms preparation lead takes two periods: Start
/// goes 5 ms before the start's crossing (grid crossing 7), idle ends before it, and the switch has
/// one interval of the lead plus a period (7.5 ms); no preparation gap is counted and every later
/// Clock is on the start's crossings: no burst.
#[test]
fn at_1000_bpm_the_switch_has_one_interval_of_the_lead_plus_a_period() {
    let mut rig = Rig::new(clocked());
    rig.map = Arc::new(TempoMap::new(1000.0, 4, 4).unwrap());
    rig.feed(anchor(), H0);
    rig.sender.set_idle_tempo(1000.0, H0);
    let observed = at(600) - 1;
    let mut wires = rig.run_all(H0, observed);
    // The start on grid crossing 7 (frame 840).
    rig.feed(rec(1, AppliedKind::Start, 0, true, 840), observed);
    wires.extend(rig.run_all(observed, at(1_320) + 2));
    let mut expected: Vec<(Message, u64)> = (1..=4).map(|j| (Message::Clock, at(120 * j))).collect();
    expected.push((Message::Start, at(840) - 5_000_000));
    expected.extend((7..=11).map(|j| (Message::Clock, at(120 * j))));
    assert_close(&sent(&wires), &expected, "1000 BPM");
    assert_one_longer_interval(&wires, 2_500_000.0, 7_500_000.0, "1000 BPM");
    assert_eq!(rig.sender.counts(0).gaps, 0, "no preparation gap");
}

/// A start off the grid (here half a period off it) follows the same rule: idle ends before Start,
/// the first running Clock is the start's own crossing, one longer interval (at most the lead plus a
/// period) at the switch.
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
    assert_one_longer_interval(&wires, PERIOD, 2.0 * PERIOD, "off the grid");
}

/// A Stop after a start on a grid crossing hands back to idle on the same grid: one Clock per
/// crossing from before the start to after the Stop, but for the idle crossing the switch leaves out
/// (the one longer interval).
#[test]
fn stop_after_a_start_on_a_grid_crossing_returns_to_the_same_grid() {
    let mut rig = idle_rig(clocked(), true);
    let observed = at(2_000) - 1;
    let mut wires = rig.run_all(H0, observed);
    rig.feed(rec(1, AppliedKind::Start, 0, true, 3_000), observed);
    wires.extend(rig.run_all(observed, at(7_000) - 1));
    rig.feed(rec(2, AppliedKind::Stop, 4_500, false, 7_500), at(7_000) - 1);
    wires.extend(rig.run_all(at(7_000) - 1, at(10_000) + 2));
    let ticks: Vec<(Message, u64)> = wires.iter().filter(|w| w.message == Message::Clock).map(|w| (w.message, w.deadline_ns)).collect();
    let expected: Vec<(Message, u64)> = [1, 3, 4, 5, 6, 7, 8, 9, 10].map(|j| (Message::Clock, at(1000 * j))).to_vec();
    assert_close(&ticks, &expected, "Stop to idle");
    assert_eq!(wires.iter().filter(|w| w.message != Message::Clock).map(|w| w.message).collect::<Vec<_>>(), [Message::Start, Message::Stop]);
}

/// A Pattern Resync while playing (ADR 0043 amendment 2026-12-09 (2), item 4, rule 1a, which
/// replaces installment 2b's interim rule of the first crossing at least 5 ms out): from the latest
/// record (a Basis about 90 ms old; the fault's Stop already sent), transit's running clock from the
/// first crossing at or after the request (no Clock already past), and Start one lead
/// before the first bar line playback reaches whose full lead fits after the present: bar 2 when the
/// Resync comes at frame 55 000; bar 3 when it comes too close to bar 2 for the lead (a passed bar
/// line counted as a preparation gap). The first Clock after the Start is that bar's crossing, on its
/// deadline, and the pattern receiver counts from it.
#[test]
fn pattern_resync_at_the_next_reachable_bar_line() {
    for (request, bar_frame) in [(at(55_000), 144_000), (at(144_000), 240_000)] {
        let what = format!("Resync at {request}");
        let pattern = PortConfig { song_position: false, ..clocked() };
        let mut rig = Rig::new(pattern);
        rig.feed(rec(0, AppliedKind::Start, 0, true, 48_000), H0);
        rig.run_all(H0, at(50_000));
        let mut basis = rec(1, AppliedKind::Basis, 2_502, true, 50_502);
        basis.compensation = 480;
        rig.feed(basis, at(50_000) + 1);
        rig.run_all(at(50_000) + 1, at(54_800));
        assert_eq!(rig.sender.status(0, at(54_800)), Status::Fault);
        let gaps = rig.sender.counts(0).gaps;
        assert_eq!(rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, request), ResyncOutcome::Recovered);
        assert_eq!(rig.sender.status(0, request), Status::WaitingForBar, "{what}");
        let bar = at(bar_frame) + 10_000_000;
        let wires = stamped(&mut rig, request, bar + 100_000_000);
        let transport: Vec<(u64, Message, u64)> =
            wires.iter().filter(|(_, w)| w.message != Message::Clock).map(|(t, w)| (*t, w.message, w.deadline_ns)).collect();
        // The fault's Stop already went: nothing but the Start, on its bar line.
        assert_eq!(transport, [(bar - LEAD, Message::Start, bar - LEAD)], "{what}");
        let ticks: Vec<(u64, u64)> = wires.iter().filter(|(_, w)| w.message == Message::Clock).map(|(t, w)| (*t, w.deadline_ns)).collect();
        assert!(ticks.iter().all(|(t, d)| t == d && *d >= request), "{what}: every Clock on its deadline, none already past: {ticks:?}");
        let start = wires.iter().position(|(_, w)| w.message == Message::Start).unwrap();
        let first = wires[start..].iter().find(|(_, w)| w.message == Message::Clock).unwrap();
        assert_eq!(first.1.deadline_ns, bar, "{what}: the first Clock after the Start is the bar's crossing");
        let skipped = u64::from(bar_frame == 240_000);
        assert_eq!(rig.sender.counts(0).gaps, gaps + 1 + skipped, "{what}: the running clock's skipped crossings, and the passed bar line");
        let counted = receive_pattern(&wires.iter().map(|(_, w)| *w).collect::<Vec<_>>());
        assert_eq!(counted.first(), Some(&(0, bar)), "{what}");
    }
}

/// Judging round 1 of the M1 code, finding 1 (ADR 0043 amendment 2026-12-10, point 1): a Pattern
/// Play mid-bar from idle clock. At 120 BPM the last idle Clock went at "0 ms" (grid crossing 4) and
/// the start position's crossing, the waiting clock's first, is 100 ms later (frame 8 800). Idle
/// Clocks go on while the Start and its run are queued, up to one running period before that
/// crossing (20.8, 41.7 and 62.5 ms), then the waiting clock from the 100 ms crossing, the Start one
/// lead before bar 2 and the bar's own crossing: never a 100 ms gap. Every interval is one period
/// but the switch from idle to running, which is 37.5 ms here (1.8 periods): at least half a period
/// and at most one running period plus one idle period, as for every fresh start (section 5).
#[test]
fn a_pattern_start_waiting_for_its_bar_line_keeps_the_idle_tail_until_its_first_running_crossing() {
    let mut rig = idle_rig(PortConfig { song_position: false, ..clocked() }, true);
    let observed = at(4_000) + 1;
    let mut wires = rig.run_all(H0, observed);
    // Bar 1 beat 3 (a crossing) presented at frame 8 800: bar 2 (96 000) at frame 56 800.
    rig.feed(rec(1, AppliedKind::Start, 48_000, true, 8_800), observed);
    wires.extend(rig.run_all(observed, at(58_800) + 2));
    let start = at(56_800) - LEAD;
    let mut expected: Vec<(Message, u64)> = (1..=7).map(|j| (Message::Clock, at(1000 * j))).collect();
    expected.extend((0..48).map(|k| (Message::Clock, at(8_800 + 1000 * k).min(start))));
    expected.push((Message::Start, start));
    expected.extend((0..3).map(|k| (Message::Clock, at(56_800 + 1000 * k))));
    assert_close(&sent(&wires), &expected, "idle tail through a waiting Pattern start");
    let ticks: Vec<u64> = wires.iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect();
    let odd: Vec<f64> = ticks.windows(2).map(|w| (w[1] - w[0]) as f64).filter(|d| (d - PERIOD).abs() > 2.0).collect();
    assert_eq!(odd.len(), 1, "one switch interval: {ticks:?}");
    assert!(odd[0] >= PERIOD / 2.0 && odd[0] <= 2.0 * PERIOD + 2.0, "the switch interval {} ns", odd[0]);
    assert!((odd[0] - 37_500_000.0).abs() <= 2.0, "62.5 ms to 100 ms: {} ns", odd[0]);
    assert_eq!(receive_pattern(&wires).first().map(|c| c.0), Some(0), "the device counts from the bar's crossing");
    assert!(receive_pattern(&wires)[0].1.abs_diff(at(56_800)) <= 1);
}
