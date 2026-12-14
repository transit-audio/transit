//! ADR 0073 rule 3.13, step S5: a punch in on the fly keeps what was played from its press. The take
//! writer starts at the press frame: the frames captured before the arm come from the input's
//! shared history, the rest from the capture FIFO, each once, in order (frame-index inputs: each
//! sample is its own frame). The lead is written only once Main confirms it is in the recovery
//! plan, within a bounded hold; refused or late, it is dropped, reported, and the take starts at
//! its latch, marked approximate. Never a refusal where recording worked before.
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
    recorder.shared.lead.end_orderly();
    let (takes, error) = write_takes_started(&recorder.shared, takes, 1, Some(gate(&reader, input_start)));
    assert!(error.is_none(), "{error:?}");
    assert_eq!(takes.len(), 1);
    assert_eq!(decode(&path)[0], frames(press..(armed_at + after) * BLOCK), "every frame from the press, once, in order");
    assert_eq!(recorder.press_lead(), press::PressLead::Written { frames: 1_920 });
}

/// Write order (rule 3.12): nothing of a take with a press lead is written until Main confirms the
/// lead is in the plan; then the lead and everything since, each frame once.
#[test]
fn no_sample_is_written_before_main_confirms_the_press_lead() {
    let (_fake, recorder) = pumped(40, 12);
    let (arm, latch) = (40 * BLOCK, 40 * BLOCK + 300);
    let press = arm - 500;
    let generation = recorder.input_history().generation();
    let (reader, input_start) = degraded_start(latch, Some(start::PressFallback { generation, frame: press }));
    let (path, mut takes) = take("press-write-order");
    let mut gate = gate(&reader, input_start);
    let fifo = frames(arm..arm + 12 * BLOCK);
    gate.write(&recorder.shared, &mut takes, &fifo[..BLOCK as usize * 4], 1).unwrap();
    assert_eq!(takes[0].frames, 0, "held: nothing written");
    assert_eq!(recorder.press_lead(), press::PressLead::Holding { frames: latch - press });
    gate.write(&recorder.shared, &mut takes, &fifo[BLOCK as usize * 4..BLOCK as usize * 8], 1).unwrap();
    assert_eq!(takes[0].frames, 0, "still held");
    assert!(recorder.confirm_press_lead());
    gate.write(&recorder.shared, &mut takes, &fifo[BLOCK as usize * 8..], 1).unwrap();
    takes[0].write_header();
    drop(takes);
    assert_eq!(decode(&path)[0], frames(press..arm + 12 * BLOCK));
    assert_eq!(recorder.press_lead(), press::PressLead::Written { frames: latch - press });
}

/// Main could not write the plan: the lead is dropped, said, and the take starts at its latch,
/// marked approximate.
#[test]
fn a_refused_press_lead_is_dropped_reported_and_the_take_starts_at_its_latch() {
    let (_fake, recorder) = pumped(40, 12);
    let (arm, latch) = (40 * BLOCK, 40 * BLOCK + 300);
    let (reader, input_start) = clocked_start(latch, arm - 500);
    let (path, mut takes) = take("press-refused");
    let mut gate = gate(&reader, input_start);
    let fifo = frames(arm..arm + 12 * BLOCK);
    gate.write(&recorder.shared, &mut takes, &fifo[..BLOCK as usize * 4], 1).unwrap();
    assert!(recorder.refuse_press_lead());
    gate.write(&recorder.shared, &mut takes, &fifo[BLOCK as usize * 4..], 1).unwrap();
    takes[0].write_header();
    drop(takes);
    assert_eq!(decode(&path)[0], frames(latch..arm + 12 * BLOCK));
    assert_eq!(recorder.press_lead(), press::PressLead::Dropped(press::DropReason::Refused));
    assert!(approximate(&reader));
}

/// The hold is bounded, and the crash window closed (ruling 1): with no confirmation within
/// `HOLD_SECONDS` of input past the latch the lead is being dropped, yet nothing is written until
/// Main says its plan without the lead has landed; then the take starts at its latch, nothing lost.
#[test]
fn an_expired_press_lead_is_written_from_the_latch_only_once_main_released_it() {
    let (_fake, recorder) = pumped(40, 4);
    let (arm, latch) = (40 * BLOCK, 40 * BLOCK + 300);
    let (reader, input_start) = clocked_start(latch, arm - 500);
    let (path, mut takes) = take("press-expired");
    let mut gate = gate(&reader, input_start);
    let hold = press::HOLD_SECONDS * RATE;
    let end = latch + hold + 8 * BLOCK;
    let fifo = frames(arm..end);
    for chunk in fifo.chunks(BLOCK as usize) {
        gate.write(&recorder.shared, &mut takes, chunk, 1).unwrap();
        assert_eq!(takes[0].frames, 0, "nothing written before the release");
    }
    assert_eq!(recorder.press_lead(), press::PressLead::Dropping(press::DropReason::Expired));
    assert!(!recorder.confirm_press_lead(), "too late to confirm a lead being dropped");
    assert!(recorder.release_press_lead());
    gate.write(&recorder.shared, &mut takes, &[], 1).unwrap();
    takes[0].write_header();
    drop(takes);
    assert_eq!(recorder.press_lead(), press::PressLead::Dropped(press::DropReason::Expired));
    assert_eq!(decode(&path)[0], frames(latch..end), "from the latch, nothing lost");
    assert!(approximate(&reader));
}

/// The stated exception: when the writer's own buffer would overflow while the lead is held (no
/// confirmation and no release for about four seconds of input), the lead is dropped at once and
/// the take starts at its latch, nothing of the input lost.
#[test]
fn a_press_lead_held_until_the_writers_buffer_is_full_is_dropped_at_once() {
    let (_fake, recorder) = pumped(40, 4);
    let (arm, latch) = (40 * BLOCK, 40 * BLOCK + 300);
    let (reader, input_start) = clocked_start(latch, arm - 500);
    let (path, mut takes) = take("press-buffer-full");
    let mut gate = gate(&reader, input_start);
    let end = arm + 4 * RATE + 4 * BLOCK;
    let fifo = frames(arm..end);
    for chunk in fifo.chunks(BLOCK as usize) {
        gate.write(&recorder.shared, &mut takes, chunk, 1).unwrap();
    }
    gate.write(&recorder.shared, &mut takes, &[], 1).unwrap();
    takes[0].write_header();
    drop(takes);
    assert_eq!(recorder.press_lead(), press::PressLead::Dropped(press::DropReason::Expired));
    assert_eq!(decode(&path)[0], frames(latch..end), "from the latch, nothing lost");
    assert!(approximate(&reader));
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
    recorder.shared.lead.end_orderly();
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
    recorder.shared.lead.end_orderly();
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
    recorder.shared.lead.end_orderly();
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
    shared.lead.end_orderly();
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
                recorder.shared.lead.end_orderly();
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
