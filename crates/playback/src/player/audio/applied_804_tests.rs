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
use super::loop_trace_tests::{Action, Line, Timing, Trace, run_timed};
use crate::player::applied::AppliedKind;
use crate::player::midi_out::sync::{Message, PortConfig};
use transit_model::Session;
use transit_time::Range;

/// How far a sent Clock's presentation may lie from its crossing, ns: a deadline is the crossing's
/// exact presentation rounded up to a device frame (20.8 us), and during a tempo drag the next-tick
/// rule keeps a crossing's sample position across each step, so it lies a few frames from the new
/// map's own crossing (measured: up to 41 us). One millisecond keeps the match one to one (the
/// shortest period here is 17 ms) without depending on that rounding.
const MATCH_NS: i64 = 1_000_000;

/// The presentation times of every clock crossing transit's applied playback passes from its Start
/// to `until` (ns), computed from the applied records alone, independently of the sender: between
/// two records the playhead moves linearly at the session rate (spans republish the same
/// progression), each record's own tempo map places the crossings (model tick `40 k`), and a
/// crossing within half a sample before a segment's end belongs to the next segment (the sender's
/// half-sample rule at a loop end).
pub(super) fn expected_crossings(trace: &Trace, until: u64) -> Vec<u64> {
    let rate = transit_time::SampleRate::new(48_000).unwrap();
    let first = trace.records.iter().position(|r| r.3 == AppliedKind::Start).expect("a Start record");
    let records = &trace.records[first..];
    let mut out = Vec::new();
    for (i, (host, pos, map, ..)) in records.iter().enumerate() {
        let end_host = records.get(i + 1).map_or(until, |r| r.0).min(until);
        if end_host <= *host {
            continue;
        }
        let end_pos = pos + (end_host - host) as f64 * 48_000.0 / 1e9;
        let mut k = (map.samples_to_ticks_f(pos.floor() as i64 - 1, rate) / 40.0).floor() as i64;
        loop {
            let s = map.tick_to_samples_f(40 * k, rate);
            if s >= end_pos - 0.5 {
                break;
            }
            if s >= pos - 0.5 {
                out.push(host + ((s - pos) * 1e9 / 48_000.0).round() as u64);
            }
            k += 1;
        }
    }
    out
}

/// The clock runs on with every crossing once, in order, through a terminal presentation boundary
/// 100 ms before the trace's last read: the running Clocks after the Start, by presentation (their
/// deadline less the Delay), are exactly [`expected_crossings`] (same count, each within
/// [`MATCH_NS`] of its crossing); transit still plays at the end (the last two running spans read say so,
/// at advancing positions); the Start is the only transport byte; no fault or gap is counted.
fn assert_clock_runs_on(trace: &Trace, delay_ms: f64, what: &str) {
    let transport: Vec<Message> = trace.sent.iter().filter(|s| s.message != Message::Clock).map(|s| s.message).collect();
    assert_eq!(transport, [Message::Start], "{what}: transport bytes");
    assert_eq!((trace.counts.faults, trace.gaps), (0, 0), "{what}: {:?}", trace.counts);
    let last_read = trace.reads.last().map_or(0, |r| r.at);
    let mut until = last_read - 100_000_000;
    let delay = (delay_ms * 1e6).round() as i64;
    let start = trace.sent.iter().position(|s| s.message == Message::Start).unwrap();
    let presented = |until: u64| -> Vec<u64> {
        trace.sent[start..]
            .iter()
            .filter(|s| s.message == Message::Clock)
            .map(|s| (s.deadline as i64 - delay) as u64)
            .filter(|&p| p < until)
            .collect()
    };
    // A boundary clear of every crossing by more than a frame, so rounding never decides membership.
    while expected_crossings(trace, until + 1_000_000).iter().any(|&e| e.abs_diff(until) <= 100_000) {
        until += 1_000_000;
    }
    let expected = expected_crossings(trace, until);
    let sent = presented(until);
    assert!(expected.len() > 300, "{what}: {} crossings expected", expected.len());
    let first_off = expected.iter().zip(&sent).position(|(e, s)| (*s as i64 - *e as i64).abs() > MATCH_NS);
    // For the failure message: the records read after the last Clock sent (the one a lost
    // continuation stops at).
    let last_sent = trace.sent.iter().rev().find(|s| s.message == Message::Clock).map_or(0, |s| s.at);
    let after: Vec<String> = trace
        .reads
        .iter()
        .filter(|r| r.at > last_sent && r.kind != AppliedKind::Span)
        .take(6)
        .map(|r| format!("{:?} publication {} read {} presented {:?}", r.kind, r.publication, r.at, r.host_ns))
        .collect();
    assert!(
        sent.len() == expected.len() && first_off.is_none(),
        "{what}: {} Clocks against {} crossings through {until}; first mismatch at {first_off:?}: sent {:?}, expected {:?}; records read after the last Clock: {after:?}",
        sent.len(),
        expected.len(),
        first_off.and_then(|k| sent.get(k.saturating_sub(1)..(k + 2).min(sent.len()))),
        first_off.and_then(|k| expected.get(k.saturating_sub(1)..(k + 2).min(expected.len()))),
    );
    let spans: Vec<_> = trace.reads.iter().filter(|r| r.kind == AppliedKind::Span).rev().take(2).collect();
    assert!(
        spans.len() == 2 && spans.iter().all(|r| r.playing) && spans[0].at > until && spans[0].position > spans[1].position,
        "{what}: transit plays on at the end: {spans:?}"
    );
}

/// Pattern, Clock and Idle clock on, Delay `delay_ms`; the record lead 0.7 ms (a low-latency
/// interface), 128-frame callbacks.
fn config(delay_ms: f64) -> (PortConfig, Timing) {
    let config = PortConfig { transport: true, song_position: false, clock: true, idle_clock: true, output_delay_ms: delay_ms };
    (config, Timing { block: 128, latency: 700_000, hold: None, wake: None, line: Line::default(), wide: None })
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

/// The acceptance's own control: with the final Clock before the terminal boundary removed from a
/// passing trace (the Cycle-off fixture), the assertion fails; so does the same trace with that
/// Clock sent twice.
#[test]
fn the_acceptance_rejects_a_missing_or_repeated_final_crossing() {
    let looped = Some(Range { start: 0, end: 96_000 });
    let script = [(0, Action::Play { from: 0, looped }), (192_000, Action::SetLoop(None))];
    let (config, timing) = config(0.0);
    let trace = run_timed(Session::default(), config, &script, 400_000, 0, timing);
    assert_clock_runs_on(&trace, 0.0, "the unaltered trace");
    let until = trace.reads.last().unwrap().at - 100_000_000;
    let last = trace.sent.iter().rposition(|s| s.message == Message::Clock && s.deadline < until).unwrap();
    for repeat in [false, true] {
        let mut altered = Trace { sent: trace.sent.clone(), records: trace.records.clone(), reads: trace.reads.clone(), heard: Vec::new(), ..trace };
        if repeat {
            altered.sent.insert(last, altered.sent[last]);
        } else {
            altered.sent.remove(last);
        }
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| assert_clock_runs_on(&altered, 0.0, "altered"))).is_err();
        assert!(failed, "the final crossing {}: the assertion must fail", if repeat { "repeated" } else { "missing" });
    }
}

/// A one-bar loop at 120 BPM from song zero on a port configured `config`, Cycle turned off
/// `back` frames before lap 2's end, records read `lead` ns ahead of their frame.
fn cycle_off(config: PortConfig, back: u64, lead: u64) -> Trace {
    let looped = Some(Range { start: 0, end: 96_000 });
    let script = [(0, Action::Play { from: 0, looped }), (192_000 - back, Action::SetLoop(None))];
    run_timed(
        Session::default(),
        config,
        &script,
        400_000,
        0,
        Timing { block: 128, latency: lead, hold: None, wake: None, line: Line::default(), wide: None },
    )
}

/// The presentation (host ns) of the trace's Loop record: where Cycle went off.
fn loop_record(trace: &Trace) -> u64 {
    trace.records.iter().find(|r| r.3 == AppliedKind::Loop).expect("a Loop record").0
}

/// Cycle off in the wrap's own block when the Loop record is read before the lap's last Clock is
/// sent: a positive Delay (+15 ms) with a 10 ms record lead puts that Clock 5.8 ms before the
/// wrap's presentation, after the record is read. The clock runs on with every crossing once.
#[test]
fn cycle_off_read_before_the_laps_last_clock_never_faults_the_port() {
    for back in (0..256u64).step_by(32) {
        let config = PortConfig { transport: true, song_position: false, clock: true, idle_clock: true, output_delay_ms: 15.0 };
        let trace = cycle_off(config, back, 10_000_000);
        assert_clock_runs_on(&trace, 15.0, &format!("Cycle off {back} frames before lap 2's end, Delay +15 ms, lead 10 ms"));
    }
}

/// The same on a Song Position port: its clock must not stop silently. The correction adds no
/// positioning policy for such a port, so it keeps main's visible fault: the port faults once and
/// its device gets a Stop at the fold, and no Clock follows it (the known limit: a fault, not a
/// repositioning).
#[test]
fn a_song_position_port_keeps_its_visible_fault_when_the_wrap_is_reported_before_the_laps_last_clock() {
    let config = PortConfig { transport: true, song_position: true, clock: true, idle_clock: true, output_delay_ms: 15.0 };
    let trace = cycle_off(config, 0, 10_000_000);
    let fold = loop_record(&trace);
    assert_eq!(trace.counts.faults, 1, "{:?}", trace.counts);
    let after: Vec<Message> = trace.sent.iter().filter(|s| s.at + 10_000_000 >= fold && s.message != Message::Clock).map(|s| s.message).collect();
    assert_eq!(after, [Message::Stop], "the fault's Stop, nothing else, from the fold on");
    let stop = trace.sent.iter().rfind(|s| s.message == Message::Stop).unwrap().at;
    assert!(!trace.sent.iter().any(|s| s.message == Message::Clock && s.at > stop + 100_000_000), "no running Clock after the fault");
}

/// A Clock-only port, Cycle off folded into the wrap at Delay -15 ms with a 0.7 ms lead: the clock
/// runs on as at a Wrap on a Clock-only port (its first crossing after the record, by the
/// Clock-only rule), never sent late as a constant lateness: every Clock from 100 ms after the
/// fold goes on its deadline, and no fault.
#[test]
fn a_clock_only_port_runs_on_through_a_folded_wrap_with_no_constant_lateness() {
    for delay in [-15.0, 0.0] {
        let config = PortConfig { transport: false, song_position: false, clock: true, idle_clock: true, output_delay_ms: delay };
        let trace = cycle_off(config, 0, 700_000);
        assert_eq!(trace.counts.faults, 0, "Delay {delay}");
        let fold = loop_record(&trace);
        let after: Vec<_> = trace.sent.iter().filter(|s| s.message == Message::Clock && s.at > fold + 100_000_000).collect();
        assert!(after.len() > 200, "Delay {delay}: the clock runs on: {} Clocks after the fold", after.len());
        for s in after {
            assert!(s.at <= s.deadline + 1_000, "Delay {delay}: a Clock {} ns after its deadline", s.at - s.deadline);
        }
    }
}

/// A Song Position port, Cycle off folded into the wrap: unchanged by the running-clock
/// correction (it adds no positioning policy): no fault and no transport byte after the fold; its
/// running clock stops there, the known limit left for the positioning slice.
#[test]
fn a_song_position_port_is_unchanged_by_a_folded_wrap() {
    let config = PortConfig { transport: true, song_position: true, clock: true, idle_clock: true, output_delay_ms: 0.0 };
    let trace = cycle_off(config, 0, 700_000);
    let fold = loop_record(&trace);
    assert_eq!(trace.counts.faults, 0);
    let late: Vec<Message> = trace.sent.iter().filter(|s| s.at > fold && s.message != Message::Clock).map(|s| s.message).collect();
    assert!(late.is_empty(), "transport bytes after the fold: {late:?}");
    let clocks = trace.sent.iter().filter(|s| s.at > fold + 100_000_000 && s.message == Message::Clock).count();
    assert_eq!(clocks, 0, "the known limit: the clock stops on a Song Position port");
}
