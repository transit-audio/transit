//! ADR 0073 rule 3.13, step S5: a punch in on the fly keeps what was played from its press. The take
//! writer starts at the press frame: the frames captured before the arm come from the input's
//! shared history, the rest from the capture FIFO, each once, in order (frame-index inputs: each
//! sample is its own frame). The lead is decided once at the latch and written at once: nothing
//! waits for Main (ADR 0073 amendment 2026-12-13, part 6). Never a refusal where recording worked
//! before.
use super::*;
use crate::device_clock::{self, Direction};
use transit_audio_backend as ab;

pub(super) const RATE: u64 = 48_000;
pub(super) const BLOCK: u64 = 256;

/// Mono frames whose value is their device frame, scaled into range (exact in `f32` here).
pub(super) fn frames(range: std::ops::Range<u64>) -> Vec<f32> {
    range.map(|f| f as f32 / 1e6).collect()
}

fn point() -> start::Point {
    start::Point { host_ns: 0, output_frame: 9_000, position: crate::timeline_map::Position { sample: 0, fraction: 0, denominator: 1 } }
}

fn input_key() -> device_clock::ClockKey {
    let (_, clock) = device_clock::stream_clock(Direction::Input, RATE as u32).unwrap();
    clock.key()
}

/// A recorder on the scripted fake, its real capture callback fed `armed_at` blocks with nothing
/// armed, then `after` blocks armed: the history holds every block, the FIFO those after the arm.
pub(super) fn pumped(armed_at: u64, after: u64) -> (ab::fake::FakeBackend, Recorder) {
    let fake = ab::fake::FakeBackend::new(ab::Format::new(RATE as u32, 1, ab::SampleFormat::F32)).named("ASIO", "duplex").with_capture(1, false);
    let recorder = Recorder::open_through(&crate::AudioConfig::default(), &fake).unwrap();
    let format = ab::Format::new(RATE as u32, 1, ab::SampleFormat::F32);
    let pump = |k: u64| {
        let data = frames(k * BLOCK..(k + 1) * BLOCK);
        assert!(fake.pump_capture(BLOCK as usize, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 1 }));
    };
    (0..armed_at).for_each(pump);
    recorder.shared.start_capture();
    (armed_at..armed_at + after).for_each(pump);
    recorder.shared.stop_capture();
    (fake, recorder)
}

/// A degraded duplex start (no validated clock): the latch at its ordinal `latch`, the press at its
/// committed fallback `press` read from `generation`.
pub(super) fn degraded_start(latch: u64, press: Option<start::PressFallback>) -> (start::Reader, start::mapping::InputStart) {
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(73));
    let reader = control.prepare_pressed(start::Press { host_ns: 1, fallback: press }).unwrap();
    let (mut mapping, input_start) = start::mapping::pair(reader.clone(), input_key());
    assert!(publisher.start_placed(reader.ticket(), point(), Some(latch), true));
    assert!(mapping.service(None, None));
    (reader, input_start)
}

/// A start on a validated input clock (a linear map): the latch and the press at those input
/// frames, so nothing marks the take approximate but the press lead's own rules.
pub(super) fn clocked_start(latch: u64, press: u64) -> (start::Reader, start::mapping::InputStart) {
    let key = input_key();
    let map = device_clock::ClockMap::linear_for_test(key, 1_000_000_000, RATE as u32);
    let now = 1_000_000_000;
    let host = |frame: u64| map.frame_to_host(key, frame, now).unwrap();
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(74));
    let reader = control.prepare_pressed(start::Press { host_ns: host(press), fallback: None }).unwrap();
    let (mut mapping, input_start) = start::mapping::pair(reader.clone(), key);
    let point = start::Point { host_ns: host(latch), ..point() };
    assert!(publisher.start(reader.ticket(), point));
    assert!(mapping.service(Some(map), Some(now)));
    assert_eq!(input_start.frame(), Ok(Some(latch)));
    assert!(!approximate(&reader), "a validated start");
    (reader, input_start)
}

pub(super) fn gate(reader: &start::Reader, input_start: start::mapping::InputStart) -> WriterStart {
    let history = start::History::new(1, RATE as usize * 4).with_early_cap(RATE / 10);
    WriterStart { reader: reader.clone(), history, input_start, placed: false, next: None, lead: press::Lead::default() }
}

/// The take file (removed when the returned guard drops) and its writer.
fn take(name: &str) -> (transit_test_support::TestDir, Vec<TakeWriter>) {
    let path = transit_test_support::TestDir::file(name, "wav");
    let _ = std::fs::remove_file(&path);
    let takes = vec![TakeWriter::create(TrackId(1), vec![0], path.to_path_buf(), RATE as u32).unwrap()];
    (path, takes)
}

pub(super) fn approximate(reader: &start::Reader) -> bool {
    reader.fallback().is_some_and(|f| f.approximate)
}

/// An attack played 40 ms (1,920 frames) before the latch, before the take was even armed, is kept:
/// the take starts at the press, through the real capture callback, and an orderly Stop writes it.
#[test]
fn an_attack_40_ms_before_the_latch_is_kept() {
    let (armed_at, after) = (40, 12);
    let (_fake, recorder) = pumped(armed_at, after);
    let latch = armed_at * BLOCK + 300;
    let press = latch - 1_920;
    assert!(press < armed_at * BLOCK, "the press lies before the arm: only the shared history holds it");
    let generation = recorder.input_history().generation();
    let (reader, input_start) = degraded_start(latch, Some(start::PressFallback { generation, frame: press }));
    let (path, takes) = take("press-attack-40ms");
    let (takes, error) = write_takes_started(&recorder.shared, takes, 1, Some(gate(&reader, input_start)));
    assert!(error.is_none(), "{error:?}");
    assert_eq!(takes.len(), 1);
    assert_eq!(decode(&path)[0], frames(press..(armed_at + after) * BLOCK), "every frame from the press, once, in order");
    assert_eq!(recorder.press_lead(), press::PressLead::Written { frames: 1_920 });
}

/// Part 6, the hold removed: the lead is written at the first block after the latch is placed,
/// with nothing from Main (no confirmation exists); then everything since, each frame once.
#[test]
fn the_press_lead_is_written_at_once_without_waiting_for_main() {
    let (_fake, recorder) = pumped(40, 12);
    let (arm, latch) = (40 * BLOCK, 40 * BLOCK + 300);
    let press = arm - 500;
    let generation = recorder.input_history().generation();
    let (reader, input_start) = degraded_start(latch, Some(start::PressFallback { generation, frame: press }));
    let (path, mut takes) = take("press-write-order");
    let mut gate = gate(&reader, input_start);
    let fifo = frames(arm..arm + 12 * BLOCK);
    gate.write(&recorder.shared, &mut takes, &fifo[..BLOCK as usize * 4], 1).unwrap();
    // The history from the press to the arm, then the four blocks the FIFO delivered.
    assert_eq!(takes[0].frames, arm - press + 4 * BLOCK, "the lead and the blocks since written at once");
    assert_eq!(recorder.press_lead(), press::PressLead::Written { frames: latch - press });
    gate.write(&recorder.shared, &mut takes, &fifo[BLOCK as usize * 4..], 1).unwrap();
    takes[0].write_header();
    drop(takes);
    assert_eq!(decode(&path)[0], frames(press..arm + 12 * BLOCK));
    assert_eq!(recorder.press_lead(), press::PressLead::Written { frames: latch - press });
}

/// Part 6, the writer's pre-start buffer stays bounded: when the latch is placed only after the
/// buffer let go of the lead's first frames, the lead starts at the earliest frame it still holds,
/// marked approximate and shortened (said by its descriptor), every frame after it once; nothing
/// held, nothing dropped silently.
#[test]
fn a_latch_placed_after_the_buffer_let_go_of_the_leads_start_keeps_what_it_holds_shortened() {
    let (_fake, recorder) = pumped(40, 4);
    let arm = 40 * BLOCK;
    // The latch 2,000 frames after the arm, placed only once 4 s + 1,000 frames of input passed.
    let latch = arm + 2_000;
    let (reader, input_start, mut mapping, map, now) = late_clocked_start(latch, arm - 500);
    let (path, mut takes) = take("press-buffer-full");
    let mut gate = gate(&reader, input_start);
    let held = 4 * RATE + 1_000;
    let end = arm + held + 4 * BLOCK;
    for first in (arm..arm + held).step_by(BLOCK as usize) {
        history_then_writer(&recorder, &mut gate, &mut takes, first..(first + BLOCK).min(arm + held)).unwrap();
    }
    assert_eq!(takes[0].frames, 0, "unplaced: nothing written yet");
    assert!(mapping.service(Some(map), Some(now)));
    for first in (arm + held..end).step_by(BLOCK as usize) {
        history_then_writer(&recorder, &mut gate, &mut takes, first..(first + BLOCK).min(end)).unwrap();
    }
    takes[0].write_header();
    drop(takes);
    let kept = arm + held - 4 * RATE;
    assert!(kept > arm && kept < latch, "the buffer let go of the lead's start, not of the latch");
    assert_eq!(recorder.press_lead(), press::PressLead::Written { frames: latch - kept });
    let decision = recorder.press_decision().expect("decided");
    assert_eq!((decision.flags & transit_audio_io::take_origin::flags::SHORTENED != 0, decision.lead_frames), (true, latch - kept));
    assert_eq!(decode(&path)[0], frames(kept..end), "from the earliest frame held, each once");
    assert!(approximate(&reader));
}

/// The writer's input as production delivers it: the block `range` (frame-index samples) is
/// committed to the input's history before the writer receives it (the capture callback's order,
/// `the_callback_commits_each_block_to_the_history_before_the_capture_fifo`), so the history is
/// never behind the writer (the independent read's F1: these fixtures once froze it behind).
fn history_then_writer(recorder: &Recorder, gate: &mut WriterStart, takes: &mut [TakeWriter], range: std::ops::Range<u64>) -> Result<(), String> {
    let block = frames(range.clone());
    recorder.shared.history.write(range.start, &block);
    assert!(recorder.input_history().committed().is_some_and(|c| c.end >= range.end), "the history holds the block before the writer");
    gate.write(&recorder.shared, takes, &block, 1)
}

/// The writer's pre-start buffer holds exactly the span the input's history holds, at every rate
/// and width, the 2^25-sample cap included (the independent read's F1): one definition
/// (`history::frames_for`) sizes both, so when the buffer has let go of frames after the arm the
/// history holds nothing before it, and the press lead discards nothing still held.
#[test]
fn the_writers_pre_start_buffer_spans_exactly_what_the_input_history_holds() {
    for rate in [44_100u32, 48_000, 96_000, 192_000] {
        for channels in [1usize, 2, 87, 88, 175, 191, 256] {
            let buffer = start::History::for_input(rate, channels).capacity_frames();
            assert_eq!(buffer, history::frames_for(rate, channels) as u64, "{rate} Hz, {channels} channels");
        }
    }
    // The histories an input opens with (allocated: widths below the cap only).
    for (rate, channels) in [(44_100u32, 1usize), (48_000, 2), (96_000, 8)] {
        let ring = history::InputHistory::new(rate, channels).capacity();
        assert_eq!(start::History::for_input(rate, channels).capacity_frames(), ring, "{rate} Hz, {channels} channels");
        assert_eq!(ring, u64::from(rate) * 4, "four seconds");
    }
}

/// The take writer's file at `path` as its descriptor reads it: the flags and the lead in frames.
fn descriptor(path: &std::path::Path) -> (u16, u64) {
    let bytes = std::fs::read(path).unwrap();
    match transit_audio_io::take_origin::scan(&bytes, bytes.len() as u64).unwrap().origin {
        transit_audio_io::take_origin::Origin::Verified(o) => (o.flags, o.lead_frames),
        other => panic!("the descriptor does not verify: {other:?}"),
    }
}

/// What a late latch left (see [`latch_with_held`]).
struct LateLatch {
    lead: press::PressLead,
    decision: (u16, u64),
    descriptor: (u16, u64),
    file: Vec<f32>,
    held: Vec<f32>,
    approximate: bool,
}

/// The maintainer's ruling (2026-12-15): "Approved: preserve the shortened lead whenever captured
/// material remains. Report it as lost only when none survives." A latch placed only after the
/// bounded pre-start buffer let go of the input up to `held_before_latch` frames before the latch
/// (the press 500 frames before the arm, the latch 2,000 after it): the decision's and the take
/// file's descriptor's SHORTENED and PRESS_LOST flags with the lead, the file's frames, and every
/// frame the buffer still held from its oldest on.
fn latch_with_held(name: &str, held_before_latch: u64) -> LateLatch {
    use transit_audio_io::take_origin::flags;
    let (_fake, recorder) = pumped(40, 4);
    let arm = 40 * BLOCK;
    let latch = arm + 2_000;
    let (reader, input_start, mut mapping, map, now) = late_clocked_start(latch, arm - 500);
    // A punch take of the press protocol: its descriptor reserved, finalized at the latch.
    let path = transit_test_support::TestDir::file(name, "wav");
    let _ = std::fs::remove_file(&path);
    let origin = press::PassOrigin { pass: transit_model::PassId::from_bits(0x73), session_rate: RATE as u32 };
    let mut takes = vec![TakeWriter::create_origin(TrackId(1), vec![0], path.to_path_buf(), RATE as u32, Some((0, origin))).unwrap()];
    let mut gate = gate(&reader, input_start);
    // The buffer holds 4 s: once `held` frames since the arm passed it, it keeps `held - 4 s` on.
    let held = 4 * RATE + (latch - held_before_latch - arm);
    let end = arm + held + 4 * BLOCK;
    for first in (arm..arm + held).step_by(BLOCK as usize) {
        history_then_writer(&recorder, &mut gate, &mut takes, first..(first + BLOCK).min(arm + held)).unwrap();
    }
    assert_eq!(takes[0].frames, 0, "unplaced: nothing written yet");
    assert!(mapping.service(Some(map), Some(now)));
    for first in (arm + held..end).step_by(BLOCK as usize) {
        let written = history_then_writer(&recorder, &mut gate, &mut takes, first..(first + BLOCK).min(end));
        assert!(written.is_ok(), "a late latch never fails the take: what the buffer holds is kept: {written:?}");
    }
    takes[0].write_header();
    drop(takes);
    assert_eq!(arm + held - 4 * RATE, latch - held_before_latch, "the buffer's oldest frame");
    let decision = recorder.press_decision().expect("decided");
    let pick = |(f, lead): (u16, u64)| (f & (flags::SHORTENED | flags::PRESS_LOST), lead);
    LateLatch {
        lead: recorder.press_lead(),
        decision: pick((decision.flags, decision.lead_frames)),
        descriptor: pick(descriptor(&path)),
        file: decode(&path)[0].clone(),
        held: frames(latch - held_before_latch..end),
        approximate: approximate(&reader),
    }
}

/// One frame before the latch still held: the lead is kept, shortened to that frame, and the
/// take's own descriptor says SHORTENED (part 5's shortened message at Stop and recovery), never
/// PRESS_LOST (the lost-press message); every frame the buffer held is in the file, once.
#[test]
fn a_late_latch_with_one_frame_before_it_still_held_keeps_a_one_frame_shortened_lead() {
    use transit_audio_io::take_origin::flags;
    let l = latch_with_held("press-buffer-one", 1);
    assert_eq!(l.lead, press::PressLead::Written { frames: 1 });
    assert_eq!(l.decision, (flags::SHORTENED, 1), "shortened, not lost");
    assert_eq!(l.descriptor, (flags::SHORTENED, 1), "the take's own descriptor says it");
    assert_eq!(l.file, l.held, "from the one frame held before the latch, each frame once");
    assert!(l.approximate);
}

/// Nothing before the latch still held (the buffer's oldest frame is the latch): the press is
/// lost, said by this take's own descriptor (PRESS_LOST, lead 0: part 5's lost-press message for
/// this take at Stop and recovery), and the take keeps everything from the latch, each frame once.
#[test]
fn a_late_latch_with_nothing_before_it_still_held_loses_the_press_and_keeps_the_take_from_the_latch() {
    use transit_audio_io::take_origin::flags;
    let l = latch_with_held("press-buffer-none", 0);
    assert_eq!(l.lead, press::PressLead::None, "no lead written");
    assert_eq!(l.decision, (flags::PRESS_LOST, 0), "lost, not shortened");
    assert_eq!(l.descriptor, (flags::PRESS_LOST, 0), "the take's own descriptor says it");
    assert_eq!(l.file, l.held, "from the latch, each frame once");
    assert!(l.approximate);
}

/// [`clocked_start`] whose input mapping is serviced later, by the caller (`mapping.service(map, now)`).
fn late_clocked_start(latch: u64, press: u64) -> (start::Reader, start::mapping::InputStart, start::mapping::Mapping, device_clock::ClockMap, u64) {
    let key = input_key();
    let map = device_clock::ClockMap::linear_for_test(key, 1_000_000_000, RATE as u32);
    let now = 1_000_000_000;
    let host = |frame: u64| map.frame_to_host(key, frame, now).unwrap();
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(75));
    let reader = control.prepare_pressed(start::Press { host_ns: host(press), fallback: None }).unwrap();
    let (mapping, input_start) = start::mapping::pair(reader.clone(), key);
    let point = start::Point { host_ns: host(latch), ..point() };
    assert!(publisher.start(reader.ticket(), point));
    assert_eq!(input_start.frame(), Ok(None), "not mapped yet");
    (reader, input_start, mapping, map, now)
}

/// Never a refusal: a press older than what the history keeps starts the take at the earliest
/// frame kept, marked approximate.
#[test]
fn a_press_the_history_no_longer_holds_starts_at_the_earliest_frame_kept() {
    // Four seconds of history at 48 kHz: 750 blocks of 256. Pump 800 before the arm.
    let (armed_at, after) = (800, 4);
    let (_fake, recorder) = pumped(armed_at, after);
    let latch = armed_at * BLOCK + 100;
    let kept_from = (armed_at + after) * BLOCK - recorder.input_history().capacity();
    let press = kept_from - 1_000;
    let (reader, input_start) = clocked_start(latch, press);
    let (path, takes) = take("press-exhausted");
    let (takes, error) = write_takes_started(&recorder.shared, takes, 1, Some(gate(&reader, input_start)));
    assert!(error.is_none(), "{error:?}");
    assert_eq!(takes.len(), 1);
    assert_eq!(decode(&path)[0], frames(kept_from..(armed_at + after) * BLOCK));
    assert!(approximate(&reader));
}

/// A press placed after its latch (its clock put it there): the take starts at the latch, marked.
#[test]
fn a_press_after_its_latch_starts_the_take_at_the_latch_marked() {
    let (_fake, recorder) = pumped(40, 8);
    let latch = 40 * BLOCK + 300;
    let (reader, input_start) = clocked_start(latch, latch + 50);
    let (path, takes) = take("press-after-latch");
    let (takes, error) = write_takes_started(&recorder.shared, takes, 1, Some(gate(&reader, input_start)));
    assert!(error.is_none(), "{error:?}");
    assert_eq!(takes.len(), 1);
    assert_eq!(decode(&path)[0], frames(latch..48 * BLOCK));
    assert_eq!(recorder.press_lead(), press::PressLead::None);
    assert!(approximate(&reader));
}

/// A press fallback read from another open of the input (a reopen between the press and the
/// latch): no lead from the wrong history; the take starts at its latch.
#[test]
fn a_press_from_another_open_of_the_input_keeps_no_lead() {
    let (_fake, recorder) = pumped(40, 8);
    let latch = 40 * BLOCK + 300;
    let generation = recorder.input_history().generation();
    let (reader, input_start) = degraded_start(latch, Some(start::PressFallback { generation: generation + 1_000, frame: latch - 500 }));
    let (path, takes) = take("press-stale");
    let (takes, error) = write_takes_started(&recorder.shared, takes, 1, Some(gate(&reader, input_start)));
    assert!(error.is_none(), "{error:?}");
    assert_eq!(takes.len(), 1);
    assert_eq!(decode(&path)[0], frames(latch..48 * BLOCK));
    assert_eq!(recorder.press_lead(), press::PressLead::None);
}

/// History samples pass the take's `finite` filter and loss counting, as live ones do: a NaN
/// captured before the arm is a counted zero in the take.
#[test]
fn history_frames_pass_the_finite_filter_and_are_counted() {
    let shared = Shared::with_history(CaptureRing::new(1 << 14), history::InputHistory::new(RATE as u32, 1));
    let mut before = frames(0..1_000);
    before[600] = f32::NAN;
    shared.history.write(0, &before);
    shared.start_capture();
    {
        let _lease = shared.begin_capture().unwrap();
        let after = frames(1_000..2_000);
        shared.history.write(1_000, &after);
        shared.capture_at(1_000, &after, 1);
    }
    shared.stop_capture();
    let generation = shared.history.generation();
    let (reader, input_start) = degraded_start(1_200, Some(start::PressFallback { generation, frame: 500 }));
    let (path, takes) = take("press-finite");
    let (takes, error) = write_takes_started(&shared, takes, 1, Some(gate(&reader, input_start)));
    assert!(error.is_none(), "{error:?}");
    assert_eq!(takes.len(), 1);
    let mut expected = frames(500..2_000);
    expected[100] = 0.0;
    assert_eq!(decode(&path)[0], expected);
    assert_eq!(
        shared.losses.report(0, RATE as u32).as_deref(),
        Some("1 invalid input samples (not a number or infinite) recorded as silence"),
        "the NaN is counted"
    );
}

/// Review N9: a controller arrival of 0 is an event without a host stamp, not a press at host time
/// zero (which would make the whole replay ring press lead): the press falls back to its admission
/// time, here none (a recorder without an input clock), never to 0.
#[test]
fn an_unstamped_controller_arrival_is_not_a_press_at_host_time_zero() {
    let r = Recorder::detached("in");
    assert_eq!(r.press(Some(5)).map(|p| p.host_ns), Some(5), "a stamped arrival is the press");
    assert_ne!(r.press(Some(0)).map(|p| p.host_ns), Some(0), "an unstamped arrival is not a press at host time 0");
    assert_eq!(r.press(Some(0)), r.press(None), "it is the press admission gives");
}

/// Stereo frame-index input: channel 1 is [`frames`], channel 2 its negation, interleaved.
fn stereo(range: std::ops::Range<u64>) -> Vec<f32> {
    range.flat_map(|f| [f as f32 / 1e6, -(f as f32 / 1e6)]).collect()
}

/// A stereo recorder on the scripted fake, its real capture callback fed `callback`-frame blocks up
/// to `arm` with nothing armed and from `arm` to `end` armed; returns the capture FIFO's contents.
fn pumped_stereo(callback: u64, arm: u64, end: u64) -> (ab::fake::FakeBackend, Recorder, Vec<f32>) {
    let format = ab::Format::new(RATE as u32, 2, ab::SampleFormat::F32);
    let fake = ab::fake::FakeBackend::new(format).named("ASIO", "duplex").with_capture(2, false);
    let recorder = Recorder::open_through(&crate::AudioConfig::default(), &fake).unwrap();
    let pump = |from: u64| {
        let data = stereo(from..from + callback);
        assert!(fake.pump_capture(callback as usize, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 2 }));
    };
    (0..arm / callback).for_each(|k| pump(k * callback));
    recorder.shared.start_capture();
    (arm / callback..end / callback).for_each(|k| pump(k * callback));
    recorder.shared.stop_capture();
    let mut fifo = Vec::new();
    recorder.shared.drain_capture(&mut fifo);
    (fake, recorder, fifo)
}

/// Review N2: the history-to-FIFO split at the writer itself (`WriterStart::write`), swept over
/// device callback sizes 1, 7, 32, 128, 480 and 512 and writer pop sizes 1, 7, 64, 333 and 8,192,
/// with the press before the arm (inside a callback) and after it, and the latch inside a callback
/// and inside a pop: every frame from the press is in the take once, in order, on both channels.
#[test]
fn the_history_to_fifo_split_is_exact_at_every_callback_and_pop_size() {
    for callback in [1u64, 7, 32, 128, 480, 512] {
        let arm = (1_000 / callback + 1) * callback;
        let end = arm + 1_500_u64.div_ceil(callback) * callback;
        let latch = arm + 299;
        for press in [arm - 205, arm + 75] {
            let (_fake, recorder, fifo) = pumped_stereo(callback, arm, end);
            assert_eq!(fifo, stereo(arm..end), "callback {callback}: the FIFO holds every frame from the arm");
            for pop in [1usize, 7, 64, 333, 8_192] {
                let case = format!("callback {callback}, pop {pop}, press {press}, arm {arm}, latch {latch}");
                recorder.shared.lead.reset();
                let generation = recorder.input_history().generation();
                let (reader, input_start) = degraded_start(latch, Some(start::PressFallback { generation, frame: press }));
                let path = transit_test_support::TestDir::file("press-split-sweep", "wav");
                let _ = std::fs::remove_file(&path);
                let mut takes = vec![TakeWriter::create(TrackId(1), vec![0, 1], path.to_path_buf(), RATE as u32).unwrap()];
                let history = start::History::new(2, RATE as usize * 4).with_early_cap(RATE / 10);
                let mut gate = WriterStart { reader: reader.clone(), history, input_start, placed: false, next: None, lead: press::Lead::default() };
                for chunk in fifo.chunks(pop * 2) {
                    gate.write(&recorder.shared, &mut takes, chunk, 2).unwrap();
                }
                takes[0].write_header();
                drop(takes);
                let decoded = decode(&path);
                let expected = stereo(press..end);
                assert_eq!(decoded[0], expected.iter().step_by(2).copied().collect::<Vec<_>>(), "{case}: channel 1");
                assert_eq!(decoded[1], expected.iter().skip(1).step_by(2).copied().collect::<Vec<_>>(), "{case}: channel 2");
                assert_eq!(recorder.press_lead(), press::PressLead::Written { frames: latch - press }, "{case}");
            }
        }
    }
}
