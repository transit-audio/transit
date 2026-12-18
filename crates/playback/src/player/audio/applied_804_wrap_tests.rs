//! Issue 804, the first defect: a negative Delay honored through every loop wrap on a Pattern port,
//! end to end (the real callback's records, the real sender), with time injected throughout.
//!
//! The accepted rule (ADR 0043 amendment 2026-12-09, items 3 and 9: "a wrap is as predictable as a
//! local start"): at a wrap whose port has a negative Delay larger than the record lead (the time by
//! which the wrap's record reaches the output worker ahead of the wrap's presentation), the bar
//! line's Clock goes at the wrap's presentation plus the Delay, within one device frame, and no
//! constant lateness remains on later laps. A Pattern device counts pulses, so the Clocks of each
//! lap are counted too: none lost, none extra.
//!
//! The contradiction window: a record (a jump, a loop edit, Cycle off, a Stop, a tempo step) that
//! reaches the worker after Clocks of the next lap already went out ahead of the wrap. The Clocks
//! the device received stand; the pulse count still equals transit's crossings, and the clock is
//! back on its grid within a few pulses.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::loop_trace_tests::{Action, Sent, Timing, Trace, run_ports, run_timed};
use super::tests_804::expected_crossings;
use crate::player::applied::AppliedKind;
use crate::player::midi_out::sync::{Message, PortConfig};
use transit_model::Session;
use transit_time::Range;

/// What the tempo does in a case.
#[derive(Clone, Copy, Debug)]
enum Tempo {
    /// Never edited.
    Steady,
    /// One edit to 100 BPM inside the first lap.
    Edit,
    /// A drag in 1 BPM steps one interface frame (800 frames) apart, from the start tempo down by
    /// 38 BPM, beginning three quarters into the first lap and ending after the first wrap: a step
    /// reaches the worker inside the contradiction window at every wrap it crosses.
    Drag,
    /// The same drag from this output frame.
    DragAt(u64),
    /// The same drag upward (each step brings the next crossings earlier).
    DragUp,
}

#[derive(Clone, Copy, Debug)]
struct Case {
    delay_ms: f64,
    lead_ns: u64,
    block: usize,
    bpm: f64,
    tempo: Tempo,
    laps: u64,
    /// The cycle is bar 2, played from beat 3 of bar 1: the device's Start (at bar 2) has half a bar
    /// of lead, so no start lateness is in play whatever the Delay. Otherwise the cycle is bar 1,
    /// played from its start.
    early: bool,
}

impl Case {
    fn new(delay_ms: f64, lead_ns: u64, block: usize, tempo: Tempo) -> Self {
        Self { delay_ms, lead_ns, block, bpm: 120.0, tempo, laps: 5, early: false }
    }
}

/// Frames in one bar at `bpm`, 48 kHz.
fn bar(bpm: f64) -> u64 {
    (4.0 * 60.0 * 48_000.0 / bpm).round() as u64
}

/// A Pattern port (Clock and Idle clock on) with Delay `delay_ms`.
fn pattern(delay_ms: f64) -> PortConfig {
    PortConfig { transport: true, song_position: false, clock: true, idle_clock: true, output_delay_ms: delay_ms }
}

/// A one-bar cycle from bar 1, played from its start (each edit keeps the cycle on its bars); an
/// early case's cycle is bar 2 ([`Case::early`]).
fn run(case: Case) -> Trace {
    let mut session = Session::default();
    session.tempo.set_tempo(0, case.bpm).unwrap();
    let end = session.tempo.tick_to_samples(4 * transit_time::TICKS_PER_QUARTER, session.sample_rate);
    let play = if case.early {
        Action::Play { from: end / 2, looped: Some(Range { start: end, end: 2 * end }) }
    } else {
        Action::Play { from: 0, looped: Some(Range { start: 0, end }) }
    };
    let mut script = vec![(0, play)];
    let lap = bar(case.bpm);
    match case.tempo {
        Tempo::Steady => {}
        Tempo::Edit => script.push((lap * 3 / 8, Action::Tempo { bpm: 100.0, cycle_bars: Some((0, 1)) })),
        Tempo::Drag | Tempo::DragAt(_) | Tempo::DragUp => {
            let from = if let Tempo::DragAt(at) = case.tempo { at } else { lap * 3 / 4 };
            let step = if let Tempo::DragUp = case.tempo { 1.0 } else { -1.0 };
            for i in 0..38u64 {
                script.push((from + i * 800, Action::Tempo { bpm: case.bpm + step * (1.0 + i as f64), cycle_bars: Some((0, 1)) }));
            }
        }
    }
    // Long enough for `laps` laps at the slowest tempo reached (and the half bar before an early
    // case's cycle).
    let frames = bar(case.bpm - 38.0) * (case.laps + 1) + if case.early { bar(case.bpm) / 2 } else { 0 };
    let timing = Timing { block: case.block, latency: case.lead_ns, hold: None, wake: None, ..Timing::default() };
    run_timed(session, pattern(case.delay_ms), &script, frames, 0, timing)
}

/// The running Clocks a Pattern follower counts: every Clock from the first Start on.
fn counted(trace: &Trace) -> Vec<Sent> {
    let first = trace.sent.iter().position(|s| s.message == Message::Start).expect("a Start");
    trace.sent[first..].iter().filter(|s| s.message == Message::Clock).copied().collect()
}

/// The presentations of the trace's records of `kind`.
fn presented(trace: &Trace, kind: AppliedKind) -> Vec<u64> {
    trace.records.iter().filter(|r| r.3 == kind).map(|r| r.0).collect()
}

/// One device frame at 48 kHz, rounded up, ns: a crossing's deadline is rounded to a device frame,
/// so the bar line's Clock may lie up to one frame after the wrap's presentation plus the Delay,
/// and at a tempo whose bar is not a whole number of samples per pulse two intervals differ by up
/// to one frame (measured: up to 20 835 ns).
const FRAME_NS: i64 = 21_000;

/// How far the bar line's Clock may lie from the wrap at a wrap a drag is still moving: a step that
/// arrives after that Clock went out (the contradiction window) moves the wrap, and the Clock the
/// device received stands (its pulse count is kept), off the moved wrap by what the steps since
/// moved it, sent at its own deadline. Measured over every drag case here, the most early (a drag
/// down) and the most late (a drag up): 583 333 and 270 834 ns, both at Delay -40 ms; the bounds sit
/// just above them, 0.6 ms early and 0.3 ms late (plus [`FRAME_NS`]). No lateness stays: every
/// Clock after it goes at its deadline.
const MOVED_NS: (i64, i64) = (600_000, 300_000);

/// Every way `case` breaks the accepted rule, one line each (empty when none): no fault; at each
/// wrap the bar line's Clock (Clock `96 n` of a one-bar loop) at the wrap's presentation plus the
/// Delay within [`FRAME_NS`], sent at its deadline; 96 Clocks every lap (counted between the bar
/// lines' Clocks); every Clock from the first wrap's on sent at its deadline (no constant
/// lateness); and the interval through every wrap equal to the one before it within a frame
/// (except where a drag is still moving the tempo there).
fn check(case: Case) -> Result<(), String> {
    let trace = run(case);
    if trace.counts.faults != 0 {
        return Err(format!("{case:?}: {} faults", trace.counts.faults));
    }
    let clocks = counted(&trace);
    let delay = (case.delay_ms * 1e6).round() as i64;
    let wraps = presented(&trace, AppliedKind::Wrap);
    if (wraps.len() as u64) < case.laps - 1 {
        return Err(format!("{case:?}: only {} wraps", wraps.len()));
    }
    let mut lines = Vec::new();
    for (n, &w) in wraps.iter().enumerate() {
        let target = w as i64 + delay;
        // The lap's bar line: the Clock whose deadline is nearest the wrap's presentation plus Delay.
        let Some(k) = (1..clocks.len()).min_by_key(|&k| (clocks[k].deadline as i64 - target).abs()) else { continue };
        if k + 1 >= clocks.len() {
            continue;
        }
        let c = clocks[k];
        let late = c.at as i64 - target;
        if k != 96 * (n + 1) {
            lines.push(format!("{case:?} wrap {}: the bar line is Clock {k}, not {} (a lost or extra pulse)", n + 1, 96 * (n + 1)));
        }
        let moving = matches!(case.tempo, Tempo::Drag | Tempo::DragAt(_) | Tempo::DragUp) && n == 0;
        let (early, later) = if moving { MOVED_NS } else { (0, 0) };
        if !(-early..=FRAME_NS + later).contains(&late) {
            lines.push(format!("{case:?} wrap {}: bar-line Clock sent {late} ns after the wrap plus the Delay", n + 1));
        }
        let (gap, before) = (c.at - clocks[k - 1].at, clocks[k - 1].at - clocks[k - 2].at);
        if !moving && (gap as i64 - before as i64).abs() > FRAME_NS {
            lines.push(format!("{case:?} wrap {}: interval {gap} ns through the wrap after {before}", n + 1));
        }
    }
    let first_wrap = wraps[0] as i64 + delay - 1_000_000;
    let lateness: Vec<i64> = clocks.iter().filter(|c| c.deadline as i64 >= first_wrap).map(|c| c.at as i64 - c.deadline as i64).collect();
    let worst = lateness.iter().copied().max().unwrap_or(0);
    let lasting = lateness.iter().rev().take(96).copied().max().unwrap_or(0);
    if worst != 0 {
        lines.push(format!("{case:?}: a Clock after the first wrap sent {worst} ns after its deadline (the last lap's worst {lasting} ns)"));
    }
    if (trace.counts.late_runs, trace.counts.late_run_ns) != (0, 0) {
        lines.push(format!("{case:?}: a constant lateness counted: {:?}", (trace.counts.late_runs, trace.counts.late_run_ns)));
    }
    if lines.is_empty() { Ok(()) } else { Err(lines.join("\n")) }
}

/// Every case's failures, one line each (empty when all pass).
fn failures(cases: impl Iterator<Item = Case>) -> String {
    cases.filter_map(|c| check(c).err()).collect::<Vec<_>>().join("\n")
}

/// Delays -40, -15 and -5 ms against record leads of 0.7, 3 and 10 ms (some beyond the lead, some
/// within it), and Delay 0 and +20 ms as controls, at 128-frame callbacks; the tempo steady, one
/// edit in the first lap, and a drag through the first wrap, down and up.
#[test]
fn a_pattern_wraps_bar_line_clock_goes_at_the_wrap_plus_the_delay_with_no_lasting_lateness() {
    let cases = [-40.0, -15.0, -5.0, 0.0, 20.0].into_iter().flat_map(|delay| {
        [700_000, 3_000_000, 10_000_000].into_iter().flat_map(move |lead| {
            [Tempo::Steady, Tempo::Edit, Tempo::Drag, Tempo::DragUp].into_iter().map(move |tempo| Case::new(delay, lead, 128, tempo))
        })
    });
    let failed = failures(cases);
    assert!(failed.is_empty(), "{failed}");
}

/// The same at callbacks of 32, 512 and 1024 frames, at the reported settings (Delay -15 ms, lead
/// 0.7 ms) and at Delay -40 ms with a 3 ms lead.
#[test]
fn the_wrap_rule_holds_at_every_block_size() {
    let cases = [32, 512, 1024].into_iter().flat_map(|block| {
        [(-15.0, 700_000), (-40.0, 3_000_000)].into_iter().flat_map(move |(delay, lead)| {
            [Tempo::Steady, Tempo::Edit, Tempo::Drag].into_iter().map(move |tempo| Case::new(delay, lead, block, tempo))
        })
    });
    let failed = failures(cases);
    assert!(failed.is_empty(), "{failed}");
}

/// The hardware capture as a fixture: Delay -15 ms, a record lead of 0.7 ms, 147 BPM dragged down
/// by 38 BPM through the first wrap (from output frame 60 000). The capture: a 35.6 ms gap where
/// the period was 21.3 ms, and every later bar line 14.3 ms late.
#[test]
fn the_capture_a_drag_through_the_first_wrap_at_delay_minus_15_ms() {
    let case = Case { bpm: 147.0, ..Case::new(-15.0, 700_000, 128, Tempo::DragAt(60_000)) };
    check(case).unwrap();
}

/// Delay -100 ms (four Clocks of the next lap out before the wrap's record at a 0.7 ms lead) in
/// steady play at leads of 0.7, 3 and 10 ms, from a start early enough that the device's Start has
/// its lead ([`Case::early`]): the same rule at every wrap.
#[test]
fn the_wrap_rule_holds_at_delay_minus_100_ms_from_an_early_enough_start() {
    let cases = [700_000, 3_000_000, 10_000_000].into_iter().map(|lead| Case { early: true, ..Case::new(-100.0, lead, 128, Tempo::Steady) });
    let failed = failures(cases);
    assert!(failed.is_empty(), "{failed}");
}

/// The disclosed limit (review B3; main does the same and grows it at every wrap): a Start whose
/// first Clock is later than the six compressed catch-up intervals can absorb (here Delay -100 ms
/// from the bar line, a 10 ms record lead) keeps the rest as one constant lateness, counted once,
/// and every wrap after it inherits that lateness unchanged: the bar line's Clock goes at the wrap
/// plus the Delay plus that lateness, 96 Clocks a lap, every Clock that long after its deadline.
/// Measured: 32.5 ms (the first Clock about 95 ms late, the Start gap included, less the 62.5 ms
/// the six compressed intervals absorb).
#[test]
fn a_start_later_than_the_catch_up_absorbs_keeps_the_rest_as_one_constant_lateness_through_every_wrap() {
    let trace = run(Case::new(-100.0, 10_000_000, 128, Tempo::Steady));
    assert_eq!((trace.counts.faults, trace.counts.late_runs), (0, 1), "{:?}", trace.counts);
    let lateness = trace.counts.late_run_ns;
    assert!((32_400_000..32_600_000).contains(&lateness), "the constant lateness {lateness} ns, not the measured 32.5 ms");
    let clocks = counted(&trace);
    let wraps = presented(&trace, AppliedKind::Wrap);
    assert!(wraps.len() >= 4, "{} wraps", wraps.len());
    let delay = (-100.0 * 1e6) as i64;
    for (n, &w) in wraps.iter().enumerate().filter(|(n, _)| 96 * (n + 1) < clocks.len()) {
        let (late, wrap) = (clocks[96 * (n + 1)].at as i64 - (w as i64 + delay), n + 1);
        assert!(
            (lateness as i64..=lateness as i64 + FRAME_NS).contains(&late),
            "wrap {wrap}: bar-line Clock {late} ns after the wrap plus the Delay"
        );
    }
    for c in &clocks[96..] {
        assert_eq!(c.at, c.deadline + lateness, "a Clock from the first wrap on not at its deadline plus the constant lateness: {c:?}");
    }
}

/// What reaches the worker inside the contradiction window.
#[derive(Clone, Copy, Debug)]
enum Event {
    /// A playing locate to bar 1, beat 3 (a jump: it cannot be predicted).
    Jump,
    /// The loop end moved a bar later (the playhead runs on past the old end).
    LoopEdit,
    /// Cycle off.
    CycleOff,
    /// Stop.
    Stop,
    /// One tempo step (119 BPM, the cycle kept on its bars), as a drag publishes it.
    TempoStep,
}

impl Event {
    fn action(self) -> Action {
        match self {
            Self::Jump => Action::Locate(48_000),
            Self::LoopEdit => Action::SetLoop(Some(Range { start: 0, end: 288_000 })),
            Self::CycleOff => Action::SetLoop(None),
            Self::Stop => Action::Stop,
            Self::TempoStep => Action::Tempo { bpm: 119.0, cycle_bars: Some((0, 2)) },
        }
    }

    fn kind(self) -> AppliedKind {
        match self {
            Self::Jump => AppliedKind::Locate,
            Self::LoopEdit | Self::CycleOff => AppliedKind::Loop,
            Self::Stop => AppliedKind::Stop,
            Self::TempoStep => AppliedKind::Tempo,
        }
    }
}

/// The window fixtures' Delay: -100 ms against a 0.7 ms lead, so up to four Clocks of the next lap
/// (120 BPM, a 20.8 ms period) are out before the wrap's record arrives.
const WINDOW_DELAY_MS: f64 = -100.0;
const PERIOD_NS: f64 = 20_833_333.333;

/// A two-bar cycle from bar 1 at 120 BPM, played from beat 2 (the device starts on time at bar 2,
/// so no start lateness is in play), Delay [`WINDOW_DELAY_MS`], lead 0.7 ms, 128-frame callbacks;
/// `event` sent `before` frames before the first wrap is rendered.
fn window(event: Event, before: u64) -> Trace {
    let looped = Some(Range { start: 0, end: 192_000 });
    let script = [(0, Action::Play { from: 24_000, looped }), (168_000 - before, event.action())];
    let timing = Timing { block: 128, latency: 700_000, hold: None, wake: None, ..Timing::default() };
    run_timed(Session::default(), pattern(WINDOW_DELAY_MS), &script, 168_000 + 96_000 * 3, 0, timing)
}

/// What the device received around `event` in a window trace: the record's read time and
/// presentation, and how many Clocks of the next lap (deadlines at or after the wrap's presentation
/// plus the Delay, as predicted) went out before it was read.
fn ahead(trace: &Trace, event: Event) -> (u64, u64, usize) {
    let delay = (WINDOW_DELAY_MS * 1e6) as i64;
    let read = trace.reads.iter().find(|r| r.kind == event.kind()).unwrap_or_else(|| panic!("{event:?} read"));
    let host = read.host_ns.unwrap();
    // The wrap the event preempted: the old lap's end, presented one bar and three beats after the
    // first Start record's presentation.
    let start = trace.records.iter().find(|r| r.3 == AppliedKind::Start).unwrap().0;
    let wrap = start + 168_000 * 62_500 / 3;
    let sent = counted(trace).iter().filter(|c| c.at <= read.at && c.deadline as i64 >= wrap as i64 + delay - FRAME_NS).count();
    (read.at, host, sent)
}

/// The window rule for `event` after `j` Clocks of the next lap went out: no fault; the pulse count
/// equals transit's crossings from the device's start (the bar-2 Clock) through a boundary well
/// after the event (a Stop: no Clock after it is read, and the device got exactly the crossings
/// before the Stop plus those sent ahead of it); no two Clocks closer than half a period less a
/// frame, none further apart than one period plus the Delay (main's first interval at a late carry
/// is at most that); and from four periods after the read on, every Clock sent at its deadline and
/// on a crossing of transit's.
fn check_window(event: Event, before: u64, j: usize) {
    let what = format!("{event:?} {before} frames before the wrap");
    let trace = window(event, before);
    assert_eq!(trace.counts.faults, 0, "{what}: {:?}", trace.counts);
    let (read, host, sent_ahead) = ahead(&trace, event);
    assert_eq!(sent_ahead, j, "{what}: Clocks of the next lap out before the record was read (the fixture's window)");
    let delay = (WINDOW_DELAY_MS * 1e6) as i64;
    // The running Clocks: from the device's Start to its Stop, if one went (idle Clock follows it).
    let first = trace.sent.iter().position(|s| s.message == Message::Start).expect("a Start");
    let stop = trace.sent.iter().position(|s| s.message == Message::Stop).unwrap_or(trace.sent.len());
    let clocks: Vec<Sent> = trace.sent[first..stop].iter().filter(|s| s.message == Message::Clock).copied().collect();
    let at = |c: &Sent| (c.deadline as i64 - delay) as u64;
    let device_start = at(&clocks[0]);
    let intervals: Vec<u64> = clocks.windows(2).map(|w| w[1].at - w[0].at).collect();
    let short = intervals.iter().copied().min().unwrap();
    let long = intervals.iter().copied().max().unwrap();
    assert!(short as f64 >= PERIOD_NS / 2.0 - FRAME_NS as f64, "{what}: an interval of {short} ns");
    assert!(long as f64 <= PERIOD_NS - delay as f64 + FRAME_NS as f64, "{what}: an interval of {long} ns");
    if let Event::Stop = event {
        assert!(clocks.iter().all(|c| c.at <= read), "{what}: a running Clock after the Stop was read");
        assert!(stop < trace.sent.len() && trace.sent[stop].at == read, "{what}: the Stop goes when it is read");
        let before_stop = expected_crossings(&trace, host).into_iter().filter(|&e| e + 1_000_000 >= device_start).count();
        let beyond = clocks.iter().filter(|c| at(c) >= host).count();
        assert_eq!(clocks.len(), before_stop + beyond, "{what}: the crossings before the Stop and those sent ahead of it");
        let old_lap_ahead = beyond - j;
        assert!(old_lap_ahead <= 5, "{what}: {old_lap_ahead} old-lap Clocks ahead of the Stop");
        return;
    }
    // A boundary clear of every crossing, two bars after the event.
    let horizon = host + 4_000_000_000;
    let expected: Vec<u64> = expected_crossings(&trace, horizon).into_iter().filter(|&e| e + 1_000_000 >= device_start).collect();
    let mut until = horizon - 1_000_000_000;
    while expected.iter().any(|&e| e.abs_diff(until) <= 2_000_000) {
        until += 1_000_000;
    }
    // A jump: the old lap's crossings presented after the locate's frame, already sent ahead of it
    // under the Delay, stand as on main (a jump never cancels clocks of a played span).
    let wrap = trace.records.iter().find(|r| r.3 == AppliedKind::Start).unwrap().0 + 168_000 * 62_500 / 3;
    let old_ahead = match event {
        Event::Jump => clocks.iter().filter(|c| c.at < read && at(c) >= host && at(c) < wrap).count(),
        _ => 0,
    };
    let want = expected.iter().filter(|&&e| e < until).count() + old_ahead;
    let got = clocks.iter().filter(|c| at(c) < until).count();
    assert_eq!(got, want, "{what}: Clocks against transit's crossings through {until}");
    let settled = read + (4.0 * PERIOD_NS) as u64;
    // A jump cannot be predicted: its located crossing is already past when its record is read,
    // and the carried run keeps the lateness it grew there (ADR 0043 amendment 2026-12-09 (2),
    // item 3, "At a discontinuity with no transport byte"), as on main: one constant lateness,
    // counted. Every other event: on the deadlines.
    let lateness = match event {
        Event::Jump => {
            assert_eq!(trace.counts.late_runs, 1, "{what}: the jump's lateness counted once");
            trace.counts.late_run_ns
        }
        _ => 0,
    };
    for c in clocks.iter().filter(|c| c.at >= settled && at(c) < until) {
        assert_eq!(c.at, c.deadline + lateness, "{what}: a Clock off its deadline after the window: {c:?}");
        let on = expected.iter().any(|&e| e.abs_diff(at(c)) <= 1_000_000);
        assert!(on, "{what}: a Clock off transit's crossings: {c:?}");
    }
}

/// Every message from the first Stop on: (message, deadline, send).
fn after_the_stop(trace: &Trace) -> Vec<(Message, u64, u64)> {
    let from = trace.sent.iter().position(|s| s.message == Message::Stop).expect("a Stop");
    trace.sent[from..].iter().map(|s| (s.message, s.deadline, s.at)).collect()
}

/// Review of the contained fix, B1: the window fixture's one-pulse locate (one Clock of the next lap
/// out when it is read, so one crossing is still to be skipped), then Stop before that skip is
/// taken, then Play again, from the bar line and from beat 2 (the device waits for bar 2 with a
/// running clock). The next Start resets the device: from the Stop on, the device receives what main
/// sends for the same history (the same history with no prediction), every Clock at the same
/// deadline and send, none lost to a skip left over from the play before. Compared for three
/// seconds of the fresh play, before its first wrap (where main, unlike the fix, goes late by the
/// Delay). Idle clock is off, so every message after the Stop is the fresh play's (the idle grid
/// after a jump in the window is seeded from the jump's grown lateness, which the predicted Clock
/// that stands changes by a fraction of a millisecond: contract 3, not this rule).
#[test]
fn a_stop_and_a_fresh_play_after_a_locate_in_the_window_lose_no_clock() {
    let looped = Some(Range { start: 0, end: 192_000 });
    for from in [0, 24_000] {
        let script = [
            (0, Action::Play { from: 24_000, looped }),
            (168_000 - 4_320, Action::Locate(48_000)),
            (165_760, Action::Stop),
            (165_760 + 48_000, Action::Play { from, looped }),
        ];
        let timing = Timing { block: 128, latency: 700_000, hold: None, wake: None, ..Timing::default() };
        let config = PortConfig { idle_clock: false, ..pattern(WINDOW_DELAY_MS) };
        let run = |predict| run_ports(Session::default(), &[config], predict, &script, 165_760 + 48_000 * 4, 0, timing).remove(0);
        let (fixed, main) = (run(true), run(false));
        assert_eq!(ahead(&fixed, Event::Jump).2, 1, "one Clock of the next lap out before the locate was read (the review's history)");
        assert_eq!((fixed.counts.faults, main.counts.faults), (0, 0));
        let (got, want) = (after_the_stop(&fixed), after_the_stop(&main));
        let clocks = |v: &[(Message, u64, u64)]| v.iter().filter(|m| m.0 == Message::Clock).count();
        assert_eq!(clocks(&got), clocks(&want), "fresh play from {from}: the Clock count from the Stop on against main's");
        assert_eq!(got, want, "fresh play from {from}: every message from the Stop on (message, deadline, send) against main's");
    }
}

/// Each event kind after 1, 2 and 4 Clocks of the next lap went out (the record presented 90, 70
/// and 25 ms before the wrap).
#[test]
fn a_record_after_clocks_of_the_next_lap_went_out_keeps_the_pulse_count_and_returns_to_the_grid() {
    for event in [Event::Jump, Event::LoopEdit, Event::CycleOff, Event::Stop, Event::TempoStep] {
        for (before, j) in [(4_320, 1), (3_360, 2), (1_200, 4)] {
            check_window(event, before, j);
        }
    }
}
