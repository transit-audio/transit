//! Pattern mode where bar lines and clock crossings fall between samples (review r1 of installment
//! M1, B1): a bar-snapped cycle's ends are whole samples (rounded), its bar lines and crossings are
//! not, and a bar line or crossing within half a sample of a position counts as on it. Every
//! record, time and outcome is injected (the fixture of `tests.rs`, at the rates and tempos named
//! per case); the end-to-end cases run through the real callback in
//! `audio/applied_pattern_bar_tests.rs`.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;
use transit_time::{SampleRate, TICKS_PER_QUARTER};

/// A record reaches the sender this long before the frame it describes is presented.
const LATENCY: u64 = 10_000_000;

fn pattern(clock: bool) -> PortConfig {
    PortConfig { song_position: false, clock, ..song() }
}

/// The host time presenting output frame `frame` at `rate` frames per second from `H0`, rounded up.
fn host_at(rate: u32, frame: u64) -> u64 {
    H0 + (frame * 1_000_000_000).div_ceil(u64::from(rate))
}

/// A playing record at `rate` (session and device rate alike) presenting `position` at `frame`.
fn record_at(publication: u64, kind: AppliedKind, position: i64, frame: u64, rate: u32, cycle: Option<Range>) -> AppliedEvent {
    let mut e = record(publication, kind, position, true, 0);
    e.output_frame = frame;
    e.host_ns = Some(host_at(rate, frame));
    e.sample_rate = rate;
    e.device_rate = rate;
    e.looped = cycle;
    e
}

/// A tempo map at `bpm` in 4/4, and the whole-sample position of bar `bar`'s line at `rate`, as a
/// bar-snapped cycle range or a ruler click puts it (rounded to the nearest sample).
fn bar_sample(map: &TempoMap, rate: u32, bar: i64) -> i64 {
    map.tick_to_samples(map.bar_start_tick(bar), SampleRate::new(rate).unwrap())
}

fn map_at(bpm: f64) -> TempoMap {
    let mut map = TempoMap::default();
    map.set_tempo(0, bpm).unwrap();
    map
}

/// Play from a bar-snapped cycle's start (bars `first` to `last`) for `laps` laps, every record
/// observed one latency before its frame is presented: the wires sent, and each lap's first frame.
fn cycle_laps(config: PortConfig, rate: u32, bpm: f64, first: i64, last: i64, laps: u64) -> (Vec<Wire>, Vec<u64>) {
    let mut rig = Rig::new(config);
    let map = map_at(bpm);
    let (a, b) = (bar_sample(&map, rate, first), bar_sample(&map, rate, last));
    rig.map = Arc::new(map);
    let cycle = Range { start: a, end: b };
    let lap = u64::try_from(b - a).unwrap();
    let f0 = u64::from(rate);
    let (mut wires, mut now, mut frames) = (Vec::new(), H0, Vec::new());
    for n in 0..=laps {
        let frame = f0 + n * lap;
        frames.push(frame);
        let kind = if n == 0 { AppliedKind::Start } else { AppliedKind::Wrap };
        let arrival = host_at(rate, frame) - LATENCY;
        wires.extend(rig.run_all(now, arrival));
        now = now.max(arrival);
        rig.feed(record_at(n, kind, a, frame, rate, Some(cycle)), now);
    }
    wires.extend(rig.run_all(now, host_at(rate, f0 + (laps + 1) * lap) - LATENCY));
    (wires, frames)
}

/// A bar-snapped cycle at a tempo where a bar (or a clock period) is not a whole number of samples,
/// Play from its start: the device starts on the cycle's first bar line (its first Clock is that bar
/// line's crossing, presented at the cycle start's frame), and every lap, over many laps, gets
/// exactly 96 Clocks per bar of the cycle, the wrap's interval one period like every other within
/// the cycle's rounding (no Clock lost or doubled, nothing accumulated by rounding). 44.1 kHz at
/// 120 BPM has whole-sample bars but fractional crossings (918.75 samples a period): the same holds
/// there. The cases put the cycle's ends on both sides of their exact lines (130 BPM: bar 3 rounds
/// up, bars 4 and 7 down, bar 5 up).
#[test]
fn a_bar_snapped_cycle_with_fractional_bar_lines_starts_on_its_bar_line_and_gets_its_clocks_every_lap() {
    let cases = [
        (44_100, 130.0, 3, 4, 100),
        (48_000, 130.0, 3, 7, 30),
        (48_000, 130.0, 3, 5, 40),
        (48_000, 133.0, 2, 3, 60),
        (48_000, 140.0, 2, 4, 40),
        (44_100, 120.0, 3, 4, 60),
    ];
    for (rate, bpm, first, last, laps) in cases {
        let what = format!("{rate} Hz, {bpm} BPM, bars {first} to {last}");
        let (wires, frames) = cycle_laps(pattern(true), rate, bpm, first, last, laps);
        let transport: Vec<&Wire> = wires.iter().filter(|w| w.message != Message::Clock).collect();
        assert_eq!(transport.len(), 1, "{what}: one Start and nothing at any wrap: {transport:?}");
        assert_eq!(transport[0].message, Message::Start, "{what}");
        let start = wires.iter().position(|w| w.message == Message::Start).unwrap();
        let first_clock = wires[start..].iter().find(|w| w.message == Message::Clock).unwrap();
        assert!(first_clock.deadline_ns.abs_diff(host_at(rate, frames[0])) <= 1, "{what}: the first Clock on the cycle's bar line: {first_clock:?}");
        let clocks: Vec<u64> = wires[start..].iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect();
        let per_lap = 96 * usize::try_from(last - first).unwrap();
        for (n, pair) in frames.windows(2).enumerate() {
            let (from, to) = (host_at(rate, pair[0]) - 1_000, host_at(rate, pair[1]) - 1_000);
            let lap = clocks.iter().filter(|&&d| d >= from && d < to).count();
            assert_eq!(lap, per_lap, "{what}: Clocks in lap {n}");
        }
        // Every interval one period within a frame of rounding; the wrap's also within the cycle's
        // own rounding (its lap is b - a whole samples, not the exact B - A: under a sample).
        let period = 60e9 / (24.0 * bpm);
        let frame_ns = 1e9 / f64::from(rate);
        for pair in clocks.windows(2) {
            let gap = (pair[1] - pair[0]) as f64;
            assert!((gap - period).abs() <= 2.0 * frame_ns + 2.0, "{what}: an interval of {gap} ns, not one period ({period} ns)");
        }
    }
}

/// Point 7, exactly half a sample (judging round 2 of amendment 2026-12-10): at 44.1 kHz and 128 BPM
/// in 4/4 a bar is 82 687.5 samples, so bar 4's line is 248 062.5 exactly and a cycle snapped to it
/// starts at 248 063, half a sample after it. A bar line exactly half a sample before a position is
/// on it: the one-bar cycle (bars 4 to 5, whose end's bar line is the next lap's) starts the device on
/// bar 4's line and gets 96 Clocks every lap. Under the strict reading the lap would hold no bar line
/// and the device would never start.
#[test]
fn a_bar_line_exactly_half_a_sample_before_a_cycle_start_is_on_it() {
    let map = map_at(128.0);
    let event = record_at(0, AppliedKind::Start, 0, 0, 44_100, None);
    let prog = timing::Progression::new(&event, &map, 0).unwrap();
    assert_eq!(prog.bar_position(4), 248_062.5, "bar 4's line lies on a half sample");
    assert_eq!(bar_sample(&map, 44_100, 4), 248_063, "the cycle start, rounded half up");
    let (wires, frames) = cycle_laps(pattern(true), 44_100, 128.0, 4, 5, 20);
    let transport: Vec<&Wire> = wires.iter().filter(|w| w.message != Message::Clock).collect();
    assert_eq!(transport.len(), 1, "one Start and nothing at any wrap: {transport:?}");
    assert_eq!(transport[0].message, Message::Start);
    let start = wires.iter().position(|w| w.message == Message::Start).unwrap();
    let first_clock = wires[start..].iter().find(|w| w.message == Message::Clock).unwrap();
    assert!(first_clock.deadline_ns.abs_diff(host_at(44_100, frames[0])) <= 1, "the first Clock on bar 4's line: {first_clock:?}");
    let clocks: Vec<u64> = wires[start..].iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect();
    for (n, pair) in frames.windows(2).enumerate() {
        let (from, to) = (host_at(44_100, pair[0]) - 1_000, host_at(44_100, pair[1]) - 1_000);
        assert_eq!(clocks.iter().filter(|&&d| d >= from && d < to).count(), 96, "Clocks in lap {n}");
    }
}

/// Play from bar 3 at 130 BPM, 48 kHz, no cycle (sample 177 231, bar 3's line rounded up from
/// 177 230.77): the start position is on bar 3's line, so the device starts on bar 3 (the Start at
/// once, late, its first Clock bar 3's crossing), never a bar late on bar 4. Clock off: the same
/// transport bytes.
#[test]
fn a_start_on_a_rounded_bar_line_starts_on_that_bar_not_the_next() {
    let map = map_at(130.0);
    let from = bar_sample(&map, 48_000, 3);
    assert_eq!(from, 177_231);
    let mut bytes = Vec::new();
    for clock in [true, false] {
        let mut rig = Rig::new(pattern(clock));
        rig.map = Arc::new(map.clone());
        let now = host_at(48_000, 48_000) - LATENCY;
        rig.feed(record_at(0, AppliedKind::Start, from, 48_000, 48_000, None), now);
        let wires = rig.run_all(now, host_at(48_000, 48_000 + 96_000));
        let transport: Vec<(Message, u64, bool)> =
            wires.iter().filter(|w| w.message != Message::Clock).map(|w| (w.message, w.deadline_ns, w.late)).collect();
        assert_eq!(transport, [(Message::Start, now, true)], "clock {clock}: at once and late, on bar 3");
        if clock {
            let start = wires.iter().position(|w| w.message == Message::Start).unwrap();
            let first = wires[start..].iter().find(|w| w.message == Message::Clock).unwrap();
            assert_eq!(first.deadline_ns, host_at(48_000, 48_000), "the first Clock is bar 3's crossing");
        }
        bytes.push(transport);
    }
    assert_eq!(bytes[0], bytes[1]);
}

/// The bar-line search looks through at most 64 bars past the bar it starts from (review r1 of M1,
/// N4): bar 74 from bar 10 is found, bar 75 is not; and a position at the limits of the arithmetic
/// (an infinite one, where the old loop could not end) ends the search with none.
#[test]
fn the_bar_line_search_looks_through_at_most_64_bars() {
    let map = TempoMap::default();
    let event = record(0, AppliedKind::Start, 0, true, 48_000);
    let prog = timing::Progression::new(&event, &map, 0).unwrap();
    assert_eq!(prog.first_bar_from(10, prog.bar_position(74)), Some(74));
    assert_eq!(prog.first_bar_from(10, prog.bar_position(75)), None);
    assert_eq!(prog.first_bar_from(10, prog.bar_position(10) + 0.5), Some(10), "a line half a sample before the position is on it");
    assert_eq!(prog.first_bar_from(10, prog.bar_position(10) + 0.6), Some(11), "one further before it is not");
    assert_eq!(prog.first_bar_on_or_after(f64::INFINITY), None);
}

/// The clock-crossing and sixteenth searches correct their estimate by at most 64 steps each way
/// (review r2 of M1): an ordinary search ends where the position is, and one at the limits of the
/// arithmetic (an infinite position, where the old loops could not end) ends at the cap.
#[test]
fn the_crossing_and_sixteenth_searches_correct_their_estimate_by_at_most_64_steps() {
    assert_eq!(timing::first_not_before(10, |n| n < 3), 3);
    assert_eq!(timing::first_not_before(-5, |n| n < 3), 3);
    assert_eq!(timing::first_not_before(0, |_| true), 64, "always before: 64 steps up");
    assert_eq!(timing::first_not_before(0, |_| false), -64, "never before: 64 steps down");
    let map = TempoMap::default();
    let event = record(0, AppliedKind::Start, 0, true, 48_000);
    let prog = timing::Progression::new(&event, &map, 0).unwrap();
    assert_eq!(prog.first_crossing_at_or_after(1000.0), 1, "a clock period is 1000 samples");
    assert_eq!(prog.first_at_or_after(6000.5), 2, "a sixteenth is 6000 samples");
    let _ = prog.first_crossing_at_or_after(f64::INFINITY);
    let _ = prog.first_at_or_after(f64::INFINITY);
}

/// The sample a port waiting for its bar line publishes for the chip (`Sender::bar_target`) is
/// one the tempo map names as the bar the Start is sent on and that lies on or just after the
/// bar line (the line falls between samples at 130 BPM, so a floor would land before it), at 4/4
/// and across a meter change; and there is none in any state but waiting for a bar line.
#[test]
fn the_waiting_start_publishes_a_sample_inside_the_bar_it_is_sent_on() {
    let sr = SampleRate::HZ_48000;
    let mut map = map_at(130.0);
    // Bars 1 and 2 in 4/4, then 3/4 from bar 3.
    map.set_meter(8 * TICKS_PER_QUARTER, 3, 4).unwrap();
    let mut waits = 0;
    for from_bar in 1..=5 {
        let position = bar_sample(&map, 48_000, from_bar) + SIXTEENTH + 1;
        let mut rig = Rig::new(pattern(false));
        rig.map = Arc::new(map.clone());
        assert_eq!(rig.sender.bar_target(0, H0), None, "bar {from_bar}: nothing played yet");
        rig.feed(record(0, AppliedKind::Start, position, true, 48_000), H0);
        assert_eq!(rig.sender.status(0, H0), Status::WaitingForBar, "bar {from_bar}");
        let target = rig.sender.bar_target(0, H0).unwrap_or_else(|| panic!("bar {from_bar}: no target while waiting"));
        let line = map.tick_to_samples_f(map.bar_start_tick(from_bar + 1), sr);
        assert!(map.bar_beat_at(position, sr).bar == from_bar, "bar {from_bar}: the start is inside it");
        assert_eq!(map.bar_beat_at(target, sr).bar, from_bar + 1, "bar {from_bar}: the sample names the bar the Start is sent on");
        // The map rounds to a tick (23 samples here), so the name alone cannot tell a sample just
        // before the line from one just after it: the sample itself is held to the line.
        let t = target as f64;
        assert!(t >= line && t - line < 2.0, "bar {from_bar}: {target} is on or just after the line at {line}, never before it");
        waits += 1;
        // Once the Start is sent the port is running: no target.
        let start = rig.sender.scheduled()[0];
        assert_eq!(sent(&rig.run(H0, start.deadline_ns)), [(Message::Start, start.deadline_ns)]);
        assert_eq!(rig.sender.bar_target(0, start.deadline_ns), None, "bar {from_bar}: running");
    }
    assert_eq!(waits, 5);
}

/// No bar line to wait for, no target: a start on a bar line is only Starting, a Song Position
/// port waits for a sixteenth, a port nothing has played on is idle.
#[test]
fn no_bar_target_is_published_in_any_state_but_waiting_for_a_bar_line() {
    let mut rig = Rig::new(pattern(false));
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    assert_eq!(rig.sender.status(0, H0), Status::Starting);
    assert_eq!(rig.sender.bar_target(0, H0), None);
    let mut song_rig = Rig::new(song());
    song_rig.feed(record(0, AppliedKind::Start, SIXTEENTH + 1, true, 48_000), H0);
    assert_eq!(song_rig.sender.status(0, H0), Status::WaitingForSixteenth);
    assert_eq!(song_rig.sender.bar_target(0, H0), None);
    assert_eq!(rig.sender.bar_target(1, H0), None, "no such port");
}
