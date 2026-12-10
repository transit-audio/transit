//! Pattern mode on the wire where bar lines fall between samples (review r1 of installment M1, B1),
//! end to end through the real callback and the real sender (the loop trace harness): at 130 BPM and
//! 48 kHz a bar is 88 615.38 samples, so a bar-snapped cycle's ends (whole samples, rounded) lie up
//! to half a sample off its bar lines and crossings, and a bar line or crossing within half a sample
//! of a position counts as on it. Nothing opens a device.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::loop_trace_tests::{Action, Sent, Trace, in_step, run_session, transport};
use super::*;
use crate::player::midi_out::sync::{Message, PortConfig};
use transit_model::Session;
use transit_time::{Range, Samples};

/// A Pattern port (Transport on, Song Position on locate off).
fn pattern(clock: bool) -> PortConfig {
    PortConfig { transport: true, song_position: false, clock, idle_clock: true, output_delay_ms: 0.0 }
}

/// The session at 130 BPM in 4/4, and bar `bar`'s line as a whole sample (rounded, as a bar-snapped
/// cycle range has it).
fn session_130() -> Session {
    let mut session = Session::default();
    session.tempo.set_tempo(0, 130.0).unwrap();
    session
}

fn bar_sample(session: &Session, bar: i64) -> Samples {
    session.tempo.tick_to_samples(session.tempo.bar_start_tick(bar), session.sample_rate)
}

/// The presentation times of the trace's Wrap records.
fn wraps(trace: &Trace) -> Vec<u64> {
    trace.records.iter().filter(|r| r.3 == AppliedKind::Wrap).map(|r| r.0).collect()
}

/// At 130 BPM, a cycle on bar 3 alone (177 231 to 265 846, bar 3's exact line 177 230.77) and one on
/// bars 3 to 7 (177 231 to 531 692), Play from the cycle start: one Start and nothing at any wrap; the
/// device starts on bar 3's line (its first Clock presented with the cycle start); every lap gets
/// exactly 96 Clocks per bar of the cycle (96 and 384), lap after lap; and the pattern receiver stays
/// in step with transit's bar lines through every wrap (no clock lost or gained per lap). Clock off:
/// the same transport bytes.
#[test]
fn pattern_bar_snapped_cycles_at_130_bpm_start_on_their_bar_line_and_get_96_clocks_a_bar_every_lap() {
    let session = session_130();
    for (first, last, laps) in [(3, 4, 6), (3, 7, 3)] {
        let what = format!("bars {first} to {last}");
        let cycle = Range { start: bar_sample(&session, first), end: bar_sample(&session, last) };
        let play = [(0, Action::Play { from: cycle.start, looped: Some(cycle) })];
        let frames = u64::try_from(cycle.end - cycle.start).unwrap() * laps + 24_000;
        let trace = run_session(session.clone(), pattern(true), &play, frames);
        let messages: Vec<Message> = transport(&trace).into_iter().map(|(_, m)| m).collect();
        assert_eq!(messages, [Message::Start], "{what}: one Start, nothing at any wrap");
        let start = trace.sent.iter().position(|s| s.message == Message::Start).unwrap();
        let clocks: Vec<Sent> = trace.sent[start..].iter().filter(|s| s.message == Message::Clock).copied().collect();
        assert!(clocks[0].deadline.abs_diff(trace.origin_ns) <= 1, "{what}: the first Clock on bar 3's line: {:?}", clocks[0]);
        let mut edges = vec![trace.origin_ns];
        edges.extend(wraps(&trace));
        assert_eq!(edges.len(), usize::try_from(laps).unwrap() + 1, "{what}: {edges:?}");
        let per_lap = 96 * usize::try_from(last - first).unwrap();
        for (n, pair) in edges.windows(2).enumerate() {
            let lap = clocks.iter().filter(|c| c.deadline + 1_000 >= pair[0] && c.deadline + 1_000 < pair[1]).count();
            assert_eq!(lap, per_lap, "{what}: Clocks in lap {n}");
        }
        let steps = in_step(&trace, 0.0, Some(96.0));
        assert!(steps.len() >= 4 * usize::try_from((last - first) * i64::try_from(laps).unwrap()).unwrap() - 1, "{what}: {} beats", steps.len());
        for (at, pulse, transit, off) in steps {
            assert!(off.abs() < 0.01, "{what}: receiver pulse {pulse} sent at {at}: transit at {transit}, out of step by {off} pulses");
        }
        if first + 1 == last {
            let plain = run_session(session.clone(), pattern(false), &play, frames);
            let bytes =
                |t: &Trace| t.sent.iter().filter(|s| s.message != Message::Clock).map(|s| (s.message, s.deadline, s.late)).collect::<Vec<_>>();
            assert_eq!(bytes(&plain), bytes(&trace), "{what}: Clock off, the same transport bytes");
            assert!(plain.sent.iter().all(|s| s.message != Message::Clock));
        }
    }
}
