//! The maintainer's acceptance (ADR 0073 amendment Part 2.1, as the judge revised it), as ONE
//! fixture: with delay compensation on, the metronome's click, a dry on-grid audio impulse, an
//! instrument whose path truly delays by `L` (an impulse instrument through an insert that delays by
//! exactly what it reports), and the real transport sender's running MIDI Clock deadline all meet
//! at the presentation of each beat's render frame plus `A`. One session layout per case, rendered
//! through the real callback and the real sender (the loop trace harness; time injected, nothing
//! opened), one signal sounding per run so each is read alone; the clock from the same runs.
//!
//! Axes: callbacks of 32, 128 and 512 frames; `A` of 0, 128, 2,112 and 4,096 (where `A` is greater
//! than the instrument's `L` because a slower track sets it); latencies off the block grid (37 and
//! 1,501); a latent master insert (`A` = `L` + `M`); devices at 48, 44.1 and 96 kHz under a 48 kHz
//! session; a hardware output (`Out 5-6` of a ten-output device) slower than Main, which then sets
//! `A`, with dry beats on that output read on its own channel. At 48 kHz every signal's frame equals
//! the dry track's to the sample and the clock is within one device frame of it; at a converted rate an impulse is read at its peak and
//! the click at 2 % of full scale (the converter rings a few frames ahead of a blip), each to one
//! device frame of the clock, the click to two (the one-frame click tie against an independent
//! presentation crossing is its own test).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::loop_trace_tests::{Action, Line, Timing, Wide, run_timed};
use crate::player::midi_out::sync::{Message, PortConfig};
use std::sync::Arc;
use transit_model::{ChannelFormat, Clip, ClipId, Insert, Route, Session, SourceAudio, SourceId, TrackKind};

const BEAT: usize = 24_000;
const BEATS: usize = 3;

/// One case: the instrument's `L`, a slower track's latency (0: none), the master insert's `M`, and
/// the latency of a track on hardware output `Out 5-6` (0: no such track, a stereo device).
#[derive(Clone, Copy, Debug)]
struct Case {
    l: usize,
    slower: usize,
    m: usize,
    hw: usize,
}

impl Case {
    /// The device latency: the slowest of Main (its slowest track plus the master chain) and the
    /// hardware output's path (ADR 0015 section 6: one device latency for every sink).
    fn a(self) -> usize {
        (self.l.max(self.slower) + self.m).max(self.hw)
    }
}

const fn case(l: usize, slower: usize, m: usize, hw: usize) -> Case {
    Case { l, slower, m, hw }
}

/// What sounds in a run.
#[derive(Clone, Copy, PartialEq)]
enum Signal {
    Click,
    Dry,
    Instrument,
    /// Dry beats on the hardware output's track, read on that output.
    Output,
}

fn delay(n: usize) -> Option<Insert> {
    (n > 0).then(|| Insert::new(format!("clap:test.delay.{n}")))
}

/// The case's session: a dry track (impulses on beats 0..3 when `Dry`), an instrument track
/// (`clap:test.impulse` with notes on the beats when `Instrument`, through a delay of `L`), a silent
/// slower track, a master insert; the click on only for `Click`.
fn session(c: Case, signal: Signal) -> Session {
    let mut s = Session::default();
    s.edit.click = signal == Signal::Click;
    let len = BEATS * BEAT + 1;
    let mut beats = vec![0.0f32; len];
    if signal == Signal::Dry {
        for b in 0..BEATS {
            beats[b * BEAT] = 1.0;
        }
    }
    s.pool.insert(SourceId(1), Arc::new(SourceAudio::new(transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![beats] })));
    s.pool.insert(SourceId(2), Arc::new(SourceAudio::new(transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; len]] })));
    let dry = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Dry"));
    s.track_mut(dry).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(ClipId(1), "beats", SourceId(1), 0, 0, len as i64));
    let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Instrument"));
    let notes: Vec<transit_midi::Note> = (0..BEATS)
        .filter(|_| signal == Signal::Instrument)
        .map(|b| transit_midi::Note { pitch: 60, velocity: 127, release_velocity: 0, channel: 0, start: (b * 960) as i64, length: 4 })
        .collect();
    let tr = s.track_mut(inst).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::midi(
        ClipId(2),
        "notes",
        0,
        len as i64,
        transit_midi::Sequence { notes: notes.into(), ..Default::default() },
    ));
    tr.instrument = Some(Insert::new("clap:test.impulse"));
    tr.mixer.inserts.push(delay(c.l));
    if c.slower > 0 {
        let slow = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Slower"));
        let tr = s.track_mut(slow).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(ClipId(3), "silence", SourceId(2), 0, 0, len as i64));
        tr.mixer.inserts.push(delay(c.slower));
    }
    if c.hw > 0 {
        let out = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Slow out"));
        let tr = s.track_mut(out).unwrap();
        let source = if signal == Signal::Output { SourceId(3) } else { SourceId(2) };
        tr.playlist_mut().unwrap().clips.push(Clip::audio(ClipId(4), "out", source, 0, 0, len as i64));
        tr.mixer.output = Route::Hardware("Out 5-6".into());
        tr.mixer.inserts.push(delay(c.hw));
        let mut beats = vec![0.0f32; len];
        for b in 0..BEATS {
            beats[b * BEAT] = 1.0;
        }
        s.pool.insert(SourceId(3), Arc::new(SourceAudio::new(transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![beats] })));
    }
    if c.m > 0 {
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Master"));
        s.track_mut(master).unwrap().mixer.inserts.push(delay(c.m));
    }
    s
}

/// The deadline of every running Clock after the Start, in order.
fn clocks(sent: &[super::loop_trace_tests::Sent]) -> Vec<u64> {
    let mut running = false;
    let mut out = Vec::new();
    for s in sent {
        match s.message {
            Message::Start => running = true,
            Message::Stop => running = false,
            Message::Clock if running => out.push(s.deadline),
            _ => {}
        }
    }
    out
}

/// Where each sounding event is: at 48 kHz an impulse's frame (`> 0.5`) and a click's onset (the
/// frame before its first nonzero sample); at a converted rate an impulse's peak frame and a click's
/// onset at 2 % of full scale. Events are separated by 100 ms of quiet.
fn events(heard: &[(u64, f32)], rate: u32, signal: Signal) -> Vec<u64> {
    let gap = u64::from(rate) / 10;
    let threshold = match (signal, rate) {
        (Signal::Click, 48_000) => 0.0,
        (Signal::Click, _) => 0.02,
        _ => 0.0,
    };
    let mut groups: Vec<Vec<(u64, f32)>> = Vec::new();
    for &(frame, v) in heard.iter().filter(|(_, v)| v.abs() > threshold) {
        match groups.last_mut() {
            Some(g) if frame <= g.last().unwrap().0 + gap => g.push((frame, v)),
            _ => groups.push(vec![(frame, v)]),
        }
    }
    groups
        .iter()
        .map(|g| match signal {
            Signal::Click => g[0].0 - 1,
            _ => g.iter().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0,
        })
        .collect()
}

/// (events, clock deadlines, the device line) for `signal` in case `c` at `block` and `line`.
fn run(c: Case, signal: Signal, block: usize, line: Line) -> (Vec<u64>, Vec<u64>) {
    let config = PortConfig { transport: true, clock: true, ..PortConfig::default() };
    let script = [(0, Action::Play { from: 0, looped: None })];
    let frames = ((BEATS - 1) * BEAT + c.a() + 8_192) as u64 * u64::from(line.rate) / 48_000;
    let wide = (c.hw > 0).then_some(Wide { channels: 10, read: if signal == Signal::Output { 4 } else { 0 } });
    let trace = run_timed(session(c, signal), config, &script, frames, c.a() as u64, Timing { block, line, wide, ..Timing::default() });
    (events(&trace.heard, line.rate, signal), clocks(&trace.sent))
}

fn check(c: Case, block: usize, line: Line, wrong: &mut Vec<String>) {
    let frame_ns = 1_000_000_000u64.div_ceil(u64::from(line.rate));
    let converted = line.rate != 48_000;
    // At the session's rate every signal's frame is the dry track's, to the sample (the clock's
    // one-frame tolerance would pass a signal one sample off).
    let mut dry: Option<Vec<u64>> = None;
    let signals: &[Signal] =
        if c.hw > 0 { &[Signal::Click, Signal::Dry, Signal::Instrument, Signal::Output] } else { &[Signal::Click, Signal::Dry, Signal::Instrument] };
    // The dry track first: the others are compared with it.
    for &signal in signals.iter().filter(|s| **s == Signal::Dry).chain(signals.iter().filter(|s| **s != Signal::Dry)) {
        let (at, clocks) = run(c, signal, block, line);
        let name = match signal {
            Signal::Click => "click",
            Signal::Dry => "dry",
            Signal::Instrument => "instrument",
            Signal::Output => "hardware output",
        };
        if at.len() != BEATS || clocks.len() <= (BEATS - 1) * 24 {
            wrong.push(format!("{c:?} block {block} {line:?} {name}: {} events {at:?}, {} clocks", at.len(), clocks.len()));
            continue;
        }
        if !converted {
            match &dry {
                None => dry = Some(at.clone()),
                Some(d) if *d != at => wrong.push(format!("{c:?} block {block} {name}: frames {at:?}, the dry track's {d:?}")),
                Some(_) => {}
            }
        }
        let tolerance = if converted && signal == Signal::Click { 2 * frame_ns } else { frame_ns };
        for (b, &frame) in at.iter().enumerate() {
            let (deadline, presented) = (clocks[24 * b], line.host_of(frame));
            if deadline.abs_diff(presented) > tolerance {
                wrong.push(format!(
                    "{c:?} block {block} {line:?} {name} beat {b}: frame {frame}, clock {deadline} ns, presented {presented} ns, {} ns apart",
                    deadline.abs_diff(presented)
                ));
            }
        }
    }
}

/// `A` of 0, 128, 2,112 and 4,096 (L below A by a slower track, and by a slower hardware output);
/// latencies 37 and 1,501; a master chain (`A` = 2,112 + 960).
const CASES: [Case; 9] = [
    case(0, 0, 0, 0),
    case(128, 0, 0, 0),
    case(2_112, 0, 0, 0),
    case(2_112, 4_096, 0, 0),
    case(37, 0, 0, 0),
    case(1_501, 0, 0, 0),
    case(2_112, 0, 960, 0),
    case(37, 0, 0, 4_096),
    case(1_501, 0, 960, 2_112),
];

#[test]
fn the_click_a_dry_track_a_delayed_instrument_and_the_midi_clock_meet_at_the_presented_beat() {
    let mut wrong = Vec::new();
    for c in CASES {
        for block in [32usize, 128, 512] {
            check(c, block, Line::default(), &mut wrong);
        }
    }
    assert!(wrong.is_empty(), "off the presented beat plus A:\n{}", wrong.join("\n"));
}

#[test]
fn the_four_meet_at_converted_device_rates() {
    let mut wrong = Vec::new();
    for c in [case(2_112, 4_096, 0, 0), case(1_501, 0, 0, 0), case(2_112, 0, 960, 0), case(37, 0, 0, 4_096)] {
        for rate in [44_100u32, 96_000] {
            for block in [32usize, 128, 512] {
                check(c, block, Line { rate, ..Line::default() }, &mut wrong);
            }
        }
    }
    assert!(wrong.is_empty(), "off the presented beat plus A:\n{}", wrong.join("\n"));
}
