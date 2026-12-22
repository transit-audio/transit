//! #871 placement replay witnesses: today's device clock fit, and everything recording placement
//! derives from it, frozen as data so the fit can be replaced with proof that no take moves.
//!
//! A case is a TRACE (a synthetic raw observation stream with its worker steps, snapshot reads,
//! conversion queries and the DAW's own actions, in one strictly ordered event list) and an
//! EXPECTED file (every output the replay produces, in the same order, integers exact and floats as
//! IEEE bits). Both are committed under `crates/playback/tests/device_clock_replay/`, whose README
//! is the format. Each test regenerates its trace from the generator ([`synth`]) and checks it equals
//! the committed trace, then replays the COMMITTED trace through the production path and compares
//! every line with the committed expectation. `TRANSIT_REPLAY871=write` writes both files and
//! fails, so a writing run is never green.
//!
//! The production path, driven step by step with no thread and no wall clock:
//! - each stream's callbacks through its own `Observer::record` into its observation lane;
//! - the clock worker's own `Pump::step` (pin, drain, fit, settle, placement service, publication)
//!   at the event's host time ([`crate::device_clock::service::replay871::Lane`]);
//! - the audio thread's own snapshot reader (`SnapshotReader::poll_with`) at the event's host time;
//! - the callback's own `Audio::fill` for the DAW events: the transport's latch (`start_basis`,
//!   the wait, the retry, the fallback), the heard record, live MIDI service and capture;
//! - the input worker's own recording placement (`mapping::Mapping::service`), whose placing
//!   start, committed placement and evidence are printed from the worker's own state
//!   (`InputStart::placing_for_test`) and checked against what the take's reader published.
//!
//! WIRING REPRODUCED BY HAND, NOT WITNESSED (each line of production the harness stands in for):
//! - the render's snapshot poll and clock set at the top of every callback (`player/audio/render.rs`
//!   324-327): here one host time serves both the poll and `clock_now`, where production reads
//!   the host clock twice;
//! - the device adapter's output-delay hand-off and chunking (`player/device.rs` 711-722): here
//!   `set_output_delay` with the stream's newest stamp and chunks of 512 frames with `set_rest`;
//! - the output observation recorded before the render (`player/device.rs` 769-770): here the trace
//!   orders the `obs` before its `daw.render`;
//! - the input callback's duplex position publish (`record.rs` 380) and the monitor reader's read
//!   publish (`record/monitor.rs` 357): here the `daw.input-progress` and `daw.read-progress`
//!   events with values the generator chose;
//! - the recording preparation (`record.rs` 713-725 and `device_clock/service.rs` 246-254:
//!   `mark_audio`, `mapping::pair`, the placement queue push and the worker's unpark): here
//!   `daw.arm` makes the same calls but the take writer, its history and `Recorder` are absent, and
//!   the latch round trip is computed as `Recorder::latch_round_trip` computes it (`record.rs`
//!   756-764);
//! - the lane and worker construction (`device_clock.rs` 577-588 `stream_clock`,
//!   `device_clock/service.rs` 173-197 `prepare` and 219-229 the worker thread's loop): here the
//!   lane is built field by field with an explicit key, `prepare` is the production one, and the
//!   worker's loop and park are replaced by the trace's `step` events;
//! - the Audio state itself comes from the transport tests' fixture (`player/audio/tests.rs`
//!   `fixture_on`), and live MIDI from the MIDI tests' rig set-up (`player/audio/midi/tests.rs`
//!   `Rig::new`), not from a device open.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::tests::{fixture_on, make};
use super::*;
use crate::device_clock::service::replay871::{Lane, Offered, conversion, key_text, opt, quality};
use crate::device_clock::{ClockKey, ClockMap, Direction, Quality, Stamp};
use crate::record::start::mapping::{self, InputStart};
use crate::record::start::observed::{Basis, Decision, Placement};
use std::collections::BTreeMap;
use std::path::PathBuf;
use transit_model::Session;

mod baseline_cases;
mod controls;
mod duplex_cases;
mod fit_cases;
mod loop_cases;
mod midi_cases;
mod midi_rig;
mod monitor_535;
mod placement_cases;
mod restart_cases;
pub(super) mod synth;
mod tie_cases;

/// The format's version string: the first line of every trace and expected file.
pub(super) const FORMAT: &str = "transit-device-clock-replay/1";
/// The source revision the expectations were frozen at (identical at v0.8.0 for the subject code).
pub(super) const SOURCE: &str = "e55aa592";

/// One stream as the trace header declares it.
#[derive(Clone, Debug)]
pub(super) struct StreamDecl {
    pub name: String,
    pub key: ClockKey,
    pub rate: u32,
    pub lane: usize,
}

/// A parsed trace: its header and its events (sequence, kind, stream, fields).
#[derive(Clone, Debug)]
pub(super) struct Trace {
    pub case: String,
    pub streams: Vec<StreamDecl>,
    /// The DAW's output stream, its input stream (none: a separate input or none), and whether the
    /// heard record is printed at each render.
    pub daw: Option<(String, Option<String>, bool, Vec<(String, String)>)>,
    pub events: Vec<Event>,
}

#[derive(Clone, Debug)]
pub(super) struct Event {
    pub seq: u64,
    pub kind: String,
    pub stream: Option<String>,
    pub fields: BTreeMap<String, String>,
}

fn fields(tokens: &[&str]) -> BTreeMap<String, String> {
    tokens.iter().filter_map(|t| t.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn direction_of(text: &str) -> Direction {
    match text {
        "input" => Direction::Input,
        "output" => Direction::Output,
        other => panic!("direction {other}"),
    }
}

fn quality_of(text: &str) -> Quality {
    match text {
        "Invalid" => Quality::Invalid,
        "Arrival" => Quality::Arrival,
        "BackendEstimate" => Quality::BackendEstimate,
        "Measured" => Quality::Measured,
        other => panic!("quality {other}"),
    }
}

/// A key written `generation/domain/direction`.
fn key_of(text: &str) -> ClockKey {
    let parts: Vec<&str> = text.split('/').collect();
    assert_eq!(parts.len(), 3, "key {text}");
    ClockKey { generation: parts[0].parse().unwrap(), domain: parts[1].parse().unwrap(), direction: direction_of(parts[2]) }
}

fn optional(text: &str) -> Option<u64> {
    (text != "none").then(|| text.parse().unwrap())
}

impl Event {
    fn get(&self, key: &str) -> &str {
        self.fields.get(key).unwrap_or_else(|| panic!("event {} ({}) has no {key}", self.seq, self.kind))
    }
    fn u64(&self, key: &str) -> u64 {
        self.get(key).parse().unwrap_or_else(|_| panic!("event {}: {key}", self.seq))
    }
    fn i64(&self, key: &str) -> i64 {
        self.get(key).parse().unwrap_or_else(|_| panic!("event {}: {key}", self.seq))
    }
    fn now(&self) -> Option<u64> {
        optional(self.get("now"))
    }
    fn stream(&self) -> &str {
        self.stream.as_deref().unwrap_or_else(|| panic!("event {} names no stream", self.seq))
    }
    fn stamp(&self) -> Stamp {
        Stamp {
            host_callback_ns: self.u64("host"),
            backend_callback_ns: self.i64("bcb"),
            backend_frame_ns: self.i64("bfr"),
            quality: quality_of(self.get("quality")),
            offset_uncertainty_ns: optional(self.get("unc")),
            discontinuity: self.get("disc") == "1",
        }
    }
}

/// Parse a trace. Every header line is checked; an unknown header or event kind fails.
pub(super) fn parse(text: &str) -> Trace {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#'));
    assert_eq!(lines.next(), Some(format!("format {FORMAT}").as_str()), "the format line");
    let mut trace = Trace { case: String::new(), streams: Vec::new(), daw: None, events: Vec::new() };
    for line in lines.by_ref() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        match tokens[0] {
            "case" => trace.case = tokens[1].to_string(),
            "source" | "host-origin" | "profile" | "preroll" | "note" => {}
            "stream" => {
                let f = fields(&tokens[2..]);
                let key = ClockKey {
                    generation: f["generation"].parse().unwrap(),
                    domain: f["domain"].parse().unwrap(),
                    direction: direction_of(&f["direction"]),
                };
                trace.streams.push(StreamDecl {
                    name: tokens[1].to_string(),
                    key,
                    rate: f["rate"].parse().unwrap(),
                    lane: f["lane"].parse().unwrap(),
                });
            }
            "daw" => {
                let f = fields(&tokens[1..]);
                let input = f.get("input").filter(|i| *i != "none").cloned();
                let session = tokens[1..]
                    .iter()
                    .filter_map(|t| t.strip_prefix("session."))
                    .filter_map(|t| t.split_once('='))
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect();
                trace.daw = Some((f["output"].clone(), input, f.get("heard").is_some_and(|h| h == "1"), session));
            }
            "events" => break,
            other => panic!("unknown header line {other}"),
        }
    }
    let mut last = 0;
    for line in lines {
        if line == "end" {
            return trace;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let seq: u64 = tokens[0].parse().unwrap_or_else(|_| panic!("sequence in {line}"));
        assert_eq!(seq, last + 1, "sequence numbers are strict and contiguous");
        last = seq;
        let kind = tokens[1].to_string();
        let (stream, rest) = match tokens.get(2) {
            Some(t) if !t.contains('=') => (Some((*t).to_string()), &tokens[3..]),
            _ => (None, &tokens[2..]),
        };
        trace.events.push(Event { seq, kind, stream, fields: fields(rest) });
    }
    panic!("the trace has no end line")
}

/// The DAW side: the callback's transport, the start's issuer and the pass's one take.
struct Daw {
    control: Control<Command, ActionResult>,
    audio: Audio,
    starts: start::Control,
    heard: bool,
    take: Option<Take>,
    status: String,
    heard_delay: bool,
    /// Live MIDI input into the callback (a session with an instrument track).
    midi: Option<midi_rig::MidiRig>,
}

struct Take {
    reader: start::Reader,
    input: InputStart,
    lane: String,
    /// The worker's placing start was printed.
    placing: bool,
    placed: Option<Placement>,
    failed: bool,
}

struct Replay {
    decls: BTreeMap<String, StreamDecl>,
    lanes: BTreeMap<String, Lane>,
    /// The snapshot each stream's audio reader returned last (conversions use it).
    snapshots: BTreeMap<String, Option<ClockMap>>,
    /// The stamp of each stream's newest callback (a render passes its output delay on).
    stamps: BTreeMap<String, Stamp>,
    daw: Option<Daw>,
    out: Vec<String>,
}

fn decision_text(d: Decision) -> String {
    match d {
        Decision::Exact { frame, quality: q, n, settled, level2 } => {
            format!("Exact frame={frame} quality={} n={n} settled={} level2={level2}", quality(q), opt(settled))
        }
        Decision::Estimated { frame, quality: q, why, level2 } => {
            format!("Estimated frame={frame} quality={} why={why:?} level2={level2}", quality(q))
        }
        Decision::Pending(wait) => format!("Pending({wait:?})"),
        Decision::Refused(refusal) => format!("Refused({refusal:?})"),
    }
}

fn placement_text(p: Placement) -> String {
    match p {
        Placement::Exact(frame) => format!("Exact frame={frame}"),
        Placement::Estimated { frame, basis: Basis::Observed } => format!("Estimated frame={frame} basis=observed"),
        Placement::Estimated { frame, basis: Basis::DuplexOrdinal } => format!("Estimated frame={frame} basis=duplex-ordinal"),
        Placement::Pending => "Pending".to_string(),
        Placement::Refused(refusal) => format!("Refused({refusal:?})"),
    }
}

fn status_text(reader: &start::Reader) -> String {
    let status = match reader.status() {
        start::Status::Started(p) => format!(
            "Started host_ns={} output_frame={} sample={} fraction={}/{}",
            p.host_ns, p.output_frame, p.position.sample, p.position.fraction, p.position.denominator
        ),
        other => format!("{other:?}"),
    };
    let fallback = reader.fallback().map_or("none".to_string(), |f| format!("input_frame={} approximate={}", opt(f.input_frame), f.approximate));
    format!("{status} fallback=({fallback}) origin={} strip={}", opt(reader.duplex_origin()), opt(reader.strip_frame()))
}

impl Take {
    fn published(&self) -> String {
        match self.input.frame() {
            Ok(None) => "pending".to_string(),
            Ok(Some(frame)) => format!("frame={frame}"),
            Err(text) => format!("refused \"{text}\""),
        }
    }
}

impl Replay {
    fn new(trace: &Trace) -> Self {
        let decls: BTreeMap<String, StreamDecl> = trace.streams.iter().map(|d| (d.name.clone(), d.clone())).collect();
        let daw = trace.daw.as_ref().map(|(output, _, heard, session)| {
            let decl = &decls[output];
            assert_eq!(decl.key.domain, 1, "the DAW transport's output key has domain 1");
            let mut s = Session::default();
            let mut instrument = false;
            for (k, v) in session {
                match k.as_str() {
                    // The session (and render) rate, when not the default 48 kHz.
                    "rate" => s.sample_rate = transit_time::SampleRate::new(v.parse().unwrap()).unwrap(),
                    // An instrument track that live MIDI plays and a pass records.
                    "instrument" if v == "1" => {
                        let t = s.add_track(transit_model::TrackKind::Instrument, transit_model::ChannelFormat::Stereo, None);
                        s.track_mut(t).unwrap().instrument = Some(transit_model::Insert::new("macro_oscillator"));
                        instrument = true;
                    }
                    // A track holding the fake latent insert: the plan's compensation `A` is its latency.
                    "latent" if v == "1" => {
                        let t = s.add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Stereo, None);
                        s.track_mut(t).unwrap().mixer.inserts.push(Some(transit_model::Insert::new("clap:test.latent")));
                    }
                    other => panic!("session option {other}"),
                }
            }
            let render = s.sample_rate.hz();
            let (mut control, mut audio, _shared) = fixture_on(decl.rate, render, Arc::new(s), decl.key.generation, 0, None);
            let (starts, publisher) = start::pair(transit_mix::EngineEpoch(1));
            audio.transport.record_start = publisher;
            let midi = instrument.then(|| midi_rig::MidiRig::new(&mut control, &mut audio));
            Daw { control, audio, starts, heard: *heard, take: None, status: String::new(), heard_delay: false, midi }
        });
        Self { decls, lanes: BTreeMap::new(), snapshots: BTreeMap::new(), stamps: BTreeMap::new(), daw, out: Vec::new() }
    }

    fn lane(&mut self, e: &Event) -> &mut Lane {
        let name = e.stream();
        self.lanes.get_mut(name).unwrap_or_else(|| panic!("event {}: stream {name} is not open", e.seq))
    }

    fn event(&mut self, e: &Event) {
        let seq = e.seq;
        match e.kind.as_str() {
            "open" => {
                let decl = self.decls[e.stream()].clone();
                assert!(self.lanes.insert(decl.name.clone(), Lane::open(decl.key, decl.rate, decl.lane)).is_none(), "seq {seq}: opened twice");
                self.out.push(format!("{seq} open {} key={} rate={} lane={}", decl.name, key_text(decl.key), decl.rate, decl.lane));
            }
            "close" => {
                let lane = self.lanes.remove(e.stream()).expect("an open stream");
                lane.close();
                self.out.push(format!("{seq} close {}", e.stream()));
            }
            "obs" => {
                let (name, rate) = (e.stream().to_string(), self.decls[e.stream()].rate);
                assert_eq!(e.u64("rate"), u64::from(rate), "seq {seq}: an observation carries its stream's nominal rate");
                let stamp = e.stamp();
                let lane = self.lane(e);
                assert_eq!(lane.next_frame(), e.u64("first_frame"), "seq {seq}: first_frame continues the stream's ordinal");
                let offered = lane.offer(seq, u32::try_from(e.u64("frames")).unwrap(), stamp);
                self.stamps.insert(name.clone(), stamp);
                let what = match offered {
                    Offered::Published => "published",
                    Offered::Dropped => "dropped",
                    Offered::Zero => "zero",
                };
                self.out.push(format!("{seq} obs {name} {what}"));
            }
            "lost" => {
                let lane = self.lane(e);
                assert_eq!(lane.next_frame(), e.u64("first_frame"), "seq {seq}: first_frame continues the stream's ordinal");
                lane.lose(u32::try_from(e.u64("frames")).unwrap());
                self.out.push(format!("{seq} lost {}", e.stream()));
            }
            "step" => {
                let name = e.stream().to_string();
                let lines = self.lane(e).step(seq, &name, e.now());
                self.out.extend(lines);
                self.after_step(seq, &name);
            }
            "read" => {
                let name = e.stream().to_string();
                let (report, line) = self.lane(e).read(seq, &name, e.now());
                self.snapshots.insert(name, report.map);
                self.out.push(line);
            }
            "f2h" | "h2f" => self.convert(e),
            "daw.render" => self.render(e),
            "daw.arm" => self.arm(e),
            "daw.record" => self.record(e),
            "daw.play" => {
                let daw = self.daw.as_mut().expect("a DAW");
                let looped = e.fields.get("loop").map(|v| {
                    let (a, b) = v.split_once("..").unwrap();
                    transit_time::Range::new(a.parse().unwrap(), b.parse().unwrap())
                });
                daw.control.send_action(Command::Play { from: e.i64("from"), end: None, looped }, true).unwrap();
                self.out.push(format!("{seq} daw.play sent"));
            }
            "daw.input-progress" => {
                let daw = self.daw.as_mut().expect("a DAW");
                daw.starts.input_progress().publish(e.u64("next"), e.u64("block"));
                self.out.push(format!("{seq} daw.input-progress published"));
            }
            "daw.read-progress" => {
                let daw = self.daw.as_mut().expect("a DAW");
                daw.starts.input_progress().publish_read(optional(e.get("frame")));
                self.out.push(format!("{seq} daw.read-progress published"));
            }
            "daw.midi" => self.midi(e),
            "daw.check" => self.check(seq),
            other => panic!("seq {seq}: unknown event kind {other}"),
        }
    }

    fn convert(&mut self, e: &Event) {
        let name = e.stream();
        let key = e.fields.get("key").map_or(self.decls[name].key, |k| key_of(k));
        let now = e.u64("now");
        let snapshot = self.snapshots.get(name).copied().flatten();
        let (query, result) = match (e.kind.as_str(), snapshot) {
            ("f2h", map) => (format!("frame={}", e.u64("frame")), map.map(|m| m.frame_to_host(key, e.u64("frame"), now))),
            (_, map) => (format!("host={}", e.u64("host")), map.map(|m| m.host_to_frame(key, e.u64("host"), now))),
        };
        let id = snapshot.map_or("none".to_string(), |m| format!("{}#{}", m.key.generation, m.revision));
        let value = result.map_or("nomap".to_string(), conversion);
        self.out.push(format!("{} {} {name} key={} snapshot={id} now={now} {query} -> {value}", e.seq, e.kind, key_text(key)));
    }

    /// One output callback through the DAW's own `Audio::fill`, after the audio reader's poll at its
    /// host time (as `render.rs` sets the transport's map and host time at its top), the callback's
    /// stamp passed on as the device adapter passes it.
    fn render(&mut self, e: &Event) {
        let seq = e.seq;
        let name = e.stream().to_string();
        let now = e.now();
        let (report, line) = self.lane(e).read(seq, &name, now);
        self.snapshots.insert(name.clone(), report.map);
        self.out.push(line);
        let stamp = self.stamps.get(&name).copied().unwrap_or(Stamp::INVALID);
        let daw = self.daw.as_mut().expect("a DAW");
        // A render names the stream whose reader it polls: the DAW's output, or (an output restart)
        // a later generation's, while the callback state keeps the key it was built with.
        daw.audio.transport.clock_map = report.map;
        daw.audio.transport.clock_now = now;
        let frames = usize::try_from(e.u64("frames")).unwrap();
        let mut plans = plan_bridge::callback_scope();
        let mut actions = action_lane::callback_scope();
        plans.set_output_delay(stamp);
        let mut buffer = vec![0.0f32; 2 * 512];
        let mut done = 0;
        while done < frames {
            let n = 512.min(frames - done);
            plans.set_rest(frames - done - n);
            daw.audio.fill(&mut buffer[..2 * n], 2, &mut plans, &mut actions).unwrap();
            done += n;
        }
        daw.control.service(&mut make);
        if daw.heard {
            let r = daw.audio.transport.heard.record();
            self.out.push(format!(
                "{seq} daw.heard frame={} sample={} approximate={} playing={} delay_ns={}",
                r.frame,
                r.position.sample,
                r.approximate,
                r.playing,
                opt(r.output_delay_ns)
            ));
        }
        self.take_lines(seq);
        self.midi_lines(seq);
    }

    /// The take's status, and its heard delay once published, whenever they change.
    fn take_lines(&mut self, seq: u64) {
        let Some(daw) = self.daw.as_mut() else { return };
        let Some(take) = daw.take.as_ref() else { return };
        let status = status_text(&take.reader);
        if status != daw.status {
            self.out.push(format!("{seq} daw.status {status}"));
            daw.status = status;
        }
        if !daw.heard_delay
            && let Some(d) = take.reader.heard_delay()
        {
            daw.heard_delay = true;
            self.out
                .push(format!("{seq} daw.heard-delay latency={} approximate={} bound={} unknown={}", d.latency, d.approximate, d.bound, d.unknown));
        }
    }

    fn arm(&mut self, e: &Event) {
        let seq = e.seq;
        let lane_name = e.stream().to_string();
        let press = e.fields.get("press").map(|p| start::Press { host_ns: p.parse().unwrap(), fallback: None });
        let (key, finished) = {
            let lane = self.lane(e);
            (lane.key, lane.finished())
        };
        let daw = self.daw.as_mut().expect("a DAW");
        let reader = match press {
            Some(press) => daw.starts.prepare_pressed(press),
            None => daw.starts.prepare(),
        }
        .expect("a ticket");
        // An audio pass, as the recorder marks the start it prepares.
        reader.mark_audio();
        let (placement, input) = mapping::pair(reader.clone(), key);
        let input = input.with_lifetime(finished);
        self.lanes.get_mut(&lane_name).unwrap().arm(placement);
        let daw = self.daw.as_mut().expect("a DAW");
        daw.take = Some(Take { reader, input, lane: lane_name.clone(), placing: false, placed: None, failed: false });
        daw.status = String::new();
        daw.heard_delay = false;
        self.out.push(format!("{seq} daw.arm {lane_name} press={}", opt(press.map(|p| p.host_ns))));
        self.take_lines(seq);
    }

    fn record(&mut self, e: &Event) {
        let daw = self.daw.as_mut().expect("a DAW");
        let ticket = daw.take.as_ref().expect("an armed take").reader.ticket();
        let from = (e.get("from") != "punch").then(|| e.i64("from"));
        let end = e.fields.get("end").map(|v| v.parse().unwrap());
        let looped = e.fields.get("loop").map(|v| {
            let (a, b) = v.split_once("..").unwrap();
            transit_time::Range::new(a.parse().unwrap(), b.parse().unwrap())
        });
        daw.control.send_action(Command::Record { ticket, from, end, looped, count_in: None }, true).unwrap();
        self.out.push(format!("{} daw.record sent", e.seq));
    }

    /// After an input worker step: the worker's own placing start (printed once it exists), its
    /// committed placement with the observed decision it rests on, and the take's reader checked to
    /// have published that placement.
    fn after_step(&mut self, seq: u64, name: &str) {
        let Some(daw) = self.daw.as_mut() else { return };
        let Some(take) = daw.take.as_mut().filter(|t| t.lane == name) else { return };
        let (placing, placement) = take.input.placing_for_test();
        if let Some(start) = placing.filter(|_| !take.placing) {
            take.placing = true;
            let (t_ns, ordinal) = start.latch_for_test();
            self.out.push(format!(
                "{seq} daw.placing t_ns={t_ns} ordinal={} deadline={}",
                ordinal.map_or("none".to_string(), |o| format!("{} origin={}", o.frame, o.origin)),
                start.deadline_ns()
            ));
        }
        if take.placed.is_none()
            && let Some(placement) = placement.filter(|p| *p != Placement::Pending)
        {
            take.placed = Some(placement);
            let evidence = placing.and_then(|s| s.observed()).map_or("none".to_string(), decision_text);
            self.out.push(format!("{seq} daw.placed {} evidence=({evidence})", placement_text(placement)));
        }
        if matches!(take.reader.status(), start::Status::Failed(_) | start::Status::Cancelled) {
            take.failed = true;
        }
        // What the take's reader published is the placement the worker committed.
        let published = take.input.frame();
        let agrees = match (take.placed, published) {
            (None, Ok(None)) => true,
            (None, Err(_)) => take.failed,
            (Some(Placement::Exact(f) | Placement::Estimated { frame: f, .. }), Ok(Some(g))) => f == g,
            (Some(Placement::Refused(r)), Err(text)) => mapping::refusal_text(mapping::REFUSED + r.index()) == Some(text),
            _ => false,
        };
        assert!(agrees, "seq {seq}: the reader published {published:?}, the worker placed {:?}", take.placed);
    }

    fn check(&mut self, seq: u64) {
        let daw = self.daw.as_mut().expect("a DAW");
        let take = daw.take.as_ref().expect("a take");
        let press = take.input.press().map_or("none".to_string(), |p| format!("{p:?}"));
        let d = take.reader.heard_delay().map_or("none".to_string(), |d| format!("{}/{}/{}/{}", d.latency, d.approximate, d.bound, d.unknown));
        self.out.push(format!(
            "{seq} daw.take status=({}) input={} press={press} heard_delay={d} placed={}",
            status_text(&take.reader),
            take.published(),
            take.placed.map_or("none".to_string(), placement_text)
        ));
        // A punch's press: its output frame by the output clock at the latch (`transport.rs`
        // around 266-268), carried with the lead history.
        if let Some(history) = take.reader.press_history() {
            self.out.push(format!(
                "{seq} daw.press output_frame={} lead_segments={} overflowed={}",
                opt(history.press_output),
                history.segments.len(),
                history.overflowed
            ));
        }
        // The latch round trip as `Recorder::latch_round_trip` computes it (record.rs:756-764):
        // the placed input frame less the strip's read frame, else less the latch's duplex input
        // frame (not exact). Only where the latch published either.
        let read = take.reader.strip_frame().map(|r| (r, true)).or_else(|| take.reader.fallback()?.input_frame.map(|f| (f, false)));
        if let (Ok(Some(placed)), Some((read, exact))) = (take.input.frame(), read) {
            self.out.push(format!("{seq} daw.round-trip frames={} exact={exact}", placed.saturating_sub(read)));
        }
        self.midi_check(seq);
    }

    fn finish(mut self) -> Vec<String> {
        if let Some(daw) = self.daw.take() {
            let Daw { control, audio, take, .. } = daw;
            drop(take);
            control.retire(audio.plans, audio.actions);
        }
        for (_, lane) in std::mem::take(&mut self.lanes) {
            lane.close();
        }
        self.out
    }
}

/// Replay a trace through the production path: the expected file's text.
pub(super) fn replay(trace: &Trace) -> String {
    let mut run = Replay::new(trace);
    for e in &trace.events {
        run.event(e);
    }
    let lines = run.finish();
    let mut text = format!("format {FORMAT}\ncase {}\nexpected-from {SOURCE}\n", trace.case);
    for line in lines {
        text.push_str(&line);
        text.push('\n');
    }
    text.push_str("end\n");
    text
}

pub(super) fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("device_clock_replay")
}

fn writing() -> bool {
    std::env::var("TRANSIT_REPLAY871").is_ok_and(|v| v == "write")
}

pub(super) fn read_fixture(file: &str) -> String {
    let path = fixtures().join(file);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (record it with TRANSIT_REPLAY871=write)", path.display()))
        .replace("\r\n", "\n")
}

/// The first differing line of two texts (None: equal).
pub(super) fn first_difference(want: &str, got: &str) -> Option<String> {
    if want == got {
        return None;
    }
    let (w, g): (Vec<&str>, Vec<&str>) = (want.lines().collect(), got.lines().collect());
    let at = w.iter().zip(&g).position(|(a, b)| a != b).unwrap_or(w.len().min(g.len()));
    Some(format!("line {}:\n  want: {}\n  got:  {}", at + 1, w.get(at).unwrap_or(&"(end)"), g.get(at).unwrap_or(&"(end)")))
}

/// How many frozen lines a replay changed, stream lines and `daw.` lines apart: per event sequence,
/// the frozen lines the replay did not reproduce.
pub(super) fn changed_lines(want: &str, got: &str) -> (usize, usize) {
    let group = |text: &str| {
        let mut by: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for line in text.lines() {
            let (seq, rest) = line.split_once(' ').unwrap_or((line, ""));
            by.entry(seq.to_string()).or_default().push(rest.to_string());
        }
        by
    };
    let (want, got) = (group(want), group(got));
    let (mut stream, mut daw) = (0, 0);
    for (seq, lines) in &want {
        let other = got.get(seq).cloned().unwrap_or_default();
        for line in lines.iter().filter(|l| !other.contains(l)) {
            if line.starts_with("daw.") {
                daw += 1;
            } else {
                stream += 1;
            }
        }
    }
    (stream, daw)
}

/// The witness: the generated trace is the committed one, and replaying the committed trace gives
/// the committed expectation, line for line.
fn witness(script: &synth::Script) {
    let name = script.name;
    let trace = script.text();
    let expected = replay(&parse(&trace));
    if writing() {
        std::fs::create_dir_all(fixtures()).unwrap();
        std::fs::write(fixtures().join(format!("{name}.trace")), &trace).unwrap();
        std::fs::write(fixtures().join(format!("{name}.expected")), &expected).unwrap();
        panic!("{name}: written; run again without TRANSIT_REPLAY871 to compare");
    }
    let committed = read_fixture(&format!("{name}.trace"));
    if let Some(d) = first_difference(&committed, &trace) {
        panic!("{name}: the generator no longer gives the committed trace, {d}");
    }
    let got = replay(&parse(&committed));
    let want = read_fixture(&format!("{name}.expected"));
    if let Some(d) = first_difference(&want, &got) {
        let (stream, daw) = changed_lines(&want, &got);
        panic!("{name}: the replay differs from the frozen expectation ({stream} stream lines and {daw} daw lines changed), {d}");
    }
}
