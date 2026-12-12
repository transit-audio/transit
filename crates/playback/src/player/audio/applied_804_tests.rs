//! Issue 804: the running clock never goes silent while transit plays, end to end (the real
//! callback's records, the real sender), with time injected throughout.
//!
//! A record that continues the clock (a Tempo, Basis, speed or Loop record) can reach the sender
//! after a lap's last Clock and before the wrap's record, while no run is queued: the clock ran out
//! at the loop end and waits for the wrap. When that record also means no wrap follows (Cycle
//! turned off; a slower tempo adopted without a cycle retime, which keeps the playhead on its beat
//! and so moves it past the loop end), the clock used to stop for good with no fault, no Stop and
//! no counted gap, at any Delay.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::loop_trace_tests::{Action, Timing, Trace, run_timed, transit_pulse};
use crate::player::midi_out::sync::{Message, PortConfig};
use transit_model::Session;
use transit_time::Range;

/// The clock runs on with every crossing once, in order: each running Clock after the Start (a
/// pattern receiver's count `n`, from 0) is presented on transit's pulse `n` of the bar (96 pulses,
/// the loops here are one bar long), consecutive Clocks are one pulse apart in transit's musical
/// time (none missing, none repeated), the last Clock is within two periods of the trace's end
/// (playback continued and so did the clock), the Start is the only transport byte, and
/// no fault or gap is counted.
fn assert_clock_runs_on(trace: &Trace, delay_ms: f64, what: &str) {
    let first = trace.sent.iter().position(|s| s.message == Message::Start).expect("a Start");
    let delay = (delay_ms * 1e6).round() as i64;
    let pulses: Vec<(u64, f64)> = trace.sent[first..]
        .iter()
        .filter(|s| s.message == Message::Clock)
        .map(|s| (s.at, transit_pulse(trace, (s.deadline as i64 - delay) as u64).unwrap_or(f64::NAN)))
        .collect();
    let transport: Vec<Message> = trace.sent.iter().filter(|s| s.message != Message::Clock).map(|s| s.message).collect();
    assert_eq!(transport, [Message::Start], "{what}: transport bytes");
    assert_eq!((trace.counts.faults, trace.gaps), (0, 0), "{what}: {:?}", trace.counts);
    let off = |d: f64| d - (d / 96.0).round() * 96.0;
    for (n, (at, p)) in pulses.iter().enumerate() {
        assert!(off(n as f64 - p).abs() < 0.01, "{what}: Clock {n} (sent {at}) presented at transit's pulse {p}");
    }
    for w in pulses.windows(2) {
        assert!(
            ((w[1].1 - w[0].1).rem_euclid(96.0) - 1.0).abs() < 0.01,
            "{what}: Clocks at pulses {} and {} (sent {} and {})",
            w[0].1,
            w[1].1,
            w[0].0,
            w[1].0
        );
    }
    let end = trace.reads.last().map_or(0, |r| r.at);
    let now = transit_pulse(trace, end).unwrap();
    let last = pulses.last().unwrap();
    let after: Vec<String> = trace
        .reads
        .iter()
        .filter(|r| r.at > last.0 && r.kind != crate::player::applied::AppliedKind::Span)
        .take(8)
        .map(|r| format!("{:?} pub {} read {} presented {:?}", r.kind, r.publication, r.at, r.host_ns))
        .collect();
    // The last Clock within two periods of the end (at most 46.3 ms here): with the checks above,
    // the clock ran to the end with nothing missing.
    assert!(
        last.0 + 47_000_000 >= end,
        "{what}: the last Clock at pulse {} sent {}, transit at pulse {now} at the end {end} ({} Clocks); records read after it: {after:?}",
        last.1,
        last.0,
        pulses.len()
    );
}

/// Pattern, Clock and Idle clock on, Delay `delay_ms`; the record lead 0.7 ms (a low-latency
/// interface), 128-frame callbacks.
fn config(delay_ms: f64) -> (PortConfig, Timing) {
    let config = PortConfig { transport: true, song_position: false, clock: true, idle_clock: true, output_delay_ms: delay_ms };
    (config, Timing { block: 128, latency: 700_000, hold: None, wake: None })
}

/// Cycle turned off in the last Clock interval of a lap (about 20 ms at 120 BPM), and earlier (the
/// sweep's other offsets, which always worked), at Delay 0 and -15 ms: a one-bar loop at 120 BPM.
#[test]
fn turning_cycle_off_in_a_laps_last_clock_interval_never_silences_the_clock() {
    for delay in [0.0, -15.0] {
        for back in (0..1_600u64).step_by(128) {
            let looped = Some(Range { start: 0, end: 96_000 });
            let script = [(0, Action::Play { from: 0, looped }), (192_000 - back, Action::SetLoop(None))];
            let (config, timing) = config(delay);
            let trace = run_timed(Session::default(), config, &script, 400_000, 0, timing);
            assert_clock_runs_on(&trace, delay, &format!("Cycle off {back} frames before lap 2's end, Delay {delay}"));
        }
    }
}

/// A slower tempo adopted without a cycle retime just before the second wrap, after a drag from 147
/// to 109 BPM, at Delay -15 and 0 ms: the playhead keeps its beat and lands past the loop end, so no
/// wrap follows.
#[test]
fn a_slower_tempo_adopted_just_before_a_wrap_without_a_cycle_retime_never_silences_the_clock() {
    for delay in [-15.0, 0.0] {
        for back in [256u64, 512, 768] {
            let mut session = Session::default();
            session.tempo.set_tempo(0, 147.0).unwrap();
            let end = session.tempo.tick_to_samples(4 * transit_time::TICKS_PER_QUARTER, session.sample_rate);
            let mut script = vec![(0, Action::Play { from: 0, looped: Some(Range { start: 0, end }) })];
            for i in 0..38u64 {
                script.push((60_000 + i * 800, Action::Tempo { bpm: 146.0 - i as f64, cycle_bars: Some((0, 1)) }));
            }
            // Lap 2 ends at output frame offset 185 238 (measured from the same run without the change).
            script.push((185_238 - back, Action::TempoAt { tick: 0, bpm: 108.0 }));
            let (config, timing) = config(delay);
            let trace = run_timed(session, config, &script, 400_000, 0, timing);
            assert_clock_runs_on(&trace, delay, &format!("108 BPM {back} frames before lap 2's end, Delay {delay}"));
        }
    }
}
