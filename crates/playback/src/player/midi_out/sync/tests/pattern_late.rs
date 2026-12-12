//! A Pattern start from stopped whose bar line is too close for the preparation lead (ADR 0043
//! amendment 2026-12-09 (2), item 4: "When the bar line is too close for the lead ... the Start goes
//! at once, in order and late, and its run catches up, so step 1 stays on that bar line"): the
//! bar line's own crossing is the device's step 1, so it is the first Clock AFTER the Start, never
//! a Clock of the running clock the device waited with, sent before it. Found by the app's record
//! sweep test, whose Record start landed on a block presented exactly when the output worker read
//! it. The fixture of `tests.rs` (48 kHz, 120 BPM, every record, time and outcome injected).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocked};
use super::clock_review::run_stamped;
use super::*;

/// Play from song zero (bar 1's line) presented at frame `frame`, the Start record read `read`
/// ns relative to that presentation; Pattern mode, Clock on, Idle clock off. The wires sent with
/// their send times, for half a second.
fn late_on_its_bar_line(frame: u64, read: i64) -> Vec<(u64, Wire)> {
    let mut rig = Rig::new(PortConfig { song_position: false, ..clocked() });
    let now = at(frame).saturating_add_signed(read);
    rig.feed(record(0, AppliedKind::Start, 0, true, frame), now);
    run_stamped(&mut rig.sender, now, now + 500_000_000)
}

/// Read anywhere from a whole lead before its bar line's presentation (on time) to one 512-frame
/// block after it (the device-free rig's latest read), the Start goes first and the first Clock
/// after it is the bar line's crossing (its deadline the bar line's presentation), at least the
/// minimum preparation lead after the Start; no Clock goes before the Start. Base failure: a read
/// at the bar line's presentation, or after it, sends the bar line's crossing BEFORE the Start (the
/// waiting clock's crossing within its slack of the Start's deadline), so the device counts the
/// next crossing as step 1, a tick late. Control: the fix reverted.
#[test]
fn a_pattern_start_too_close_to_its_bar_line_sends_start_before_the_bar_lines_first_clock() {
    let lead = LEAD as i64;
    for frame in [3_072u64, 2_559, 48_000] {
        for read in [-lead, -lead / 2, -1_000_000, -1, 0, 1, 1_000_000, 10_666_667, 30_000_000, 50_000_000] {
            let what = format!("bar line at frame {frame}, Start record read {:.3} ms from its presentation", read as f64 / 1e6);
            let wires = late_on_its_bar_line(frame, read);
            let start = wires.iter().position(|(_, w)| w.message == Message::Start).unwrap_or_else(|| panic!("{what}: a Start: {wires:?}"));
            assert!(wires[..start].iter().all(|(_, w)| w.message != Message::Clock), "{what}: no Clock before the Start: {:?}", &wires[..=start]);
            let (clock_sent, clock) = wires[start..].iter().find(|(_, w)| w.message == Message::Clock).unwrap();
            assert_eq!(clock.deadline_ns, at(frame), "{what}: the first Clock is the bar line's crossing");
            assert!(*clock_sent >= wires[start].0 + 5_000_000, "{what}: the first Clock a preparation lead after the Start");
            // Late by more than a period (30 and 50 ms): the run catches up from the bar line's
            // crossing, every one of its crossings after the Start, none skipped.
            let after: Vec<u64> = wires[start..].iter().filter(|(_, w)| w.message == Message::Clock).map(|(_, w)| w.deadline_ns).take(4).collect();
            assert_eq!(after, (0..4).map(|j| at(frame + 1_000 * j)).collect::<Vec<_>>(), "{what}: crossings k to k + 3 after the Start");
        }
    }
}

/// A fractional bar line (review r1, N1): at 130 BPM bar 3's line is sample 177 230.77, and a Play
/// from the whole sample 177 231 (half a sample or less after it: on it) starts on bar 3. Read at
/// the record's presentation, too late for the lead: the Start first, then bar 3's crossing (its
/// device frame the record's, rounded up), then the crossings after it. Base: holds (guard).
#[test]
fn a_pattern_start_late_on_a_fractional_bar_line_sends_start_before_its_first_clock() {
    let mut rig = Rig::new(PortConfig { song_position: false, ..clocked() });
    rig.map = Arc::new(TempoMap::new(130.0, 4, 4).unwrap());
    let frame = 48_000;
    rig.feed(record(0, AppliedKind::Start, 177_231, true, frame), at(frame));
    let wires = run_stamped(&mut rig.sender, at(frame), at(frame) + 500_000_000);
    let start = wires.iter().position(|(_, w)| w.message == Message::Start).unwrap();
    assert!(wires[..start].iter().all(|(_, w)| w.message != Message::Clock), "no Clock before the Start: {:?}", &wires[..=start]);
    // One crossing every 48 000 * 60 / (130 * 24) = 923.08 samples; crossing j after bar 3's lies
    // 923.08 j - 0.23 samples after the record's position, rounded up to a device frame.
    let after: Vec<u64> = wires[start..].iter().filter(|(_, w)| w.message == Message::Clock).map(|(_, w)| w.deadline_ns).take(3).collect();
    let crossing = |j: u64| at(frame + (j as f64 * 48_000.0 * 60.0 / (130.0 * 24.0) - (177_231.0 - 177_230.769_230_769)).ceil() as u64);
    assert_eq!(after, [crossing(0), crossing(1), crossing(2)], "bar 3's crossing first, then the next two");
}

/// What a waiting Pattern device received around its Start: the Clocks before it (send times and
/// deadlines), the Start's index, and the first Clocks after it (deadlines).
struct Waited {
    before: Vec<(u64, u64)>,
    after: Vec<u64>,
}

fn waited(wires: &[(u64, Wire)]) -> Waited {
    let start = wires.iter().position(|(_, w)| w.message == Message::Start).unwrap_or_else(|| panic!("a Start: {wires:?}"));
    let before = wires[..start].iter().filter(|(_, w)| w.message == Message::Clock).map(|(t, w)| (*t, w.deadline_ns)).collect();
    let after = wires[start..].iter().filter(|(_, w)| w.message == Message::Clock).map(|(_, w)| w.deadline_ns).take(3).collect();
    Waited { before, after }
}

/// Every interval of the waiting stream (send to send) is at most one period plus the slack a
/// crossing just after the Start's deadline is moved by (1 ms): no doubled interval.
fn assert_no_doubled_interval(before: &[(u64, u64)], period: f64, what: &str) {
    for w in before.windows(2) {
        let gap = (w[1].0 - w[0].0) as f64;
        assert!(gap <= period + 1_000_001.0, "{what}: a {:.3} ms interval in the waiting clock: {before:?}", gap / 1e6);
    }
}

/// Review r1, C1: a wrap while a Pattern Start waits. A loop of bars 1 to 5, Play in bar 4 halfway
/// (no bar line left in the lap: the device waits with running clock); at the wrap the Start is
/// planned for bar 1's line, the loop start, presented at the wrap's frame. The wrap record read
/// 0, 10, 30 ms, and a lead plus a period, before its frame, at 120 and 300 BPM. The old lap's
/// crossings are all sent, one period apart (its last at the Start's deadline, just before it), and
/// the first Clocks after the Start are bar 1's crossing and the two after it. Base failure
/// (9b83e22a): the waiting run of the old lap is cut at bar 1's position of the NEW lap, below
/// everything it still owes, so the crossings in the read-ahead window are dropped (a doubled
/// interval and a short count). Control: the cut taken in the new record's positions again.
#[test]
fn a_wrap_while_a_pattern_start_waits_keeps_the_old_laps_running_clock() {
    for bpm in [120.0, 300.0] {
        let period_frames = 48_000.0 * 60.0 / (bpm * 24.0);
        let period = period_frames / 48_000.0 * 1e9;
        let bar = (4.0 * 48_000.0 * 60.0 / bpm) as i64;
        let cycle = Range { start: 0, end: 4 * bar };
        let play = 3 * bar + bar / 2;
        let wrap = 48_000 + (bar / 2) as u64;
        for ahead in [0u64, 10_000_000, 30_000_000, (period * 2.0) as u64 + 1_000_000] {
            let what = format!("{bpm} BPM, the wrap record read {:.1} ms ahead", ahead as f64 / 1e6);
            let mut rig = Rig::new(PortConfig { song_position: false, ..clocked() });
            rig.map = Arc::new(TempoMap::new(bpm, 4, 4).unwrap());
            rig.feed(looped(record(0, AppliedKind::Start, play, true, 48_000), cycle), H0);
            let read = host(wrap) - ahead;
            let mut wires = run_stamped(&mut rig.sender, H0, read);
            rig.feed(looped(record(1, AppliedKind::Wrap, 0, true, wrap), cycle), read);
            wires.extend(run_stamped(&mut rig.sender, read, read + 500_000_000));
            assert_eq!(rig.sender.counts(0).faults, 0, "{what}: no fault");
            let w = waited(&wires);
            assert_eq!(w.before.len() as f64, (bar / 2) as f64 / period_frames, "{what}: every crossing of the old lap: {:?}", w.before);
            assert_no_doubled_interval(&w.before, period, &what);
            let crossing = |j: u64| at(wrap + (j as f64 * period_frames) as u64);
            assert_eq!(w.after, [crossing(0), crossing(1), crossing(2)], "{what}: bar 1's crossing first after the Start");
        }
    }
}

/// Review r1, C1, the backward variant: a playing locate back while a Pattern Start waits for a
/// bar line later in the lap. Play at bar 2 halfway (the Start waits for bar 3's line, a second
/// away at 120 BPM), then, a quarter second in, a ruler click back to bar 1 plus a quarter beat
/// (the Start replanned for bar 2's line). The locate record read 0, 10 and 30 ms ahead, at 120 and
/// 300 BPM. Every crossing before the locate and from it to bar 2's line is sent, at most a period apart,
/// and bar 2's crossing is the first Clock after the Start. Base failure (9b83e22a): the crossings
/// of the span before the locate in the read-ahead window are dropped. Control: as above.
#[test]
fn a_backward_locate_while_a_pattern_start_waits_keeps_the_played_spans_running_clock() {
    for bpm in [120.0, 300.0] {
        let period_frames = 48_000.0 * 60.0 / (bpm * 24.0);
        let period = period_frames / 48_000.0 * 1e9;
        let beat = (48_000.0 * 60.0 / bpm) as i64;
        let bar = 4 * beat;
        let play = bar + bar / 2;
        let locate = 12_000u64;
        let to = beat / 4;
        for ahead in [0u64, 10_000_000, 30_000_000] {
            let what = format!("{bpm} BPM, the locate record read {:.1} ms ahead", ahead as f64 / 1e6);
            let mut rig = Rig::new(PortConfig { song_position: false, ..clocked() });
            rig.map = Arc::new(TempoMap::new(bpm, 4, 4).unwrap());
            rig.feed(record(0, AppliedKind::Start, play, true, 48_000), H0);
            let read = host(48_000 + locate) - ahead;
            let mut wires = run_stamped(&mut rig.sender, H0, read);
            rig.feed(record(1, AppliedKind::Locate, to, true, 48_000 + locate), read);
            wires.extend(run_stamped(&mut rig.sender, read, read + 2_000_000_000));
            assert_eq!(rig.sender.counts(0).faults, 0, "{what}: no fault");
            let w = waited(&wires);
            // Read at its own frame's presentation, the record comes after the old span's crossing at
            // that frame went: one crossing more (the carried run's first then waits half a period).
            let count = locate as f64 / period_frames + (bar - to) as f64 / period_frames + f64::from(u8::from(ahead == 0));
            assert_eq!(w.before.len() as f64, count.ceil(), "{what}: every crossing before the Start: {:?}", w.before);
            assert_no_doubled_interval(&w.before, period, &what);
            let bar2 = 48_000 + locate + (bar - to) as u64;
            let crossing = |j: u64| at(bar2 + (j as f64 * period_frames) as u64);
            assert_eq!(w.after, [crossing(0), crossing(1), crossing(2)], "{what}: bar 2's crossing first after the Start");
        }
    }
}
