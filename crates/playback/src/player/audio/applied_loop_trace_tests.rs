//! Sync output with a cycle range, end to end (issue 733): the real callback publishes the applied
//! records of Play into a cycle range, cycle wraps and a cycle switched on while playing; the real
//! transport sender schedules and dispatches them as the output worker would (each record observed
//! a fixed output latency before the frame it describes is presented, every due message sent at its
//! deadline); and two receiver models (song-position style and pattern style) say which step a
//! receiver plays and when. Time is injected throughout: no device, no wall clock.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::tests::drained;
use super::*;
use crate::player::MidiGuardUpdate;
use crate::player::audio::{Audio, Command};
use crate::player::midi_out::sync::{Message, Outcome, PortConfig, Sender};
use transit_model::Session;
use transit_time::{Range, Samples, TempoMap};

/// A record reaches the worker this long before the frame it describes is presented (an output
/// latency of about 7 ms plus one 128-frame block at 48 kHz).
pub(super) const LATENCY: u64 = 10_000_000;
/// Samples per sixteenth and per bar at 120 BPM, 48 kHz, 4/4.
pub(super) const SIXTEENTH: Samples = 6_000;
pub(super) const BAR: Samples = 96_000;
/// The start of bar 34 (Song Position 528).
pub(super) const BAR_34: Samples = 33 * BAR;
/// One MIDI clock period at 120 BPM, nanoseconds.
pub(super) const PULSE: f64 = 20_833_333.333;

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
    /// A tempo change at model tick `tick` (a new session for the Player), the loop left as it is.
    TempoAt { tick: i64, bpm: f64 },
    /// A playing locate (or a stopped one) to the sample.
    Locate(Samples),
    /// Stop.
    Stop,
}

/// One message on the wire: when it went out, its deadline, and the message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Sent {
    pub(super) at: u64,
    pub(super) deadline: u64,
    pub(super) message: Message,
    /// Reported late (its deadline had passed when it was scheduled or dispatched; a message
    /// scheduled late carries the time it was scheduled as its deadline).
    pub(super) late: bool,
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
    /// The port's counts at the end.
    pub(super) counts: crate::player::midi_out::sync::Counts,
    /// Every record the worker observed, in order, with the time it was read.
    pub(super) reads: Vec<Read>,
    /// Every output frame whose left sample is not silent, with that sample.
    pub(super) heard: Vec<(u64, f32)>,
}

/// The fixture device's presentation line: its rate and a constant presentation offset (an output
/// latency the device reports, shifting every frame's presentation alike) and its drift (the device
/// clock running `drift_ppm` parts per million slow, positive, or fast, negative, against host time
/// at its nominal rate, so the fitted map is not the nominal one). The default is the historical
/// line `1 s + frame / 48 kHz`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Line {
    pub(super) rate: u32,
    pub(super) offset_ns: u64,
    pub(super) drift_ppm: i64,
}

impl Default for Line {
    fn default() -> Self {
        Self { rate: 48_000, offset_ns: 0, drift_ppm: 0 }
    }
}

impl Line {
    /// Frames per observation: 4 ms when a whole number of frames (192 at 48 kHz, as before),
    /// else 10 ms (441 at 44.1 kHz).
    fn period(self) -> (u64, u64) {
        if self.rate.is_multiple_of(250) { (u64::from(self.rate) / 250, 4_000_000) } else { (u64::from(self.rate) / 100, 10_000_000) }
    }

    /// The host time presenting output frame `frame`.
    pub(super) fn host_of(self, frame: u64) -> u64 {
        let num = i128::from(frame) * 1_000_000_000 * (1_000_000 + i128::from(self.drift_ppm));
        let den = i128::from(self.rate) * 1_000_000;
        1_000_000_000 + self.offset_ns + u64::try_from((num + den - 1).div_euclid(den)).unwrap()
    }

    /// The host time presenting the fractional output frame `frame`, unrounded.
    pub(super) fn host_at(self, frame: f64) -> f64 {
        1e9 + self.offset_ns as f64 + frame * 1e9 * (1.0 + self.drift_ppm as f64 * 1e-6) / f64::from(self.rate)
    }

    /// `ns` of nominal time as the drifting device clock's host time.
    fn drifted(self, ns: u64) -> u64 {
        u64::try_from(i128::from(ns) * (1_000_000 + i128::from(self.drift_ppm)) / 1_000_000).unwrap()
    }
}

/// A device clock fit through `frame` on `line`: observations every period on the exact nominal
/// line, the last at or after `frame`, the map read at that observation.
fn clock_through_on(audio: &mut Audio, frame: u64, line: Line) {
    use crate::device_clock::{ClockFitter, Observation, Quality, Stamp};
    let key = audio.transport.clock_key;
    let mut fitter = ClockFitter::new(key);
    let (frames, step) = line.period();
    // At least 31 observations (the fit needs a window), so near frame 0 the last one is later.
    let last = (frame / frames + 1).max(30);
    for i in last.saturating_sub(30)..=last {
        let ns = line.drifted(i * step);
        let _ = fitter.observe(Observation {
            key,
            first_frame: i * frames,
            frames: frames as u32,
            nominal_rate: line.rate,
            stamp: Stamp {
                host_callback_ns: 1_000_000_000 + line.offset_ns + ns,
                backend_callback_ns: ns as i64,
                backend_frame_ns: ns as i64,
                quality: Quality::BackendEstimate,
                offset_uncertainty_ns: None,
                discontinuity: false,
            },
        });
    }
    audio.transport.clock_map = Some(fitter.map().unwrap());
    audio.transport.clock_now = Some(1_000_000_000 + line.offset_ns + line.drifted(last * step));
}

/// The host time presenting output frame `frame` (the fixture's default line).
pub(super) fn host_of(frame: u64) -> u64 {
    Line::default().host_of(frame)
}

/// Run `script` (each action at the output frame offset, relative to the frame where the trace
/// starts) for `frames` output frames in 128-frame blocks on a port configured `config`, with idle
/// clock at 120 BPM going for a second before anything happens.
pub(super) fn run(config: PortConfig, script: &[(u64, Action)], frames: u64) -> Trace {
    run_session(Session::default(), config, script, frames)
}

/// [`run`] on `session`; each record is scheduled with the tempo map of its own plan.
pub(super) fn run_session(session: Session, config: PortConfig, script: &[(u64, Action)], frames: u64) -> Trace {
    run_compensated(session, config, script, frames, 0)
}

/// [`run_session`] on a session whose plan has `compensation` samples of delay compensation (the
/// first Start record must carry exactly that).
pub(super) fn run_compensated(session: Session, config: PortConfig, script: &[(u64, Action)], frames: u64, compensation: u64) -> Trace {
    run_timed(session, config, script, frames, compensation, Timing::default())
}

/// How the callback and the output worker are timed in [`run_timed`].
#[derive(Clone, Copy, Debug)]
pub(super) struct Timing {
    /// Frames per callback.
    pub(super) block: usize,
    /// A record reaches the worker this long (ns) before the frame it describes is presented.
    pub(super) latency: u64,
    /// The worker is held (it observes and sends nothing) from the first output frame offset to the
    /// second (relative to the frame where the trace starts), then catches up at once.
    pub(super) hold: Option<(u64, u64)>,
    /// The worker wakes only on a grid of this many nanoseconds (its sleep granularity): a record or
    /// a deadline between two wakes waits for the next one. `None`: it wakes exactly when a record
    /// arrives or a message is due.
    pub(super) wake: Option<u64>,
    /// The device's rate and presentation offset.
    pub(super) line: Line,
    /// A device wider than Main's pair: `None` is the stereo device with no I/O map.
    pub(super) wide: Option<Wide>,
}

/// A device with `channels` outputs (an I/O map naming them `Out 1` onward) whose channel `read`
/// the trace's `heard` records.
#[derive(Clone, Copy, Debug)]
pub(super) struct Wide {
    pub(super) channels: u16,
    pub(super) read: usize,
}

impl Default for Timing {
    fn default() -> Self {
        Self { block: 128, latency: LATENCY, hold: None, wake: None, line: Line::default(), wide: None }
    }
}

/// The output worker of [`run_timed`], as the real one orders its steps: at each wake it first
/// observes every record that has arrived (several at once when several arrived since the last
/// wake), then dispatches every message due by then.
struct Worker {
    sender: Sender,
    now: u64,
    /// Records published by the callback, not yet observed: (arrival, record, its plan's map).
    pending: std::collections::VecDeque<(u64, AppliedEvent, std::sync::Arc<TempoMap>)>,
    held: Option<(u64, u64)>,
    wake: Option<u64>,
    /// Every message sent, with its port.
    sent: Vec<(usize, Sent)>,
    reads: Vec<Read>,
}

impl Worker {
    /// The first time at or after `t` the worker is awake.
    fn awake(&self, t: u64) -> u64 {
        let t = match self.held {
            Some((from, to)) if (from..to).contains(&t) => to,
            _ => t,
        };
        self.wake.map_or(t, |g| t.div_ceil(g) * g)
    }

    /// Every wake up to `until`: observe what arrived, then dispatch what is due.
    fn run_until(&mut self, until: u64) {
        loop {
            let due = self.sender.next_deadline().map(|d| d.max(self.now));
            let arrived = self.pending.front().map(|p| p.0.max(self.now));
            let Some(next) = [due, arrived].into_iter().flatten().min() else { break };
            let at = self.awake(next);
            if at > until {
                break;
            }
            self.now = at;
            while self.pending.front().is_some_and(|p| p.0 <= at) {
                let (_, e, map) = self.pending.pop_front().unwrap();
                let p = e.position;
                let position = p.sample as f64 + if p.denominator == 0 { 0.0 } else { p.fraction as f64 / p.denominator as f64 };
                self.reads.push(Read { at, kind: e.kind, host_ns: e.host_ns, publication: e.publication, playing: e.playing, position });
                self.sender.observe(&e, &map, e.plan, at);
            }
            let mut passes = 0u32;
            while self.sender.next_deadline().is_some_and(|d| d <= at) {
                passes += 1;
                assert!(passes < 100_000, "dispatch did not settle at {at}");
                let sent = &mut self.sent;
                self.sender.dispatch(at, &mut |w| {
                    sent.push((w.port, Sent { at, deadline: w.deadline_ns, message: w.message, late: w.late }));
                    Outcome::Sent
                });
            }
        }
        self.now = self.now.max(until);
    }
}

/// A record the worker observed: when, its kind, its presentation, publication, playing state and
/// position.
#[derive(Clone, Copy, Debug)]
pub(super) struct Read {
    pub(super) at: u64,
    pub(super) kind: AppliedKind,
    pub(super) host_ns: Option<u64>,
    pub(super) publication: u64,
    /// Whether the transport plays, and its position (fractional), as the record says.
    pub(super) playing: bool,
    pub(super) position: f64,
}

/// [`run_compensated`] with the callback and worker timed by `timing`.
pub(super) fn run_timed(session: Session, config: PortConfig, script: &[(u64, Action)], frames: u64, compensation: u64, timing: Timing) -> Trace {
    run_ports(session, &[config], true, script, frames, compensation, timing).remove(0)
}

/// [`run_timed`] on one port per entry of `configs` (in that order, all on the same sender), one
/// trace each: its own messages and counts, the records and reads shared. `predict`: whether the
/// sender predicts a wrap ahead of its record (#804); without it, main's path, the reference the
/// fixtures compare a history with.
pub(super) fn run_ports(
    session: Session,
    configs: &[PortConfig],
    predict: bool,
    script: &[(u64, Action)],
    frames: u64,
    compensation: u64,
    timing: Timing,
) -> Vec<Trace> {
    let Timing { block, latency, hold, wake, line, wide } = timing;
    let (channels, read) = wide.map_or((2, 0), |w| (usize::from(w.channels), w.read));
    let expected = compensation;
    let mut session = session;
    let mut heard = Vec::new();
    let mut maps: std::collections::HashMap<transit_mix::PlanGeneration, std::sync::Arc<TempoMap>> = std::collections::HashMap::new();
    let mut records = Vec::new();
    let io = wide.map(|w| transit_model::IoMap::for_device("test", "test", 0, w.channels));
    let (control, mut audio, _shared) =
        super::super::tests::fixture_on(line.rate, 48_000, std::sync::Arc::new(session.clone()), 1, wide.map_or(0, |w| w.channels), io);
    let (publisher, mut consumer) = channel(1);
    audio.set_applied(publisher);
    clock_through_on(&mut audio, 0, line);
    let mut out = vec![0.0f32; channels * block];
    audio.fill(&mut out, channels, &mut crate::plan_bridge::callback_scope(), &mut crate::action_lane::callback_scope()).unwrap();
    let mut control = control;
    control.service(&mut super::super::tests::make);

    let mut sender = Sender::new(configs.len(), 64);
    sender.no_prediction = !predict;
    for &config in configs {
        let port = sender.add_port().unwrap();
        sender.set_open(port, true);
        sender.configure(port, config);
    }
    let request = sender.guard_request();
    sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    sender.bind(consumer.runtime(), consumer.watch());

    let base = audio.transport.timeline.next_output();
    let now = line.host_of(base).saturating_sub(1_000_000_000);
    sender.set_idle_tempo(session.tempo.tempo_at_tick(0), now);
    let mut origin = None;
    let mut script = script.iter().copied().peekable();
    let held = hold.map(|(from, to)| (line.host_of(base + from), line.host_of(base + to)));
    let mut worker = Worker { sender, now, pending: std::collections::VecDeque::new(), held, wake, sent: Vec::new(), reads: Vec::new() };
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
            worker.run_until(line.host_of(frame).saturating_sub(latency));
            match action {
                Action::Play { from, looped } => {
                    control.note_loop(looped);
                    let _ = control.send_action(Command::Play { from, end: None, looped }, true).unwrap();
                }
                Action::SetLoop(looped) => {
                    let revision = control.note_loop(looped);
                    let _ = control.send_action(Command::SetLoop(looped, revision), false).unwrap();
                }
                Action::TempoAt { tick, bpm } => {
                    session.tempo.set_tempo(tick, bpm).unwrap();
                    let _ = control.request(std::sync::Arc::new(session.clone()), None).unwrap();
                }
                Action::Locate(to) => drop(control.send_action(Command::Locate(to), true).unwrap()),
                Action::Stop => drop(control.stop().unwrap()),
                Action::Tempo { bpm, cycle_bars } => {
                    session.tempo.set_tempo(0, bpm).unwrap();
                    // As the host does (ADR 0066 section 4): the cycle the retime moved travels
                    // with the plan, under a new loop revision, and no SetLoop is sent for it.
                    if let Some((first, last)) = cycle_bars {
                        let at = |bar: i64| session.tempo.tick_to_samples(bar * 4 * transit_time::TICKS_PER_QUARTER, session.sample_rate);
                        control.plan_loop(Some(Range { start: at(first), end: at(last) }));
                    }
                    let _ = control.request(std::sync::Arc::new(session.clone()), None).unwrap();
                }
            }
        }
        clock_through_on(&mut audio, frame, line);
        let mut out = vec![0.0f32; channels * block];
        audio.fill(&mut out, channels, &mut crate::plan_bridge::callback_scope(), &mut crate::action_lane::callback_scope()).unwrap();
        heard.extend((0..block).filter(|&i| out[channels * i + read] != 0.0).map(|i| (frame + i as u64, out[channels * i + read])));
        control.service(&mut super::super::tests::make);
        // The control side's notices, collected so session requests get their credits back.
        let mut notices = [None; 16];
        while control.poll_notices(&mut notices) > 0 {}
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
            // Published now; the worker reads it one latency before its frame is presented (never
            // before an earlier record: the lane is in order).
            let arrival = e.host_ns.map_or(worker.now, |h| h.saturating_sub(latency)).max(worker.pending.back().map_or(0, |p| p.0));
            if origin.is_none() && e.kind == AppliedKind::Start {
                origin = Some((e.host_ns.unwrap(), e.position.sample, e.compensation));
            }
            worker.pending.push_back((arrival, e, map));
        }
        done += block as u64;
    }
    worker.run_until(line.host_of(base + frames));
    let (host, position, compensation) = origin.expect("a Start record");
    assert_eq!(compensation, expected, "the fixture plan's delay compensation");
    control.retire(audio.plans, audio.actions);
    (0..configs.len())
        .map(|port| {
            let counts = worker.sender.counts(port);
            let sent = worker.sent.iter().filter(|(p, _)| *p == port).map(|&(_, s)| s).collect();
            let (records, heard, reads) = (records.clone(), heard.clone(), worker.reads.clone());
            Trace { sent, origin_ns: host, origin: position, records, gaps: counts.gaps, counts, heard, reads }
        })
        .collect()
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
pub(super) fn transport(trace: &Trace) -> Vec<(u64, Message)> {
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
pub(super) fn transit_pulse(trace: &Trace, t: u64) -> Option<f64> {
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

/// A tempo edit while a Pattern start waits for its bar line (review of the loop-start fix, R2: this
/// test followed a wrap's Pattern restart, which the sync output modes replace with a continuation;
/// it now follows a Start and the Basis after it). Play from bar 1 beat 3 at 60 BPM into a four-bar
/// cycle: the device waits for bar 2 (sample 192 000). Half a second later the tempo goes to 90 BPM,
/// the cycle kept on its bars (a Loop record and the new plan's Basis records reach the sender while
/// the Start waits). Bar lines of the new map at samples already played (128 000) are not reached;
/// the tempo change keeps the playhead on its beat (ADR 0066), bar 1 beat 4, so the Start goes one
/// lead before the next bar line playback reaches under the new map, bar 2 (sample 128 000), once,
/// and the pattern receiver is in step with transit from its first Clock to the end, through the
/// wrap (measured at each Clock's send time). Before ADR 0066 the playhead jumped to bar 2 beat 2
/// of the new map and the Start went at bar 3.
#[test]
fn a_plan_change_while_a_pattern_start_waits_keeps_it_on_a_bar_line_of_the_new_map() {
    let mut session = Session::default();
    session.tempo.set_tempo(0, 60.0).unwrap();
    let cycle = Range { start: 0, end: session.tempo.tick_to_samples(16 * transit_time::TICKS_PER_QUARTER, session.sample_rate) };
    let script = [(0, Action::Play { from: 96_000, looped: Some(cycle) }), (48_000, Action::Tempo { bpm: 90.0, cycle_bars: Some((0, 4)) })];
    let config = PortConfig { transport: true, song_position: false, clock: true, idle_clock: true, output_delay_ms: 0.0 };
    let trace = run_session(session, config, &script, 15 * 48_000);
    let kinds: Vec<AppliedKind> = trace.records.iter().map(|r| r.3).collect();
    let start = kinds.iter().position(|k| *k == AppliedKind::Start).unwrap();
    assert!(kinds[start..].contains(&AppliedKind::Tempo) && kinds[start..].contains(&AppliedKind::Wrap), "{kinds:?}");
    let messages = transport(&trace);
    assert_eq!(messages.iter().map(|(_, m)| *m).collect::<Vec<_>>(), [Message::Start], "one Start, nothing at the wrap");
    // Bar 2 of the new map (sample 128 000) is presented that many frames after the Tempo record's
    // position is.
    let tempo = trace.records.iter().find(|r| r.3 == AppliedKind::Tempo).unwrap();
    let bar = tempo.0 + ((128_000 - tempo.1 as u64) * 1_000_000_000).div_ceil(48_000);
    let lead = 27_777_778;
    assert!(messages[0].0.abs_diff(bar - lead) <= 1, "Start one lead before the new map's bar 3: {} vs {}", messages[0].0, bar - lead);
    // In step with transit's bar lines (a bar is 96 pulses), through the wrap.
    let steps = in_step(&trace, 0.0, Some(96.0));
    assert!(steps.len() > 12, "{steps:?}");
    assert!(steps[0].0.abs_diff(bar) <= 1, "the receiver's first beat on that bar line: {steps:?}");
    for (at, pulse, transit, off) in steps {
        assert!(off.abs() < 0.01, "receiver pulse {pulse} sent at {at}: transit at {transit}, out of step by {off} pulses");
    }
}

/// The same while the Start waits, with the tempo change landing on the awaited bar line itself (120
/// to 60 BPM from bar 2): the bar line stays, its preparation lead doubles, and the plan's Basis
/// records reach the sender after the new lead's Start deadline but before the old one's. The
/// replanned Start is still an initial start (ADR 0043 amendment 2026-12-09 (2), item 4, rule 1a):
/// it goes at once, in order and late, and the device's step 1 stays on bar 2, its first Clock
/// there (review R1 of installment 2b: never a recovery that moves it to the next bar line).
#[test]
fn a_plan_change_under_the_preparation_lead_before_a_waiting_starts_bar_line_keeps_the_start_on_it() {
    let script =
        [(0, Action::Play { from: 48_000, looped: None }), (47_104, Action::TempoAt { tick: 4 * transit_time::TICKS_PER_QUARTER, bpm: 60.0 })];
    let config = PortConfig { transport: true, song_position: false, clock: true, idle_clock: true, output_delay_ms: 0.0 };
    let trace = run(config, &script, 7 * 48_000);
    // Bar 2 (sample 96 000) is presented one second after the start.
    let bar = trace.origin_ns + 1_000_000_000;
    let basis = trace.records.iter().find(|r| r.3 == AppliedKind::Basis).expect("the plan change's Basis");
    let observed = basis.0 - LATENCY;
    assert!((bar - 41_666_667..bar - 20_833_334).contains(&observed), "observed {} ms before the bar", (bar - observed) as f64 / 1e6);
    let messages = transport(&trace);
    assert_eq!(messages.iter().map(|(_, m)| *m).collect::<Vec<_>>(), [Message::Start]);
    let start = trace.sent.iter().find(|s| s.message == Message::Start).unwrap();
    assert!(start.late && start.at == observed && start.at < bar - 5_000_000, "late, at once, before the bar: {start:?}");
    let first = trace.sent.iter().find(|s| s.message == Message::Clock && s.at > start.at).unwrap();
    assert_eq!(first.deadline, bar, "the first Clock is bar 2's crossing");
    // In step with transit's bar lines (a bar is 96 pulses).
    let steps = in_step(&trace, 0.0, Some(96.0));
    assert!(steps.len() > 4, "{steps:?}");
    assert!(steps[0].0.abs_diff(bar) <= 1, "{steps:?}");
    for (at, pulse, transit, off) in steps {
        assert!(off.abs() < 0.01, "receiver pulse {pulse} sent at {at}: transit at {transit}, out of step by {off} pulses");
    }
}

/// For each quarter a pattern receiver plays (counting pulses from its last Start): when its Clock
/// went out, its pulse, transit's pulse at that Clock's presentation (its send time less the port's
/// Delay `delay_ms`; folded into a lap of `lap` pulses), and how far the receiver is out of step
/// (pulses).
pub(super) fn in_step(trace: &Trace, delay_ms: f64, lap: Option<f64>) -> Vec<(u64, i64, f64, f64)> {
    let (mut pulse, mut running, mut out) = (0i64, false, Vec::new());
    for s in &trace.sent {
        match s.message {
            Message::Clock if running => {
                if pulse % 24 == 0 {
                    let presented = (s.at as i64 - (delay_ms * 1e6) as i64) as u64;
                    let transit = transit_pulse(trace, presented).unwrap_or(f64::NAN);
                    let off = match lap {
                        Some(lap) => {
                            let d = (pulse as f64).rem_euclid(lap) - transit.rem_euclid(lap);
                            d - lap * (d / lap).round()
                        }
                        None => pulse as f64 - transit,
                    };
                    out.push((s.at, pulse, transit, off));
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
