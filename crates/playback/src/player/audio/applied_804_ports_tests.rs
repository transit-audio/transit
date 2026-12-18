//! Issue 804, the first defect's fix on ports beside the one it changes: a Pattern port with a
//! negative Delay predicts the next lap ahead of its wrap's record, and nothing of that prediction
//! may reach another port (ADR 0043 amendment 2026-12-09, items 3 and 9; the review contract's
//! second line: Delay zero or more, Song Position ports and Clock-only ports unchanged from main).
//! Each history runs twice on the real callback and the real sender, with time injected: once as
//! built and once with no prediction (main's path), the reference every other port is compared
//! with, message for message: the message, its deadline and its send.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::loop_trace_tests::{Action, Sent, Timing, Trace, run_ports};
use crate::player::midi_out::sync::{Message, PortConfig};
use transit_model::Session;
use transit_time::Range;

/// One Clock period at 120 BPM, ns.
const PERIOD_NS: f64 = 20_833_333.333;

/// A record reaches the worker this long before its presentation: 10 ms.
const LEAD_NS: u64 = 10_000_000;

/// The predicting port's Delay: -40 ms, beyond the record lead.
const DELAY_MS: f64 = -40.0;

/// A Clock-only port (no transport byte), Delay zero, Idle clock on.
const CLOCK_ONLY: PortConfig = PortConfig { transport: false, song_position: false, clock: true, idle_clock: true, output_delay_ms: 0.0 };

/// The predicting port: Pattern (Transport on, Song Position off), Delay [`DELAY_MS`], Idle clock on.
const PATTERN_AHEAD: PortConfig = PortConfig { transport: true, song_position: false, clock: true, idle_clock: true, output_delay_ms: DELAY_MS };

/// The two-bar cycle every history plays, from beat 2: its first wrap is presented 168 000 frames
/// after the Play (the device starts on time at bar 2, so no start lateness is in play).
const LOOPED: Option<Range> = Some(Range { start: 0, end: 192_000 });
const WRAP: u64 = 168_000;

/// `script` on one port per entry of `configs`, as built (`predict`) or with no prediction.
fn run(configs: &[PortConfig], script: &[(u64, Action)], frames: u64, predict: bool) -> Vec<Trace> {
    let timing = Timing { block: 128, latency: LEAD_NS, hold: None, wake: None, ..Timing::default() };
    run_ports(Session::default(), configs, predict, script, frames, 0, timing)
}

/// Every message of a trace: (message, deadline, send, reported late).
fn wire(trace: &Trace) -> Vec<(Message, u64, u64, bool)> {
    trace.sent.iter().map(|s| (s.message, s.deadline, s.at, s.late)).collect()
}

/// Where `got` first departs from `want` (the message before it and the two that differ), or
/// `None` when they are the same.
fn departure(got: &Trace, want: &Trace) -> Option<String> {
    let (got, want) = (wire(got), wire(want));
    if got == want {
        return None;
    }
    let at = got.iter().zip(&want).position(|(g, w)| g != w).unwrap_or(got.len().min(want.len()));
    let before = at.checked_sub(1).and_then(|i| got.get(i));
    Some(format!("message {at} of {} against {}: after {before:?}, {:?} against main's {:?}", got.len(), want.len(), got.get(at), want.get(at)))
}

/// Review of the contained fix, B2: a Clock-only port with Delay zero first and a -40 ms Pattern
/// port second, both with Idle clock on, 120 BPM, a 10 ms record lead; Stop 384 frames (8 ms) before
/// the first wrap, so its record is read 18 ms before the wrap, after two predicted Clocks went out
/// on the Pattern port (due 40 and 19.2 ms before it). The Clock-only port's stream is main's for
/// the same history, message for message: its idle Clocks resume at the wrap, one period after its
/// last running Clock, on the grid seeded from the old lap's last crossing, as on main. (Seeded from
/// the prediction's last crossing, one period beyond the wrap, the shared grid moved and the
/// Clock-only device heard 62.5 ms between two Clocks where 20.8 ms was due.)
///
/// The Pattern port's own idle Clocks after that Stop are on the same grid, each its Delay earlier
/// (deadline plus 40 ms on a deadline of the Clock-only port's), and from its Stop on it sends
/// exactly what main sends: the first idle Clock 1.67 ms after the wrap's presentation (the grid's
/// crossing 41.67 ms after the wrap, less the Delay), one period after its last running Clock (the
/// second predicted one, 19.17 ms before the wrap): no interval shorter than a period. The two
/// predicted Clocks before the Stop are the only difference from main on that port (contract 4).
#[test]
fn a_stop_after_predicted_clocks_leaves_the_idle_grid_where_main_has_it() {
    let script = [(0, Action::Play { from: 24_000, looped: LOOPED }), (WRAP - 384, Action::Stop)];
    let frames = WRAP + 96_000;
    let fixed = run(&[CLOCK_ONLY, PATTERN_AHEAD], &script, frames, true);
    let main = run(&[CLOCK_ONLY, PATTERN_AHEAD], &script, frames, false);
    for (i, t) in fixed.iter().chain(&main).enumerate() {
        assert_eq!(t.counts.faults, 0, "trace {i}: {:?}", t.counts);
    }
    // The window: two Clocks of the next lap were out on the Pattern port before the Stop was read.
    let read = fixed[1].reads.iter().find(|r| r.kind == crate::player::applied::AppliedKind::Stop).unwrap().at;
    let stop = fixed[1].sent.iter().position(|s| s.message == Message::Stop).unwrap();
    let running: Vec<Sent> = fixed[1].sent[..stop].iter().filter(|s| s.message == Message::Clock).copied().collect();
    let wrap_ns = fixed[1].records.iter().find(|r| r.3 == crate::player::applied::AppliedKind::Start).unwrap().0 + WRAP * 62_500 / 3;
    let delay = (DELAY_MS * 1e6) as i64;
    let ahead = running.iter().filter(|c| c.at <= read && c.deadline as i64 >= wrap_ns as i64 + delay - 21_000).count();
    assert_eq!(ahead, 2, "two predicted Clocks out before the Stop was read (the review's window)");

    assert_eq!(departure(&fixed[0], &main[0]), None, "the Clock-only port against main's");

    let last = *running.last().unwrap();
    let idle: Vec<Sent> = fixed[1].sent[stop..].iter().filter(|s| s.message == Message::Clock).copied().collect();
    let first = idle.first().expect("idle Clocks after the Stop");
    let gap = (first.at - last.at) as f64;
    assert!((gap - PERIOD_NS).abs() <= 21_000.0, "the first idle Clock {gap} ns after the last running one, not one period");
    let main_stop = main[1].sent.iter().position(|s| s.message == Message::Stop).unwrap();
    assert_eq!(fixed[1].sent[stop..], main[1].sent[main_stop..], "the Pattern port from its Stop on against main's");
    let grid: Vec<u64> = fixed[0].sent.iter().filter(|s| s.message == Message::Clock).map(|s| s.deadline).collect();
    // Up to the trace's end on the Clock-only port (the Pattern port's last ones go its Delay early).
    let end = *grid.last().unwrap();
    for c in &idle {
        let on = (c.deadline as i64 - delay) as u64;
        assert!(on > end || grid.iter().any(|&g| g.abs_diff(on) <= 1), "a Pattern idle Clock off the shared grid: {c:?}");
    }
}

/// A Pattern port with Delay zero, Idle clock on.
const PATTERN_ZERO: PortConfig = PortConfig { transport: true, song_position: false, clock: true, idle_clock: true, output_delay_ms: 0.0 };

/// A Song Position port (Song Position on locate on), Delay zero, Idle clock on.
const SONG_POSITION: PortConfig = PortConfig { transport: true, song_position: true, clock: true, idle_clock: true, output_delay_ms: 0.0 };

/// What reaches the worker in the first wrap's window (or nothing: steady loops).
#[derive(Clone, Copy, Debug)]
enum Window {
    Steady,
    TempoStep,
    LoopEdit,
    CycleOff,
    Locate,
    StopThenPlay,
}

impl Window {
    /// The script: Play, then the event `before` frames before the first wrap is rendered.
    fn script(self, before: u64) -> Vec<(u64, Action)> {
        let at = WRAP - before;
        let mut script = vec![(0, Action::Play { from: 24_000, looped: LOOPED })];
        match self {
            Self::Steady => {}
            Self::TempoStep => script.push((at, Action::Tempo { bpm: 119.0, cycle_bars: Some((0, 2)) })),
            Self::LoopEdit => script.push((at, Action::SetLoop(Some(Range { start: 0, end: 288_000 })))),
            Self::CycleOff => script.push((at, Action::SetLoop(None))),
            Self::Locate => script.push((at, Action::Locate(48_000))),
            Self::StopThenPlay => {
                script.push((at, Action::Stop));
                script.push((at + 48_000, Action::Play { from: 24_000, looped: LOOPED }));
            }
        }
        script
    }
}

/// Two and three ports of mixed kinds (the -40 ms Pattern port, a zero-Delay Pattern port, a
/// Clock-only port, a Song Position port), the predicting port first, second and last: through
/// steady loops (two wraps, the predictions confirmed) and through each event read in the first
/// wrap's window, after one predicted Clock went out (1200 frames before the wrap: read 35 ms before
/// it) and after two (384 frames: 18 ms), every port but the predicting one sends exactly what main
/// sends for the same history (message, deadline, send, reported late), and no port faults.
#[test]
fn ports_beside_a_predicting_port_send_what_main_sends() {
    let families: [&[PortConfig]; 4] = [
        &[CLOCK_ONLY, PATTERN_AHEAD],
        &[PATTERN_AHEAD, PATTERN_ZERO],
        &[PATTERN_AHEAD, CLOCK_ONLY, SONG_POSITION],
        &[SONG_POSITION, PATTERN_ZERO, PATTERN_AHEAD],
    ];
    let windows = [Window::TempoStep, Window::LoopEdit, Window::CycleOff, Window::Locate, Window::StopThenPlay];
    let histories = std::iter::once((Window::Steady, 0)).chain(windows.into_iter().flat_map(|w| [(w, 1_200), (w, 384)]));
    let frames = WRAP + 2 * 192_000;
    let mut lines = Vec::new();
    for (window, before) in histories {
        let script = window.script(before);
        for configs in families {
            let (fixed, main) = (run(configs, &script, frames, true), run(configs, &script, frames, false));
            for (i, config) in configs.iter().enumerate() {
                let what = format!("{window:?} {before} frames before the wrap, ports {configs:?}, port {i}");
                if fixed[i].counts.faults != 0 {
                    lines.push(format!("{what}: {} faults", fixed[i].counts.faults));
                }
                if config.output_delay_ms < 0.0 {
                    // The prediction is in play: on time at the wraps, where main goes late.
                    if let Window::Steady = window
                        && departure(&fixed[i], &main[i]).is_none()
                    {
                        lines.push(format!("{what}: the predicting port sends what main sends (no prediction made)"));
                    }
                    continue;
                }
                if let Some(departure) = departure(&fixed[i], &main[i]) {
                    lines.push(format!("{what}: {departure}"));
                }
            }
        }
    }
    assert!(lines.is_empty(), "{}", lines.join("\n"));
}
