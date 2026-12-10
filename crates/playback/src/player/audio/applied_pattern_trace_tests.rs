//! Pattern mode on the wire, end to end (ADR 0043 amendment 2026-12-09 (2), item 4; installment M1):
//! the real callback publishes the records of Play, Stop, locates, cycle wraps and tempo edits, the
//! real transport sender schedules and dispatches them (the loop trace harness), and the
//! song-position-style and pattern-style receiver models say what a device plays. A start away from
//! the top waits for the first bar line playback reaches (with transit's running clock meanwhile); a
//! wrap or a playing locate sends nothing and the clock runs on; a Stop before the Start sends
//! nothing. 48 kHz, 120 BPM in 4/4 unless a test says otherwise: a sixteenth is 6000 samples (125
//! ms), a clock period 1000 samples (20.833 ms), a bar 96 000 samples. Nothing opens a device.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::loop_trace_tests::{Action, BAR, BAR_34, LATENCY, PULSE, Sent, Trace, in_step, receive, run, run_session, transport};
use super::*;
use crate::player::midi_out::sync::{Message, PortConfig};
use transit_model::Session;
use transit_time::{Range, TICKS_PER_QUARTER};

/// The preparation lead at 120 BPM (one clock period, rounded up).
const LEAD: u64 = 20_833_334;

/// A Pattern port (Transport on, Song Position on locate off).
fn pattern(clock: bool, delay_ms: f64) -> PortConfig {
    PortConfig { transport: true, song_position: false, clock, idle_clock: true, output_delay_ms: delay_ms }
}

/// Nanoseconds of `samples` session samples at 48 kHz and speed 1, rounded up as the fixture's
/// presentation line rounds (within a nanosecond of any two presentation times that far apart).
fn ns(samples: i64) -> u64 {
    (u64::try_from(samples).unwrap() * 62_500).div_ceil(3)
}

fn near(a: u64, b: u64) -> bool {
    a.abs_diff(b) <= 2
}

/// The transport messages of a trace, without their times.
fn messages(trace: &Trace) -> Vec<Message> {
    transport(trace).into_iter().map(|(_, m)| m).collect()
}

/// The transport messages with their deadlines and lateness (the bytes a Clock-off port must share).
fn transport_bytes(trace: &Trace) -> Vec<(Message, u64, bool)> {
    trace.sent.iter().filter(|s| s.message != Message::Clock).map(|s| (s.message, s.deadline, s.late)).collect()
}

/// The Clock-off variant of a behavior test (ADR 0043 amendment 2026-12-09 (2), item 9): `script`
/// run with Clock off sends the same transport bytes as `trace` (messages, deadlines, lateness) and
/// no Clock.
fn assert_clock_off_same(trace: &Trace, delay_ms: f64, script: &[(u64, Action)], frames: u64, what: &str) {
    let plain = run(pattern(false, delay_ms), script, frames);
    assert_eq!(transport_bytes(&plain), transport_bytes(trace), "{what}: Clock off, the same transport bytes");
    assert!(plain.sent.iter().all(|s| s.message != Message::Clock), "{what}: Clock off, no Clock");
}

/// The Clocks sent at or after `t`.
fn clocks_from(trace: &Trace, t: u64) -> Vec<Sent> {
    trace.sent.iter().filter(|s| s.message == Message::Clock && s.at >= t).copied().collect()
}

/// The records of `kind`, in order: (presentation host time, position).
fn records(trace: &Trace, kind: AppliedKind) -> Vec<(u64, f64)> {
    trace.records.iter().filter(|r| r.3 == kind).map(|r| (r.0, r.1)).collect()
}

/// The first Clock sent after the `n`-th Start (in send order).
fn first_clock_after_start(trace: &Trace, n: usize) -> Sent {
    let start = trace.sent.iter().enumerate().filter(|(_, s)| s.message == Message::Start).nth(n).unwrap().0;
    *trace.sent[start..].iter().find(|s| s.message == Message::Clock).unwrap()
}

/// Every interval between consecutive sends of `clocks`.
fn intervals(clocks: &[Sent]) -> Vec<u64> {
    clocks.windows(2).map(|w| w[1].at - w[0].at).collect()
}

/// Both receiver models play step `k` (sixteenth `k` counted from their Start) at `first + k`
/// sixteenths, for the first `steps` steps after `first`.
fn assert_steps_on_the_grid(trace: &Trace, first: u64, steps: usize, what: &str) {
    for pattern_model in [false, true] {
        let (played, _) = receive(&trace.sent, pattern_model);
        assert!(played.len() >= steps, "{what}: {} steps", played.len());
        for (k, step) in played.iter().take(steps).enumerate() {
            assert_eq!(step.sixteenth, k as i64, "{what}: receiver (pattern {pattern_model}) step {k}");
            assert!(
                near(step.at, first + k as u64 * 125_000_000),
                "{what}: receiver (pattern {pattern_model}) step {k} at {} not {}",
                step.at,
                first + k as u64 * 125_000_000
            );
        }
    }
}

/// Play from bar 2 beat 2 with 3/4 from bar 2 (the meter in force between the start and the bar
/// line): Start one lead before bar 3 (sample 168 000, where 4/4 would have put 192 000), on time;
/// meanwhile transit's running clock from the start position's crossing, every crossing, with the
/// Start between the bar's previous crossing and its own; the first Clock after the Start is the
/// bar's; both receivers play step 1 on that bar line and on transit's grid after it. With Clock off,
/// the same transport bytes and no Clock at all.
#[test]
fn pattern_start_mid_bar_waits_for_the_next_bar_line() {
    let mut session = Session::default();
    session.tempo.set_meter(4 * TICKS_PER_QUARTER, 3, 4).unwrap();
    let play = [(0, Action::Play { from: 120_000, looped: None })];
    let trace = run_session(session.clone(), pattern(true, 0.0), &play, 3 * 48_000);
    let plain = run_session(session, pattern(false, 0.0), &play, 3 * 48_000);
    let bar = trace.origin_ns + ns(48_000);
    assert_eq!(messages(&trace), [Message::Start]);
    let start = trace.sent.iter().find(|s| s.message == Message::Start).unwrap();
    assert!(start.at == start.deadline && near(start.deadline, bar - LEAD), "on time, one lead before bar 3: {start:?} vs {}", bar - LEAD);
    let running = clocks_from(&trace, trace.origin_ns - 1);
    assert!(near(running[0].deadline, trace.origin_ns), "the running clock from the start position's crossing: {:?}", running[0]);
    for (j, c) in running.iter().take(60).enumerate() {
        assert!(near(c.at, trace.origin_ns + (j as f64 * PULSE).round() as u64) && c.at == c.deadline, "crossing {j}: {c:?}");
    }
    let index = |t: u64| trace.sent.iter().position(|s| s.message == Message::Clock && near(s.deadline, t)).unwrap();
    let at = trace.sent.iter().position(|s| s.message == Message::Start).unwrap();
    assert!(index(bar - LEAD + 1) < at && at < index(bar), "the Start between the bar's previous crossing and its own");
    assert_steps_on_the_grid(&trace, bar, 16, "mid-bar start");
    assert_eq!(transport_bytes(&plain), transport_bytes(&trace), "Clock off: the same transport bytes");
    assert!(plain.sent.iter().all(|s| s.message != Message::Clock), "Clock off: no Clock");
}

/// Play from the top: Start at once (its lead does not fit after the record is observed one latency
/// ahead: late, in order), the first Clock at crossing 0, both receivers in step from it. Clock off:
/// the same bytes.
#[test]
fn pattern_start_at_the_top_is_immediate() {
    let play = [(0, Action::Play { from: 0, looped: None })];
    let trace = run(pattern(true, 0.0), &play, 2 * 48_000);
    let plain = run(pattern(false, 0.0), &play, 2 * 48_000);
    assert_eq!(messages(&trace), [Message::Start]);
    let start = trace.sent.iter().find(|s| s.message == Message::Start).unwrap();
    assert_eq!(start.at, trace.origin_ns - LATENCY, "sent as the record is observed: {start:?}");
    let first = clocks_from(&trace, start.at)[0];
    assert_eq!((first.at, first.deadline), (trace.origin_ns, trace.origin_ns), "the first Clock is crossing 0");
    assert_steps_on_the_grid(&trace, trace.origin_ns, 16, "top");
    assert_eq!(transport_bytes(&plain), transport_bytes(&trace));
}

/// Play from the top, Stop in bar 1, then Play again away from the top (bar 2 beat 2.5 with 3/4 from
/// bar 2): the resume sends Start, never Continue, one lead before bar 3 (sample 168 000); Stop goes
/// to the started device at its boundary. The receivers play step 1 of the resumed run on bar 3.
#[test]
fn pattern_resume_sends_start_never_continue() {
    let mut session = Session::default();
    session.tempo.set_meter(4 * TICKS_PER_QUARTER, 3, 4).unwrap();
    let script = [(0, Action::Play { from: 0, looped: None }), (60_000, Action::Stop), (96_000, Action::Play { from: 132_000, looped: None })];
    for clock in [true, false] {
        let trace = run_session(session.clone(), pattern(clock, 0.0), &script, 4 * 48_000);
        assert_eq!(messages(&trace), [Message::Start, Message::Stop, Message::Start], "clock {clock}");
        let resume = records(&trace, AppliedKind::Start)[1];
        assert_eq!(resume.1, 132_000.0);
        let bar = resume.0 + ns(36_000);
        let starts: Vec<&Sent> = trace.sent.iter().filter(|s| s.message == Message::Start).collect();
        assert!(near(starts[1].deadline, bar - LEAD) && starts[1].at == starts[1].deadline, "clock {clock}: {:?}", starts[1]);
        if clock {
            let after = first_clock_after_start(&trace, 1);
            assert!(near(after.deadline, bar) && near(after.at, bar), "the resumed run's first Clock on bar 3: {after:?}");
            let (played, _) = receive(&trace.sent, true);
            let resumed: Vec<_> = played.iter().filter(|s| s.at >= bar - 1).take(8).collect();
            for (k, step) in resumed.iter().enumerate() {
                assert_eq!(step.sixteenth, k as i64);
                assert!(near(step.at, bar + k as u64 * 125_000_000));
            }
        }
    }
}

/// A cycle with no bar line in it (bar 1 beats 2 to 4): the device is never started (no transport
/// byte, three laps), and with Clock on it gets transit's running clock throughout, every crossing,
/// 48 per lap, continuous across each wrap. With Clock off nothing goes out at all.
#[test]
fn pattern_cycle_without_a_bar_line_never_starts_and_sends_clock() {
    let cycle = Range { start: 24_000, end: 72_000 };
    let play = [(0, Action::Play { from: 24_000, looped: Some(cycle) })];
    let trace = run(pattern(true, 0.0), &play, 3 * 48_000);
    assert!(messages(&trace).is_empty(), "{:?}", transport(&trace));
    let running = clocks_from(&trace, trace.origin_ns - 1);
    assert!(running.len() >= 3 * 48 - 2, "{} running Clocks", running.len());
    for gap in intervals(&running) {
        assert!((gap as f64 - PULSE).abs() <= 2.0, "one period apart through every wrap: {gap}");
    }
    let plain = run(pattern(false, 0.0), &play, 3 * 48_000);
    assert!(plain.sent.is_empty(), "Clock off: nothing: {:?}", plain.sent);
}

/// The Start waits and the cycle wraps first. (a) A three-beat cycle starting on bar 34, Play on its
/// third beat: no bar line before the cycle's end; the wrap lands on bar 34, so the Start goes at
/// once (a replanned start is an initial start: late, in order) and its first Clock is the wrap's
/// crossing, on that bar line. (b) A cycle from bar 33 beat 3 to bar 34 beat 2, Play inside it after
/// bar 34: the wrap goes to a cycle start before the bar line, and the Start goes one lead before bar
/// 34 in the next lap, on time. Either way one Start, the running clock continuous across the wrap,
/// and the receivers in step from that bar line. Clock off: the same transport bytes.
#[test]
fn pattern_start_waiting_then_wrap_to_a_bar_line_starts_there() {
    let cases = [
        ("wrap onto the bar line", Range { start: BAR_34, end: BAR_34 + 3 * 24_000 }, BAR_34 + 2 * 24_000, true),
        ("wrap to a cycle start before the bar line", Range { start: BAR_34 - 24_000, end: BAR_34 + 24_000 }, BAR_34 + 12_000, false),
    ];
    for (what, cycle, from, late) in cases {
        let script = [(0, Action::Play { from, looped: Some(cycle) })];
        let trace = run(pattern(true, 0.0), &script, 3 * 48_000);
        assert_eq!(messages(&trace), [Message::Start], "{what}");
        let wrap = records(&trace, AppliedKind::Wrap)[0];
        let bar = wrap.0 + ns(BAR_34 - cycle.start);
        let start = trace.sent.iter().find(|s| s.message == Message::Start).unwrap();
        if late {
            assert_eq!(start.at, wrap.0 - LATENCY, "{what}: at once as the wrap is observed: {start:?}");
            assert!(start.late, "{what}: reported late");
        } else {
            assert!(start.at == start.deadline && near(start.deadline, bar - LEAD), "{what}: {start:?}");
        }
        let first = first_clock_after_start(&trace, 0);
        assert!(near(first.deadline, bar) && near(first.at, bar), "{what}: the first Clock on the bar line: {first:?}");
        let running = clocks_from(&trace, trace.origin_ns - 1);
        for gap in intervals(&running) {
            assert!((gap as f64 - PULSE).abs() <= 2.0, "{what}: the clock runs on through the wrap: {gap}");
        }
        assert_steps_on_the_grid(&trace, bar, 12, what);
        assert_clock_off_same(&trace, 0.0, &script, 3 * 48_000, what);
    }
}

/// A playing locate while the Start waits replans it from the located position: the Start goes one
/// lead before the first bar line after the target (bar 42), never at bar 35, and nothing else; the
/// running clock continues across the locate, never closer than half a period. Clock off: the same
/// transport bytes.
#[test]
fn pattern_locate_while_waiting_replans() {
    let target = 40 * BAR + 30_000;
    let script = [(0, Action::Play { from: BAR_34 + 12_000, looped: None }), (24_000, Action::Locate(target))];
    let trace = run(pattern(true, 0.0), &script, 4 * 48_000);
    assert_eq!(messages(&trace), [Message::Start]);
    let locate = records(&trace, AppliedKind::Locate)[0];
    assert_eq!(locate.1, target as f64);
    let bar = locate.0 + ns(41 * BAR - target);
    let start = trace.sent.iter().find(|s| s.message == Message::Start).unwrap();
    assert!(start.at == start.deadline && near(start.deadline, bar - LEAD), "{start:?} vs {}", bar - LEAD);
    let running = clocks_from(&trace, trace.origin_ns - 1);
    assert!(intervals(&running).iter().all(|&gap| gap as f64 >= PULSE / 2.0 - 1.0 && (gap as f64) < 2.0 * PULSE), "{:?}", intervals(&running));
    assert_steps_on_the_grid(&trace, bar, 12, "after the locate");
    assert_clock_off_same(&trace, 0.0, &script, 4 * 48_000, "locate while waiting");
}

/// Stop while the Start waits: the Start is canceled and no Stop goes to the device, which was never
/// started; with Clock on the running clock ends and idle clock follows. Clock off: nothing at all.
#[test]
fn pattern_stop_while_waiting_sends_nothing() {
    let script = [(0, Action::Play { from: BAR_34 + 12_000, looped: None }), (24_000, Action::Stop)];
    let trace = run(pattern(true, 0.0), &script, 3 * 48_000);
    assert!(messages(&trace).is_empty(), "{:?}", transport(&trace));
    let stop = records(&trace, AppliedKind::Stop)[0];
    assert!(clocks_from(&trace, stop.0 + 500_000_000).len() > 40, "idle clock after the Stop");
    let plain = run(pattern(false, 0.0), &script, 3 * 48_000);
    assert!(plain.sent.is_empty(), "Clock off: nothing: {:?}", plain.sent);
}

/// Play on bar 34 itself, and 1200 samples (25 ms, with a clock crossing between) before it, with
/// Delay -20 ms: the bar line is too close for the lead, so the Start goes at once, in order and
/// late, and the device starts on bar 34, neither at the crossing before it nor at bar 35: its first
/// Clock is bar 34's crossing (from bar 34 itself that Clock is late and the run catches up with at
/// most six compressed Clocks; from 25 ms before it there is still time for it), and every Clock
/// after is on its deadline; the pattern receiver counts every crossing from the bar line in order.
/// Clock off: the same transport bytes.
#[test]
fn pattern_start_on_a_bar_line_late_catches_up_on_that_bar() {
    for from in [BAR_34, BAR_34 - 1_200] {
        let script = [(0, Action::Play { from, looped: None })];
        let trace = run(pattern(true, -20.0), &script, 2 * 48_000);
        assert_eq!(messages(&trace), [Message::Start], "from {from}");
        let start = trace.sent.iter().find(|s| s.message == Message::Start).unwrap();
        assert!(start.late && start.at == trace.origin_ns - LATENCY, "from {from}: at once, late: {start:?}");
        let bar = trace.origin_ns + ns(BAR_34 - from) - 20_000_000;
        let run_clocks = clocks_from(&trace, start.at);
        assert_eq!(run_clocks[0].deadline, bar, "from {from}: the first Clock is bar 34's crossing");
        for (k, c) in run_clocks.iter().take(40).enumerate() {
            assert!(near(c.deadline, bar + (k as f64 * PULSE).round() as u64), "from {from}: crossing {k} in order: {c:?}");
        }
        let compressed = intervals(&run_clocks).iter().filter(|&&gap| (gap as f64) < PULSE - 2.0).count();
        let bound = if from == BAR_34 { 1..=6 } else { 0..=0 };
        assert!(bound.contains(&compressed), "from {from}: {compressed} compressed Clocks");
        assert!(run_clocks[10..40].iter().all(|c| c.at == c.deadline), "from {from}: caught up");
        assert_clock_off_same(&trace, -20.0, &script, 2 * 48_000, &format!("from {from}"));
    }
}

/// A four-bar cycle on clock crossings, three laps, Delay 0 and +30 ms: one Start and nothing at any
/// wrap; the clock never pauses or bunches (every interval one period, the wrap's included: both
/// ends lie on crossings), 384 Clocks a lap; both receivers' step counts run on across every wrap
/// (sixteenth k at the start plus k sixteenths, never reset). Clock off: the same transport bytes.
#[test]
fn pattern_wrap_sends_nothing_and_clock_is_continuous() {
    let cycle = Range { start: BAR_34, end: BAR_34 + 4 * BAR };
    let play = [(0, Action::Play { from: BAR_34, looped: Some(cycle) })];
    let frames = 12 * BAR as u64 + 48_000;
    for delay in [0.0, 30.0] {
        let what = format!("Delay {delay} ms");
        let trace = run(pattern(true, delay), &play, frames);
        assert_eq!(messages(&trace), [Message::Start], "{what}");
        let start = trace.sent.iter().find(|s| s.message == Message::Start).unwrap();
        let running = clocks_from(&trace, start.at);
        for gap in intervals(&running) {
            assert!((gap as f64 - PULSE).abs() <= 2.0, "{what}: {gap}");
        }
        let wraps = records(&trace, AppliedKind::Wrap);
        assert_eq!(wraps.len(), 3, "{what}");
        let shift = (delay * 1e6) as u64;
        for pair in wraps.windows(2) {
            let lap = running.iter().filter(|c| c.deadline >= pair[0].0 + shift && c.deadline < pair[1].0 + shift).count();
            assert_eq!(lap, 384, "{what}: Clocks in a lap");
        }
        let first = trace.origin_ns + shift;
        assert_steps_on_the_grid(&trace, first, 3 * 64, &what);
        let plain = run(pattern(false, delay), &play, frames);
        assert_eq!(transport_bytes(&plain), transport_bytes(&trace), "{what}");
    }
}

/// A three-bar pattern in the pattern-style receiver against a four-bar cycle: no transport byte
/// after the Start, the receiver's step count runs on across every wrap, so at each lap's first
/// sixteenth its pattern is wherever its own length puts it (step 17 at the second lap, step 33 at
/// the third), never restarted.
#[test]
fn pattern_receiver_runs_straight_through_a_wrap_its_pattern_does_not_divide() {
    let cycle = Range { start: BAR_34, end: BAR_34 + 4 * BAR };
    let trace = run(pattern(true, 0.0), &[(0, Action::Play { from: BAR_34, looped: Some(cycle) })], 12 * BAR as u64 + 48_000);
    assert_eq!(messages(&trace), [Message::Start]);
    let (played, received) = receive(&trace.sent, true);
    assert_eq!(received.len(), 1, "one transport message: {received:?}");
    for (k, step) in played.iter().enumerate() {
        assert_eq!(step.sixteenth, k as i64, "the step count runs on");
    }
    let wraps = records(&trace, AppliedKind::Wrap);
    for (lap, (host, _)) in wraps.iter().take(2).enumerate() {
        let at = played.iter().find(|s| near(s.at, *host)).unwrap();
        // Three bars of sixteenths: 48 steps.
        assert_eq!(at.sixteenth.rem_euclid(48) + 1, [17, 33][lap], "lap {} begins mid-pattern", lap + 1);
    }
}

/// A cycle whose ends are not both on clock crossings: N Clocks a lap (the crossings in the cycle,
/// the same every lap) and one interval of Δ periods at each wrap in place of one period, with Δ =
/// (b - last crossing) + (first crossing - a). Bar 34 + 300 to bar 38 + 700: N = 384, Δ = 1.4. Bar 34
/// + 900 to bar 38 + 200: N = 384, Δ = 0.3 < 1/2, so half a period then Δ + 1/2 = 0.8 of one.
///
/// Clock off: the same transport bytes.
#[test]
fn pattern_wrap_off_a_crossing_receiver_sees_n_clocks_and_one_interval_of_delta() {
    for (a, b, short) in [(300, 700, vec![1.4]), (900, 200, vec![0.5, 0.8])] {
        let cycle = Range { start: BAR_34 + a, end: BAR_34 + 4 * BAR + b };
        let what = format!("cycle {a}..{b}");
        let script = [(0, Action::Play { from: BAR_34 + BAR, looped: Some(cycle) })];
        let trace = run(pattern(true, 0.0), &script, 12 * BAR as u64 + 48_000);
        assert_eq!(messages(&trace), [Message::Start], "{what}");
        let start = trace.sent.iter().find(|s| s.message == Message::Start).unwrap();
        let running = clocks_from(&trace, start.at);
        let wraps = records(&trace, AppliedKind::Wrap);
        assert!(wraps.len() >= 2, "{what}");
        for pair in wraps.windows(2) {
            let lap: Vec<&Sent> = running.iter().filter(|c| c.at >= pair[0].0 - 1 && c.at < pair[1].0 - 1).collect();
            assert_eq!(lap.len(), 384, "{what}: N");
        }
        let periods: Vec<f64> = intervals(&running).iter().map(|&gap| gap as f64 / PULSE).collect();
        let odd: Vec<f64> = periods.iter().copied().filter(|p| (p - 1.0).abs() > 1e-3).collect();
        let expected: Vec<f64> = (0..wraps.len()).flat_map(|_| short.clone()).collect();
        assert_eq!(odd.len(), expected.len(), "{what}: {odd:?}");
        for (got, want) in odd.iter().zip(&expected) {
            assert!((got - want).abs() * PULSE <= 2.0, "{what}: an interval of {got} periods, not {want}");
        }
        assert_clock_off_same(&trace, 0.0, &script, 12 * BAR as u64 + 48_000, &what);
    }
}

/// Delay -40 ms with a record lead of 10 ms (the Delay reaches 30 ms beyond it), a four-bar cycle,
/// three laps: the start catches up within its bound; at the first wrap the lap's first crossing is
/// already past when its record is observed, so the run's constant lateness grows to 30 ms once
/// (one longer interval, counted as a late run); every Clock after it goes exactly that late,
/// spaced one period (no compressed Clock at any wrap); no transport byte at any wrap, and the
/// receivers count on. Clock off: the same transport bytes.
#[test]
fn pattern_wrap_with_negative_delay_beyond_the_lead_keeps_one_constant_lateness_and_sends_no_compressed_tick() {
    let cycle = Range { start: BAR_34, end: BAR_34 + 4 * BAR };
    let script = [(0, Action::Play { from: BAR_34, looped: Some(cycle) })];
    let trace = run(pattern(true, -40.0), &script, 12 * BAR as u64 + 48_000);
    assert_eq!(messages(&trace), [Message::Start]);
    let start = trace.sent.iter().find(|s| s.message == Message::Start).unwrap();
    let running = clocks_from(&trace, start.at);
    let wraps = records(&trace, AppliedKind::Wrap);
    assert_eq!(wraps.len(), 3);
    let after: Vec<Sent> = running.iter().filter(|c| c.at >= wraps[0].0 - LATENCY).copied().collect();
    assert!(after.iter().all(|c| c.at - c.deadline == 30_000_000), "one constant lateness of 30 ms after the first wrap");
    let gaps = intervals(&running[8..]);
    assert!(gaps.iter().all(|&gap| gap as f64 >= PULSE - 2.0), "no compressed Clock after the start's catch-up");
    let long: Vec<u64> = gaps.iter().copied().filter(|&gap| gap as f64 > PULSE + 2.0).collect();
    assert_eq!(long, [(PULSE + 30e6).round() as u64], "one longer interval, at the first wrap");
    assert_eq!((trace.counts.late_runs, trace.counts.late_run_ns), (1, 30_000_000), "counted as a constant lateness");
    assert_eq!(trace.counts.faults, 0);
    for pattern_model in [false, true] {
        let (played, _) = receive(&trace.sent, pattern_model);
        assert!(played.iter().enumerate().all(|(k, s)| s.sixteenth == k as i64), "the receivers count on");
    }
    assert_clock_off_same(&trace, -40.0, &script, 12 * BAR as u64 + 48_000, "Delay -40 ms");
}

/// A playing locate (to bar 41 + 12 345, between crossings) after the device started: nothing is
/// sent, the clock continues from the first crossing at or after the target (655 frames after the
/// locate's presentation), never closer than half a period, and the receivers count on. Clock off:
/// the same transport bytes.
#[test]
fn pattern_playing_locate_sends_nothing() {
    let target = 40 * BAR + 12_345;
    let script = [(0, Action::Play { from: BAR_34, looped: None }), (60_000, Action::Locate(target))];
    let trace = run(pattern(true, 0.0), &script, 3 * 48_000);
    assert_eq!(messages(&trace), [Message::Start]);
    let locate = records(&trace, AppliedKind::Locate)[0];
    let first = clocks_from(&trace, locate.0 - LATENCY).into_iter().find(|c| c.deadline >= locate.0).unwrap();
    assert!(near(first.deadline, locate.0 + ns(655)), "the first crossing at or after the target: {first:?}");
    let start = trace.sent.iter().find(|s| s.message == Message::Start).unwrap();
    assert!(intervals(&clocks_from(&trace, start.at)).iter().all(|&gap| gap as f64 >= PULSE / 2.0 - 1.0));
    for pattern_model in [false, true] {
        let (played, _) = receive(&trace.sent, pattern_model);
        assert!(played.len() > 20 && played.iter().enumerate().all(|(k, s)| s.sixteenth == k as i64));
    }
    let plain = run(pattern(false, 0.0), &script, 3 * 48_000);
    assert_eq!(transport_bytes(&plain), transport_bytes(&trace));
}

/// A note the device plays from its step 62 for four sixteenths, across the four-bar cycle's wrap at
/// step 64: no Stop reaches the receiver, so the note is not cut; it ends after its four sixteenths
/// (500 ms), on the receiver's own count.
#[test]
fn pattern_note_sounding_across_a_wrap_is_not_cut() {
    let cycle = Range { start: BAR_34, end: BAR_34 + 4 * BAR };
    let trace = run(pattern(true, 0.0), &[(0, Action::Play { from: BAR_34, looped: Some(cycle) })], 5 * BAR as u64);
    let (played, received) = receive(&trace.sent, true);
    let on = played.iter().find(|s| s.sixteenth == 62).unwrap();
    let off = played.iter().find(|s| s.sixteenth == 66).unwrap();
    assert!(received.iter().all(|(t, m)| *m != "stop" || *t < on.at || *t > off.at), "no Stop while the note sounds: {received:?}");
    assert!(near(off.at - on.at, 500_000_000), "the note lasts its four sixteenths: {} ns", off.at - on.at);
    let wrap = records(&trace, AppliedKind::Wrap)[0];
    assert!(on.at < wrap.0 && wrap.0 < off.at, "it sounds across the wrap");
}

/// A tempo edit before the playhead (120 to 122 BPM at about sample 510 000 of an eight-bar cycle,
/// the cycle kept on its bars) moves transit's position by about eight and a half clocks while the
/// device keeps counting. Until the next wrap the receiver is that far off; at the wrap the clock
/// comes back onto transit's crossing grid (the half clock is dropped as that lap's one interval),
/// and the pattern receiver stays exactly eight clocks off transit's bar lines for the whole next
/// lap (the known limit: nothing realigns it at a wrap); after Stop and Play it is in step again.
#[test]
fn pattern_tempo_edit_before_the_playhead_keeps_its_whole_clock_offset_across_a_wrap() {
    let script = [
        (0, Action::Play { from: 0, looped: Some(Range { start: 0, end: 8 * BAR }) }),
        (509_952, Action::Tempo { bpm: 122.0, cycle_bars: Some((0, 8)) }),
        (1_300_000, Action::Stop),
        (1_350_000, Action::Play { from: 0, looped: None }),
    ];
    let trace = run(pattern(true, 0.0), &script, 1_500_000);
    let lap = 8.0 * 96.0;
    let steps = in_step(&trace, 0.0, Some(lap));
    let edit = records(&trace, AppliedKind::Basis).iter().find(|b| b.1 > 400_000.0).copied().unwrap();
    let wrap = records(&trace, AppliedKind::Wrap)[0];
    let restart = records(&trace, AppliedKind::Start)[1];
    let before: Vec<f64> = steps.iter().filter(|s| s.0 > edit.0 + 100_000_000 && s.0 < wrap.0).map(|s| s.3).collect();
    let after: Vec<f64> = steps.iter().filter(|s| s.0 > wrap.0 && s.0 < restart.0).map(|s| s.3).collect();
    let again: Vec<f64> = steps.iter().filter(|s| s.0 > restart.0).map(|s| s.3).collect();
    assert!(!before.is_empty() && !after.is_empty() && !again.is_empty(), "{steps:?}");
    assert!(before.iter().all(|off| (off + 8.5).abs() < 0.05), "about eight and a half clocks off after the edit: {before:?}");
    assert!(after.iter().all(|off| (off + 8.0).abs() < 0.01), "eight whole clocks off after the wrap: {after:?}");
    assert!(again.iter().all(|off| off.abs() < 0.01), "in step after Stop and Play: {again:?}");
    // Back on the grid: every Clock of the lap after the wrap is presented on one of transit's
    // crossings, but for the wrap's first when it is held half a period after the lap's last (the
    // dropped half clock leaves an interval under half a period: item 3's Δ < 1/2 case).
    let stop = records(&trace, AppliedKind::Stop)[0];
    for c in trace.sent.iter().filter(|c| c.message == Message::Clock && c.at > wrap.0 + 5_000_000 && c.at < stop.0) {
        let q = super::loop_trace_tests::transit_pulse(&trace, c.at).unwrap();
        assert!((q - q.round()).abs() < 0.01, "a Clock at transit pulse {q}");
    }
    assert_eq!(messages(&trace), [Message::Start, Message::Stop, Message::Start], "nothing at the wrap");
}

/// Play in the zone before bar 1 (bar 0 beat 3... at sample -120 000): the device starts at the first
/// bar line playback reaches there, bar 0 (sample -96 000), and playing on into bar 1 sends it
/// nothing more. Clock off: the same transport bytes.
#[test]
fn pattern_start_before_bar_one_at_the_first_bar_line_playback_reaches() {
    let script = [(0, Action::Play { from: -120_000, looped: None })];
    let trace = run(pattern(true, 0.0), &script, 3 * 48_000);
    assert_eq!(messages(&trace), [Message::Start]);
    let bar = trace.origin_ns + ns(24_000);
    let start = trace.sent.iter().find(|s| s.message == Message::Start).unwrap();
    assert!(start.at == start.deadline && near(start.deadline, bar - LEAD), "{start:?}");
    assert_steps_on_the_grid(&trace, bar, 16, "zone");
    assert_clock_off_same(&trace, 0.0, &script, 3 * 48_000, "zone");
}

/// A Clock-only port (Transport off) is unaffected by the switch: the same Clocks, at the same times,
/// with Song Position on locate on and off, through a mid-bar start, a wrap and a locate.
#[test]
fn a_clock_only_port_is_unaffected_by_the_pattern_switch() {
    let cycle = Range { start: BAR_34, end: BAR_34 + BAR };
    let script = [(0, Action::Play { from: BAR_34 + 12_000, looped: Some(cycle) }), (150_000, Action::Locate(40 * BAR + 7_000))];
    let traces: Vec<Vec<Sent>> = [true, false]
        .map(|song_position| {
            run(PortConfig { transport: false, song_position, clock: true, idle_clock: true, output_delay_ms: 0.0 }, &script, 4 * 48_000).sent
        })
        .into();
    assert_eq!(traces[0], traces[1]);
    assert!(traces[0].iter().all(|s| s.message == Message::Clock) && traces[0].len() > 200, "{}", traces[0].len());
}
