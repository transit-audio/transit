//! Sync output with a cycle range, end to end (issue 733): the real callback publishes the applied
//! records of Play into a cycle range, cycle wraps and a cycle switched on while playing; the real
//! transport sender schedules and dispatches them as the output worker would (each record observed
//! a fixed output latency before the frame it describes is presented, every due message sent at its
//! deadline); and two receiver models (song-position style and pattern style) say which step a
//! receiver plays and when. Time is injected throughout: no device, no wall clock.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::tests::{drained, fill};
use super::*;
use crate::player::MidiGuardUpdate;
use crate::player::audio::{Audio, Command};
use crate::player::midi_out::sync::{Message, Outcome, PortConfig, Sender};
use transit_model::Session;
use transit_time::{Range, Samples, TempoMap};

/// A record reaches the worker this long before the frame it describes is presented (an output
/// latency of about 7 ms plus one 128-frame block at 48 kHz).
const LATENCY: u64 = 10_000_000;
/// Samples per sixteenth and per bar at 120 BPM, 48 kHz, 4/4.
pub(super) const SIXTEENTH: Samples = 6_000;
pub(super) const BAR: Samples = 96_000;
/// The start of bar 34 (Song Position 528).
pub(super) const BAR_34: Samples = 33 * BAR;
/// One MIDI clock period at 120 BPM, nanoseconds.
const PULSE: f64 = 20_833_333.333;

/// What the scenario does on the transport.
#[derive(Clone, Copy, Debug)]
pub(super) enum Action {
    /// Play from `from`, looping `looped`.
    Play { from: Samples, looped: Option<Range> },
    /// Retarget the loop of the running transport.
    SetLoop(Option<Range>),
    /// A tempo edit while playing, as the tempo field makes it: the session's tempo at tick 0 set to
    /// `bpm` (a new session for the Player), then the cycle kept on its bars (`event.tempo` retimes
    /// the loop range) sent as the running loop.
    Tempo { bpm: f64, cycle_bars: Option<(i64, i64)> },
}

/// One message on the wire: when it went out, its deadline, and the message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Sent {
    pub(super) at: u64,
    pub(super) deadline: u64,
    pub(super) message: Message,
}

/// A trace: every message sent, the deadline of the first Start record's position (the grid's
/// origin), and that position.
pub(super) struct Trace {
    pub(super) sent: Vec<Sent>,
    pub(super) origin_ns: u64,
    pub(super) origin: Samples,
    /// Every record but spans: its presentation, position (fractional) and its plan's tempo map.
    pub(super) records: Vec<(u64, f64, std::sync::Arc<TempoMap>, AppliedKind, bool)>,
    /// The port's preparation gaps (dropped runs and skipped crossings included).
    pub(super) gaps: u64,
}

/// A device clock fit through `frame`: observations every 4 ms (192 frames) on the exact nominal
/// line `1 s + frame / 48 kHz`, the last at or after `frame`, the map read at that observation.
fn clock_through(audio: &mut Audio, frame: u64) {
    use crate::device_clock::{ClockFitter, Observation, Quality, Stamp};
    let key = audio.transport.clock_key;
    let mut fitter = ClockFitter::new(key);
    // At least 31 observations (the fit needs a window), so near frame 0 the last one is later.
    let last = (frame / 192 + 1).max(30);
    for i in last.saturating_sub(30)..=last {
        let ns = i * 4_000_000;
        let _ = fitter.observe(Observation {
            key,
            first_frame: i * 192,
            frames: 192,
            nominal_rate: 48_000,
            stamp: Stamp {
                host_callback_ns: 1_000_000_000 + ns,
                backend_callback_ns: ns as i64,
                backend_frame_ns: ns as i64,
                quality: Quality::BackendEstimate,
                offset_uncertainty_ns: None,
            },
        });
    }
    audio.transport.clock_map = Some(fitter.map().unwrap());
    audio.transport.clock_now = Some(1_000_000_000 + last * 4_000_000);
}

/// The host time presenting output frame `frame` (the fixture's exact line).
fn host_of(frame: u64) -> u64 {
    1_000_000_000 + (frame * 62_500).div_ceil(3)
}

/// Run `script` (each action at the output frame offset, relative to the frame where the trace
/// starts) for `frames` output frames in 128-frame blocks on a port configured `config`, with idle
/// clock at 120 BPM going for a second before anything happens.
pub(super) fn run(config: PortConfig, script: &[(u64, Action)], frames: u64) -> Trace {
    run_session(Session::default(), config, script, frames)
}

/// [`run`] on `session`; each record is scheduled with the tempo map of its own plan.
pub(super) fn run_session(session: Session, config: PortConfig, script: &[(u64, Action)], frames: u64) -> Trace {
    let mut session = session;
    let mut maps: std::collections::HashMap<transit_mix::PlanGeneration, std::sync::Arc<TempoMap>> = std::collections::HashMap::new();
    let mut records = Vec::new();
    let (control, mut audio, _shared) = super::super::tests::fixture_session(48_000, std::sync::Arc::new(session.clone()));
    let (publisher, mut consumer) = channel(1);
    audio.set_applied(publisher);
    clock_through(&mut audio, 0);
    fill(&mut audio, 128);
    let mut control = control;
    control.service(&mut super::super::tests::make);

    let mut sender = Sender::new(1, 64);
    let port = sender.add_port().unwrap();
    sender.set_open(port, true);
    sender.configure(port, config);
    let request = sender.guard_request();
    sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    sender.bind(consumer.runtime(), consumer.watch());

    let base = audio.transport.timeline.next_output();
    let mut now = host_of(base).saturating_sub(1_000_000_000);
    sender.set_idle_tempo(session.tempo.tempo_at_tick(0), now);
    let mut sent = Vec::new();
    let mut origin = None;
    let mut script = script.iter().copied().peekable();
    let advance = |sender: &mut Sender, now: &mut u64, until: u64, sent: &mut Vec<Sent>| {
        loop {
            let next = sender.next_deadline().map_or(u64::MAX, |d| d.max(*now));
            if next > until {
                break;
            }
            *now = next;
            let at = *now;
            sender.dispatch(at, &mut |w| {
                sent.push(Sent { at, deadline: w.deadline_ns, message: w.message });
                Outcome::Sent
            });
        }
        *now = (*now).max(until);
    };
    let mut done = 0;
    while done < frames {
        let frame = audio.transport.timeline.next_output();
        while let Some(&(offset, action)) = script.peek() {
            if base + offset > frame {
                break;
            }
            script.next();
            // The command is sent when the frame it is due at is about to be rendered: the worker is
            // then one latency before that frame's presentation.
            advance(&mut sender, &mut now, host_of(frame).saturating_sub(LATENCY), &mut sent);
            match action {
                Action::Play { from, looped } => drop(control.send_action(Command::Play { from, end: None, looped }, true).unwrap()),
                Action::SetLoop(looped) => drop(control.send_action(Command::SetLoop(looped), false).unwrap()),
                Action::Tempo { bpm, cycle_bars } => {
                    session.tempo.set_tempo(0, bpm).unwrap();
                    let _ = control.request(std::sync::Arc::new(session.clone()), None).unwrap();
                    if let Some((first, last)) = cycle_bars {
                        let at = |bar: i64| session.tempo.tick_to_samples(bar * 4 * transit_time::TICKS_PER_QUARTER, session.sample_rate);
                        let _ = control.send_action(Command::SetLoop(Some(Range { start: at(first), end: at(last) })), false).unwrap();
                    }
                }
            }
        }
        clock_through(&mut audio, frame);
        fill(&mut audio, 128);
        control.service(&mut super::super::tests::make);
        let engine = audio.plans.engine();
        maps.entry(engine.active().generation).or_insert_with(|| std::sync::Arc::new(engine.session().tempo.clone()));
        for e in drained(&mut consumer) {
            // A stopped clock observation describes no transport change and the sender reads no map
            // for it (it may name the plan before the first adoption): any map serves.
            let map = match maps.get(&e.plan) {
                Some(map) => std::sync::Arc::clone(map),
                None if e.kind == AppliedKind::Span && !e.playing => std::sync::Arc::new(session.tempo.clone()),
                None => panic!("the plan's map: {:?}", e.plan),
            };
            if e.kind != AppliedKind::Span
                && let Some(host) = e.host_ns
            {
                let p = e.position;
                let fraction = if p.denominator == 0 { 0.0 } else { p.fraction as f64 / p.denominator as f64 };
                records.push((host, p.sample as f64 + fraction, std::sync::Arc::clone(&map), e.kind, e.settled));
            }
            let arrival = e.host_ns.map_or(now, |h| h.saturating_sub(LATENCY));
            advance(&mut sender, &mut now, arrival, &mut sent);
            if origin.is_none() && e.kind == AppliedKind::Start {
                origin = Some((e.host_ns.unwrap(), e.position.sample, e.compensation));
            }
            sender.observe(&e, &map, e.plan, now);
        }
        done += 128;
    }
    let end = host_of(base + frames);
    advance(&mut sender, &mut now, end, &mut sent);
    let (host, position, compensation) = origin.expect("a Start record");
    assert_eq!(compensation, 0, "the fixture plan has no delay compensation");
    let gaps = sender.counts(port).gaps;
    control.retire(audio.plans, audio.actions);
    Trace { sent, origin_ns: host, origin: position, records, gaps }
}

/// What a receiver does: the step (sixteenth, counted from bar 1) it plays and when.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Step {
    pub(super) at: u64,
    pub(super) sixteenth: i64,
}

/// A song-position-style receiver: Song Position sets its position while stopped, Start sets it to
/// zero, Continue resumes from it; while running each Clock plays the position it is at (a step
/// when on a sixteenth) and then advances one pulse; Stop stops it; a Clock while stopped does
/// nothing. `pattern`: a pattern-style receiver, which ignores Song Position.
pub(super) fn receive(sent: &[Sent], pattern: bool) -> (Vec<Step>, Vec<(u64, &'static str)>) {
    let (mut pulse, mut running) = (0i64, false);
    let (mut steps, mut transport) = (Vec::new(), Vec::new());
    for s in sent {
        match s.message {
            Message::SongPosition(n) if !running && !pattern => pulse = i64::from(n) * 6,
            Message::SongPosition(_) => {}
            Message::Start => {
                pulse = 0;
                running = true;
                transport.push((s.at, "start"));
            }
            Message::Continue => {
                running = true;
                transport.push((s.at, "continue"));
            }
            Message::Stop => {
                running = false;
                transport.push((s.at, "stop"));
            }
            Message::Clock if running => {
                if pulse % 6 == 0 {
                    steps.push(Step { at: s.at, sixteenth: pulse / 6 });
                }
                pulse += 1;
            }
            Message::Clock => {}
        }
    }
    (steps, transport)
}

/// The trace as text: each transport message and the clocks around it, times in ms from the
/// grid's origin and in pulses, and each receiver's steps against transit's sixteenth then.
pub(super) fn render(name: &str, trace: &Trace, looped: Option<Range>) -> String {
    use std::fmt::Write;
    let rel = |t: u64| (t as f64 - trace.origin_ns as f64) / 1e6;
    let n0 = trace.origin / SIXTEENTH;
    let mut out = format!("== {name}: origin sixteenth {n0} (sample {}), grid origin at 0.000 ms\n", trace.origin);
    let mut clocks = 0;
    let mut last_clock: Option<u64> = None;
    for s in &trace.sent {
        if s.message == Message::Clock {
            clocks += 1;
            last_clock = Some(s.at);
            continue;
        }
        let _ = writeln!(
            out,
            "  {:>10.3} ms ({:>7.2} pulses) {:?}{} [{} F8 before, last F8 at {}]",
            rel(s.at),
            rel(s.at) * 1e6 / PULSE,
            s.message,
            if s.at > s.deadline { " LATE" } else { "" },
            clocks,
            last_clock.map_or("-".into(), |t| format!("{:.3} ms", rel(t))),
        );
    }
    // The first clocks after each Start or Continue.
    for (i, s) in trace.sent.iter().enumerate() {
        if matches!(s.message, Message::Start | Message::Continue) {
            let next: Vec<String> =
                trace.sent[i + 1..].iter().filter(|c| c.message == Message::Clock).take(3).map(|c| format!("{:.3}", rel(c.at))).collect();
            let _ = writeln!(out, "  after {:?} at {:.3} ms: first F8 at {} ms", s.message, rel(s.at), next.join(", "));
        }
    }
    let transit = |t: u64| {
        // Transit's sixteenth presented at t (on the grid: origin plus 125 ms a sixteenth), folded
        // into the loop once the playhead reaches its end.
        let k = ((t as f64 - trace.origin_ns as f64) / 125e6).round() as i64;
        let s = trace.origin + k * SIXTEENTH;
        match looped {
            Some(r) if trace.origin < r.end && s >= r.end => (r.start + (s - r.end).rem_euclid(r.end - r.start)) / SIXTEENTH,
            _ => s / SIXTEENTH,
        }
    };
    for (label, pattern) in [("song-position receiver", false), ("pattern receiver", true)] {
        let (steps, transport) = receive(&trace.sent, pattern);
        let _ = writeln!(out, "  {label}: transport {:?}", transport.iter().map(|(t, m)| format!("{m}@{:.1}", rel(*t))).collect::<Vec<_>>());
        let shown: Vec<String> = steps
            .iter()
            .take(40)
            .map(|s| {
                let step = if pattern { (s.sixteenth).rem_euclid(16) + 1 } else { s.sixteenth };
                format!("{}@{:.1}(transit {})", step, rel(s.at), transit(s.at))
            })
            .collect();
        let _ = writeln!(out, "    steps: {}", shown.join(" "));
    }
    out
}

fn config(song_position: bool) -> PortConfig {
    PortConfig { transport: true, song_position, clock: true, idle_clock: true, output_delay_ms: 0.0 }
}

/// Every scenario of the hunt, printed (run with `--nocapture` to read them).
#[test]
fn print_every_loop_trace() {
    let one_bar = Range { start: BAR_34, end: BAR_34 + BAR };
    let off_bar = Range { start: BAR_34 + 3_000, end: BAR_34 + BAR + 3_000 };
    let mut text = String::new();
    for song in [true, false] {
        let mode = if song { "SPP" } else { "Pattern" };
        let cases: Vec<(&str, Vec<(u64, Action)>, Option<Range>)> = vec![
            ("play at the cycle start (bar line), 3 laps", vec![(0, Action::Play { from: BAR_34, looped: Some(one_bar) })], Some(one_bar)),
            ("play inside the cycle (sixteenth 5)", vec![(0, Action::Play { from: BAR_34 + 4 * SIXTEENTH, looped: Some(one_bar) })], Some(one_bar)),
            ("play one bar before the cycle", vec![(0, Action::Play { from: BAR_34 - BAR, looped: Some(one_bar) })], Some(one_bar)),
            ("play at a cycle start off the bar lines", vec![(0, Action::Play { from: off_bar.start, looped: Some(off_bar) })], Some(off_bar)),
            ("play without a cycle (control)", vec![(0, Action::Play { from: BAR_34, looped: None })], None),
            (
                "cycle on while playing, playhead inside",
                vec![(0, Action::Play { from: BAR_34, looped: None }), (36_000, Action::SetLoop(Some(one_bar)))],
                Some(one_bar),
            ),
            (
                "cycle on while playing, playhead before it",
                vec![(0, Action::Play { from: BAR_34 - BAR, looped: None }), (36_000, Action::SetLoop(Some(one_bar)))],
                Some(one_bar),
            ),
        ];
        for (name, script, len) in cases {
            let trace = run(config(song), &script, 4 * BAR as u64);
            text.push_str(&render(&format!("{mode}: {name}"), &trace, len));
        }
    }
    println!("{text}");
}

/// The transport messages of a trace (everything but Clock), with their send times.
fn transport(trace: &Trace) -> Vec<(u64, Message)> {
    trace.sent.iter().filter(|s| s.message != Message::Clock).map(|s| (s.at, s.message)).collect()
}

/// Play from stopped at a one-bar cycle's start on bar 34, as on the hardware: with Song Position
/// the receiver gets Song Position 528 and Continue together, then the first Clock exactly at the
/// named sixteenth's crossing (the position's own deadline), no Clock between them, and nothing
/// else until the first wrap a bar later (no Stop after the start, no gap in the clock). A
/// song-position receiver and a pattern receiver both play step 1 on transit's bar line and every
/// sixteenth of the first lap on transit's grid. With Song Position off, Start alone, then the
/// same first Clock.
#[test]
fn a_start_into_a_cycle_is_one_ordered_start_on_the_grid_until_the_first_wrap() {
    let one_bar = Range { start: BAR_34, end: BAR_34 + BAR };
    for song in [true, false] {
        let trace = run(config(song), &[(0, Action::Play { from: BAR_34, looped: Some(one_bar) })], 2 * BAR as u64);
        let messages = transport(&trace);
        let start: &[Message] = if song { &[Message::SongPosition(528), Message::Continue] } else { &[Message::Start] };
        let lap = 2_000_000_000;
        let first_lap: Vec<_> = messages.iter().filter(|(at, _)| *at < trace.origin_ns + lap).collect();
        assert_eq!(first_lap.iter().map(|(_, m)| *m).collect::<Vec<_>>(), start, "{messages:?}");
        assert!(first_lap.iter().all(|(at, _)| *at == first_lap[0].0), "sent together: {first_lap:?}");
        let sent_at = first_lap[0].0;
        let clocks: Vec<u64> = trace.sent.iter().filter(|s| s.message == Message::Clock && s.at > sent_at).map(|s| s.at).collect();
        assert_eq!(clocks[0], trace.origin_ns, "the first Clock is the named position's crossing");
        // Every running Clock of the first lap on its crossing: no gap, no catch-up.
        for (k, at) in clocks.iter().take(95).enumerate() {
            let crossing = trace.origin_ns + (k as u64 * 1_000_000_000).div_ceil(48);
            assert!(at.abs_diff(crossing) <= 1, "Clock {k} at {at}, crossing {crossing}");
        }
        for pattern in [false, true] {
            let (steps, _) = receive(&trace.sent, pattern);
            for (k, step) in steps.iter().take(16).enumerate() {
                // Start (Song Position off) means song zero to a song-position receiver too (Pattern mode).
                let expected = if pattern || !song { k as i64 } else { 528 + k as i64 };
                assert_eq!(step.sixteenth, expected, "receiver (pattern {pattern}) step {k}");
                assert!(step.at.abs_diff(trace.origin_ns + k as u64 * 125_000_000) <= 1, "{step:?} off transit's grid");
            }
        }
    }
}

/// Transit's musical position, in clock pulses from bar 1, presented at host time `t` (from the
/// latest record at or before it, through that record's plan's tempo map).
fn transit_pulse(trace: &Trace, t: u64) -> Option<f64> {
    let (host, position, map, ..) = trace.records.iter().rev().find(|(host, ..)| *host <= t)?;
    let s = position + (t - host) as f64 * 48_000.0 / 1e9;
    Some(map.samples_to_ticks_f(s.floor() as Samples, transit_time::SampleRate::new(48_000).unwrap()) / 40.0)
}

/// The tempo-scroll report: a four-bar cycle from bar 1 at 60 BPM, Pattern (Song Position off),
/// Clock and Idle clock on, Delay -2 ms; 5 s in, the tempo is scrolled up 1 BPM every 50 ms to
/// 90 BPM (each edit a new session and the cycle kept on its bars), then several quiet laps. For
/// each quarter of the pattern receiver (counting pulses from its last Start): its pulse, transit's
/// pulse within the lap at that Clock's presentation, and how far the receiver is out of step.
#[test]
fn print_the_tempo_scroll_trace() {
    let scroll: Vec<(u64, f64)> = (61..=90).enumerate().map(|(i, bpm)| (240_000 + i as u64 * 2_400, f64::from(bpm))).collect();
    let jump = [(384_000, 120.0)];
    let mut out = tempo_case("tempo scroll 60 -> 90 BPM from 5 s", &scroll, 34 * 48_000);
    out.push_str(&tempo_case("one edit 60 -> 120 BPM at bar 3 beat 1 (8 s)", &jump, 20 * 48_000));
    println!("{out}");
}

/// Delay of the tempo cases' port, ms.
const TEMPO_DELAY_MS: f64 = -2.0;

/// A four-bar cycle from bar 1 at 60 BPM on a Pattern port (Clock, Idle clock, Delay -2 ms), with
/// `edits` (output frame, BPM) made while playing, each keeping the cycle on its bars.
fn tempo_trace(edits: &[(u64, f64)], frames: u64) -> Trace {
    tempo_trace_delayed(TEMPO_DELAY_MS, edits, frames)
}

/// [`tempo_trace`] with the port's Delay `delay_ms`.
fn tempo_trace_delayed(delay_ms: f64, edits: &[(u64, f64)], frames: u64) -> Trace {
    let mut session = Session::default();
    session.tempo.set_tempo(0, 60.0).unwrap();
    let cycle = Range { start: 0, end: session.tempo.tick_to_samples(16 * transit_time::TICKS_PER_QUARTER, session.sample_rate) };
    let mut script = vec![(0, Action::Play { from: 0, looped: Some(cycle) })];
    for &(frame, bpm) in edits {
        script.push((frame, Action::Tempo { bpm, cycle_bars: Some((0, 4)) }));
    }
    let config = PortConfig { transport: true, song_position: false, clock: true, idle_clock: true, output_delay_ms: delay_ms };
    run_session(session, config, &script, frames)
}

/// For each quarter a pattern receiver plays (counting pulses from its last Start): when its Clock
/// went out, its pulse, transit's pulse within the four-bar lap at that Clock's presentation, and
/// how far the receiver is out of step (pulses, folded into the lap), on a port with Delay
/// [`TEMPO_DELAY_MS`].
fn out_of_step(trace: &Trace) -> Vec<(u64, i64, f64, f64)> {
    out_of_step_delayed(trace, TEMPO_DELAY_MS)
}

/// [`out_of_step`] on a port with Delay `delay_ms`.
fn out_of_step_delayed(trace: &Trace, delay_ms: f64) -> Vec<(u64, i64, f64, f64)> {
    let lap = 16.0 * 24.0;
    let (mut pulse, mut running, mut out) = (0i64, false, Vec::new());
    for s in &trace.sent {
        match s.message {
            Message::Clock if running => {
                if pulse % 24 == 0 {
                    let presented = (s.deadline as i64 - (delay_ms * 1e6) as i64) as u64;
                    let transit = transit_pulse(trace, presented).map_or(f64::NAN, |p| p.rem_euclid(lap));
                    let d = (pulse as f64).rem_euclid(lap) - transit;
                    out.push((s.at, pulse, transit, d - lap * (d / lap).round()));
                }
                pulse += 1;
            }
            Message::Start => (running, pulse) = (true, 0),
            Message::Stop => running = false,
            _ => {}
        }
    }
    out
}

/// One tempo case of [`print_the_tempo_scroll_trace`].
fn tempo_case(name: &str, edits: &[(u64, f64)], frames: u64) -> String {
    use std::fmt::Write;
    let trace = tempo_trace(edits, frames);
    let rel = |t: u64| (t as f64 - trace.origin_ns as f64) / 1e6;
    let mut out = format!(
        "== {name}, 4-bar cycle from 60 BPM, Pattern, Delay {TEMPO_DELAY_MS} ms; gaps {}
",
        trace.gaps
    );
    for s in trace.sent.iter().filter(|s| s.message != Message::Clock) {
        let _ = writeln!(out, "  {:>10.1} ms {:?}{}", rel(s.at), s.message, if s.at > s.deadline { " LATE" } else { "" });
    }
    for (at, pulse, transit, off) in out_of_step(&trace) {
        let _ = writeln!(
            out,
            "  {:>10.1} ms receiver beat {:>3} (pulse {pulse:>4})  transit pulse {transit:>7.2}  receiver out of step {off:>+7.2} pulses",
            rel(at),
            pulse / 24 + 1
        );
    }
    for (h, p, m, kind, settled) in trace.records.iter().filter(|(_, _, _, kind, _)| *kind != AppliedKind::Span) {
        let _ = writeln!(out, "  record {kind:?} at {:.1} ms, position {p:.1}, {} BPM, settled {settled}", rel(*h), m.tempo_at_tick(0));
    }
    out
}

/// A tempo edit that makes the playhead reach the cycle's end (60 to 120 BPM at bar 3 beat 1 of a
/// four-bar cycle: the playhead keeps its sample, now the cycle's end): the cycle wraps at once and
/// the new plan's Basis records reach the sender before the wrap's Pattern restart was sent. The
/// restart still starts the pattern at the lap's first crossing: a pattern receiver is in step with
/// transit for the whole next lap (on f0ce829f the Basis replanned the restart from its own
/// position, a block later, so the receiver's q=0 was crossing 1 and it ran a clock behind for the
/// lap).
#[test]
fn a_plan_change_right_after_a_wrap_keeps_the_pattern_restart_on_the_laps_first_crossing() {
    let trace = tempo_trace(&[(384_000, 120.0)], 15 * 48_000);
    let kinds: Vec<AppliedKind> = trace.records.iter().map(|r| r.3).filter(|k| *k != AppliedKind::Span).collect();
    assert!(kinds.windows(2).any(|w| w == [AppliedKind::Wrap, AppliedKind::Basis]), "the plan change follows the wrap: {kinds:?}");
    let steps = out_of_step(&trace);
    assert!(steps.len() > 20, "{steps:?}");
    for (at, pulse, transit, off) in steps {
        assert!(off.abs() < 0.01, "receiver pulse {pulse} at {at}: transit at {transit}, out of step by {off} pulses");
    }
}

/// The same plan change right after a wrap, with crossing 0 of the new lap less than the minimum
/// preparation lead (5 ms) away when the Basis records reach the sender (Delay -4 ms: the lap's first
/// crossing is about 3.3 ms out when the first Basis is observed). The replanned restart is still a
/// Wrap restart, not a recovery: its first Clock is crossing 0, caught up if it is late, never
/// skipped, so the pattern receiver stays in step for the whole next lap (review R1: a replan that
/// took the restart for a recovery started the pattern at crossing 1, a clock behind).
#[test]
fn a_plan_change_under_the_preparation_lead_before_a_wraps_first_crossing_keeps_the_restart_on_it() {
    const DELAY_MS: f64 = -4.0;
    let trace = tempo_trace_delayed(DELAY_MS, &[(384_000, 120.0)], 15 * 48_000);
    let kinds: Vec<AppliedKind> = trace.records.iter().map(|r| r.3).filter(|k| *k != AppliedKind::Span).collect();
    let wrap = kinds.windows(2).position(|w| w == [AppliedKind::Wrap, AppliedKind::Basis]);
    assert!(wrap.is_some(), "the plan change follows the wrap: {kinds:?}");
    // The lap's first crossing is the wrap record's presentation; the first Basis is observed one
    // output latency before its own presentation, and crossing 0 (its deadline the presentation plus
    // the Delay) is then under 5 ms away.
    let records: Vec<_> = trace.records.iter().filter(|r| r.3 != AppliedKind::Span).collect();
    let wrap = wrap.unwrap();
    let (crossing0, basis) = (records[wrap].0 as i64 + (DELAY_MS * 1e6) as i64, records[wrap + 1].0 as i64 - LATENCY as i64);
    let ahead = crossing0 - basis;
    assert!((0..5_000_000).contains(&ahead), "crossing 0 is {ahead} ns ahead of the Basis");
    let steps = out_of_step_delayed(&trace, DELAY_MS);
    assert!(steps.len() > 20, "{steps:?}");
    for (at, pulse, transit, off) in steps {
        assert!(off.abs() < 0.01, "receiver pulse {pulse} at {at}: transit at {transit}, out of step by {off} pulses");
    }
}
