//! Test builds and the `test-hooks` feature only (never a release build): the late-latch path of
//! a punch in on the fly, run through the PRODUCTION writer (`WriterStart::write`, the press lead's
//! decision and its descriptor finalization), so other crates' tests can place the very file and
//! decision it leaves (ADR 0073 amendment 2026-12-13, part 6; the step 7 review's Stop-agreement
//! fixture). Playback's own tests (`record/tests/press_writer.rs`) run the same function.
//!
//! The fixture: a recorder on the scripted fake backend, its real capture callback fed with the
//! input; a start on the input's observed timing whose mapping is serviced only after the writer's
//! bounded pre-start buffer let go of the lead's first frames; every block committed to the input's
//! history before the writer receives it, as the capture callback orders them.
// A test fixture (never in a product build): a broken precondition fails the test that called it.
#![allow(clippy::expect_used)]
use super::{Recorder, TakeWriter, WriterStart, press, start};
use crate::device_clock::{self, Direction};
use transit_audio_backend as ab;
use transit_model::{PassId, TrackId};

/// The fixture's input rate (also the session rate its descriptor names).
pub const RATE: u64 = 48_000;
/// The capture callback's block, frames.
pub(in crate::record) const BLOCK: u64 = 256;

/// Mono frames whose value is their device frame, scaled into range (exact in `f32` here).
pub fn frames(range: std::ops::Range<u64>) -> Vec<f32> {
    range.map(|f| f as f32 / 1e6).collect()
}

/// The start point with the latch at session sample `sample`.
pub(in crate::record) fn point(sample: i64) -> start::Point {
    start::Point { host_ns: 0, output_frame: 9_000, position: crate::timeline_map::Position { sample, fraction: 0, denominator: 1 } }
}

pub(in crate::record) fn input_key() -> device_clock::ClockKey {
    let (_, clock) = device_clock::stream_clock(Direction::Input, RATE as u32).expect("a test input clock");
    clock.key()
}

/// A recorder on the scripted fake, which reports a latency of zero, its real capture callback fed `armed_at` blocks with nothing
/// armed, then `after` blocks armed: the history holds every block, the FIFO those after the arm.
pub(in crate::record) fn pumped(armed_at: u64, after: u64) -> (ab::fake::FakeBackend, Recorder) {
    let fake = ab::fake::FakeBackend::new(ab::Format::new(RATE as u32, 1, ab::SampleFormat::F32))
        .named("ASIO", "duplex")
        .with_capture(1, false)
        .with_latency(std::time::Duration::ZERO);
    let recorder = Recorder::open_through(&crate::AudioConfig::default(), &fake).expect("the fake opens");
    let format = ab::Format::new(RATE as u32, 1, ab::SampleFormat::F32);
    let pump = |k: u64| {
        let data = frames(k * BLOCK..(k + 1) * BLOCK);
        assert!(fake.pump_capture(BLOCK as usize, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 1 }));
    };
    (0..armed_at).for_each(pump);
    recorder.shared.start_capture();
    (armed_at..armed_at + after).for_each(pump);
    recorder.shared.stop_capture();
    // The capture callback marked this thread as the audio thread (it is, on a device); the
    // writer and the test's assertions run off it, as in production (a panic on a marked thread
    // is counted silently by the engine's hook, never printed).
    transit_mix::unmark_audio_thread();
    (fake, recorder)
}

/// The writer's start gate of a mono take on `reader`.
pub(in crate::record) fn gate(reader: &start::Reader, input_start: start::mapping::InputStart) -> WriterStart {
    let history = start::History::new(1, RATE as usize * 4).with_early_cap(RATE / 10);
    WriterStart::new(reader.clone(), history, input_start)
}

/// The writer's input as production delivers it: the block `range` (frame-index samples) is
/// committed to the input's history before the writer receives it (the capture callback's order,
/// `the_callback_commits_each_block_to_the_history_before_the_capture_fifo`), so the history is
/// never behind the writer (the independent read's F1: these fixtures once froze it behind).
pub(in crate::record) fn history_then_writer(
    recorder: &Recorder,
    gate: &mut WriterStart,
    takes: &mut [TakeWriter],
    range: std::ops::Range<u64>,
) -> Result<(), String> {
    let block = frames(range.clone());
    recorder.shared.history.write(range.start, &block);
    assert!(recorder.input_history().committed().is_some_and(|c| c.end >= range.end), "the history holds the block before the writer");
    gate.write(&recorder.shared, takes, &block, 1)
}

/// The host time at which the fixture's input captured frame `frame`: its stream opened at 1 s,
/// every frame at its nominal duration (the line [`clean_history`] observes).
pub(in crate::record) fn host_of(frame: u64) -> u64 {
    1_000_000_000 + u64::try_from(u128::from(frame) * 1_000_000_000 / u128::from(RATE)).expect("in range")
}

/// The clock worker's observation history of the fixture's input `key` (the line of [`host_of`],
/// clean, in [`BLOCK`]-frame blocks) up to frame `frames`, and the host time just after its last
/// block was delivered.
pub(in crate::record) fn clean_history(key: device_clock::ClockKey, frames: u64) -> (start::observed::History, u64) {
    let history = start::observed::History::clean_for_test(key, RATE as u32, BLOCK as u32, 1_000_000_000, frames);
    (history, host_of(frames) + 5_000_000)
}

/// A start on the input's observed timing (a clean line, observed half a second past the latch)
/// with the latch at input frame `latch` (session sample `latch_sample`) and the press at input
/// frame `press`, whose input mapping the caller services later (`mapping.service(Some(&history),
/// Some(now))`).
pub(in crate::record) fn late_clocked_start(
    latch: u64,
    press: u64,
    latch_sample: i64,
) -> (start::Reader, start::mapping::InputStart, start::mapping::Mapping, start::observed::History, u64) {
    let key = input_key();
    let (history, now) = clean_history(key, latch + RATE / 2);
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(75));
    let reader = control.prepare_pressed(start::Press { host_ns: host_of(press), fallback: None }).expect("a pressed ticket");
    let (mapping, input_start) = start::mapping::pair(reader.clone(), key);
    let point = start::Point { host_ns: host_of(latch), ..point(latch_sample) };
    assert!(publisher.start(reader.ticket(), point));
    assert_eq!(input_start.frame(), Ok(None), "not mapped yet");
    (reader, input_start, mapping, history, now)
}

/// What a late latch left (see [`latch_with_held`]).
#[derive(Debug)]
pub struct LateLatch {
    /// The writer's press lead.
    pub lead: press::PressLead,
    /// The writer's decision, as the host reads it into the plan (`Recorder::press_decision`).
    pub decision: press::PressDecision,
    /// The take file's bytes as the writer left them at Stop.
    pub bytes: Vec<u8>,
    /// Every frame the pre-start buffer still held, from its oldest on, to the end of the input.
    pub held: Vec<f32>,
    /// The start was marked approximate.
    pub approximate: bool,
}

/// The maintainer's ruling (2026-12-15): "Approved: preserve the shortened lead whenever captured
/// material remains. Report it as lost only when none survives." A mono punch take of `pass` on
/// `track`, its file at `path`, whose latch (session sample `latch_sample`) is placed only after
/// the bounded pre-start buffer let go of the input up to `held_before_latch` frames before the
/// latch, and the disk refused them (the press 500 frames before the arm, the latch 2,000 after it):
/// with a disk that takes them such a take is whole (#846). Every write goes through
/// the production writer; the file's size fields are rewritten as at an orderly Stop.
pub fn latch_with_held(path: &std::path::Path, track: TrackId, pass: PassId, latch_sample: i64, held_before_latch: u64) -> LateLatch {
    let (_fake, recorder) = pumped(40, 4);
    let arm = 40 * BLOCK;
    let latch = arm + 2_000;
    let (reader, input_start, mut mapping, observed, now) = late_clocked_start(latch, arm - 500, latch_sample);
    // A punch take of the press protocol: its descriptor reserved, finalized at the latch.
    let _ = std::fs::remove_file(path);
    let origin = press::PassOrigin { pass, session_rate: RATE as u32 };
    let mut takes = vec![TakeWriter::create_origin(track, vec![0], path.to_path_buf(), RATE as u32, Some((0, origin))).expect("the take file")];
    let mut gate = gate(&reader, input_start);
    // The writer keeps on disk what its buffer lets go of (#846): here the disk refuses it, so that
    // those frames are really gone when the latch is placed.
    gate.refuse_spill_for_test();
    // The buffer holds 4 s: once `held` frames since the arm passed it, it keeps `held - 4 s` on.
    let held = 4 * RATE + (latch - held_before_latch - arm);
    let end = arm + held + 4 * BLOCK;
    for first in (arm..arm + held).step_by(BLOCK as usize) {
        history_then_writer(&recorder, &mut gate, &mut takes, first..(first + BLOCK).min(arm + held)).expect("buffered");
    }
    assert_eq!(takes[0].frames, 0, "unplaced: nothing written yet");
    assert!(mapping.service(Some(&observed), Some(now)));
    for first in (arm + held..end).step_by(BLOCK as usize) {
        let written = history_then_writer(&recorder, &mut gate, &mut takes, first..(first + BLOCK).min(end));
        assert!(written.is_ok(), "a late latch never fails the take: what the buffer holds is kept: {written:?}");
    }
    takes[0].write_header();
    drop(takes);
    assert_eq!(arm + held - 4 * RATE, latch - held_before_latch, "the buffer's oldest frame");
    LateLatch {
        lead: recorder.press_lead(),
        decision: recorder.press_decision().expect("decided"),
        bytes: std::fs::read(path).expect("the take file"),
        held: frames(latch - held_before_latch..end),
        approximate: reader.fallback().is_some_and(|f| f.approximate),
    }
}
