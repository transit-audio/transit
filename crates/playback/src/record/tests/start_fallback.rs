//! #587's writer move: a start whose established frame lies less than one block (and less than
//! 100 ms) before the first frame captured after arm starts the take there, marked approximate. It
//! is not a timing inference; the start itself is placed from the input's observed timing. The
//! remembered-map projection #587 also added is retired: a start no observations establish is
//! refused with its reason.
use super::*;
use crate::device_clock::{self, ClockFitter, ClockKey, ClockMap, Direction, Observation, Quality, Stamp};
use transit_audio_backend as ab;

const RATE: u64 = 48_000;
const BLOCK: u64 = 2048;

fn ns(frames: u64) -> u64 {
    (u128::from(frames) * 1_000_000_000 / u128::from(RATE)) as u64
}

/// Input block `k` holds frames [k*BLOCK, (k+1)*BLOCK) and is delivered at its end. `delay` is the
/// capture delay the stream reports, in frames: 0 stamps the first frame at the callback.
fn block(key: ClockKey, k: u64, delay: u64, late_ns: u64) -> Observation {
    let callback = ns((k + 1) * BLOCK) + late_ns;
    Observation {
        key,
        first_frame: k * BLOCK,
        frames: BLOCK as u32,
        nominal_rate: RATE as u32,
        stamp: Stamp {
            host_callback_ns: 1_000_000_000 + callback,
            backend_callback_ns: callback as i64,
            backend_frame_ns: (callback - ns(delay)) as i64,
            quality: Quality::BackendEstimate,
            offset_uncertainty_ns: None,
            discontinuity: false,
        },
    }
}

fn fitted(delay: u64, blocks: u64) -> (ClockKey, ClockFitter, ClockMap) {
    let (_, clock) = device_clock::stream_clock(Direction::Input, RATE as u32).unwrap();
    let key = clock.key();
    drop(clock);
    let mut fitter = ClockFitter::new(key);
    for k in 0..blocks {
        let _ = fitter.observe(block(key, k, delay, 0));
    }
    let map = fitter.map().unwrap();
    (key, fitter, map)
}

/// The observation history of [`block`]s `0..blocks` with capture delay `delay`, as the clock
/// worker would hold it.
fn observed(key: ClockKey, delay: u64, blocks: u64) -> start::observed::History {
    let mut history = start::observed::History::new(key, RATE as u32);
    for k in 0..blocks {
        let _ = history.push(block(key, k, delay, 0));
    }
    history
}

fn point(host_ns: u64) -> start::Point {
    start::Point { host_ns, output_frame: 9_000, position: crate::timeline_map::Position { sample: 0, fraction: 0, denominator: 1 } }
}

/// Mono frames whose value is their device frame, scaled into range.
fn frames(range: std::ops::Range<u64>) -> Vec<f32> {
    range.map(|f| f as f32 / 1e6).collect()
}

/// Case 1 of #587, through the recorder's real input callback on a scripted separate input: the
/// stream reports a capture delay of 0 at a 2048-frame period, and the start is applied 100 frames
/// after arming. The start then maps 1848 frames before the first frame captured after arm (less
/// than one block): the take starts at that first retained frame and is marked approximate.
#[test]
fn a_start_less_than_one_block_before_the_first_frame_after_arm_starts_the_take_there_approximately() {
    let armed_at = 21;
    let (key, _, map) = fitted(0, armed_at);
    let start_host = 1_000_000_000 + ns(armed_at * BLOCK + 200);
    let now = 1_000_000_000 + ns(armed_at * BLOCK) + 5_000_000;
    let mapped = map.host_to_frame(key, start_host, now).unwrap();
    assert_eq!(mapped, (armed_at - 1) * BLOCK + 200, "a zero delay maps one period early");
    for duplex in [false, true] {
        let fake =
            ab::fake::FakeBackend::new(ab::Format::new(RATE as u32, 1, ab::SampleFormat::F32)).named("ALSA", "pipewire").with_capture(1, false);
        let mut recorder = Recorder::open_through(&crate::AudioConfig::default(), &fake).unwrap();
        let format = ab::Format::new(RATE as u32, 1, ab::SampleFormat::F32);
        let pump = |k: u64| {
            let data = frames(k * BLOCK..(k + 1) * BLOCK);
            assert!(fake.pump_capture(BLOCK as usize, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 1 }));
        };
        (0..armed_at).for_each(pump);
        recorder.shared.start_capture();
        (armed_at..armed_at + 3).for_each(pump);
        recorder.shared.stop_capture();

        let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(587));
        let reader = control.prepare().unwrap();
        let (mut mapping, input_start) = start::mapping::pair(reader.clone(), key);
        assert!(publisher.start_placed(reader.ticket(), point(start_host), duplex.then_some(mapped), false));
        // The input observed eight more blocks after arm: the start's frame is established.
        let placed_at = 1_000_000_000 + ns((armed_at + 8) * BLOCK) + 5_000_000;
        assert!(mapping.service(Some(&observed(key, 0, armed_at + 8)), Some(placed_at)));
        assert_eq!(input_start.frame(), Ok(Some(mapped)));

        let path = transit_test_support::TestDir::file(&format!("start-before-history-{duplex}"), "wav");
        let _ = std::fs::remove_file(&path);
        let takes = vec![TakeWriter::create(TrackId(1), vec![0], path.to_path_buf(), RATE as u32).unwrap()];
        let history = start::History::new(1, RATE as usize * 4).with_early_cap(RATE / 10);
        let gate = WriterStart::new(reader.clone(), history, input_start);
        let (takes, error) = write_takes_started(&recorder.shared, takes, 1, Some(gate));
        assert!(error.is_none(), "duplex {duplex}: {error:?}");
        assert_eq!(takes.len(), 1, "duplex {duplex}");
        assert_eq!(decode(&path)[0], frames(armed_at * BLOCK..(armed_at + 3) * BLOCK), "duplex {duplex}");
        assert_eq!(reader.fallback().map(|f| f.approximate), Some(true), "duplex {duplex}: the moved start must be marked approximate");
        std::fs::remove_file(path).unwrap();
        recorder.finish();
    }
}

/// A start further than one block before the retained history is still refused: the input did
/// not keep those frames, and moving the take further would misplace it by more than a block.
#[test]
fn a_start_a_block_or_more_before_the_retained_history_is_still_refused() {
    let mut history = start::History::new(1, 64).with_early_cap(1000);
    history.set_block(16);
    history.push(100, &[0.0; 16], |_| panic!("pending take wrote audio")).unwrap();
    history.set_start(84);
    assert_eq!(history.push(116, &[0.0; 16], |_| panic!("refused take wrote audio")), Err(start::OUTSIDE_HISTORY));
    assert!(!history.moved());
}

/// #587 review F1: the tolerance is capped (a recorder caps it at 100 ms) whatever block the
/// input once delivered; within the cap the start still moves.
#[test]
fn the_move_tolerance_is_capped() {
    for (start, moved) in [(90, false), (95, true)] {
        let mut history = start::History::new(1, 64).with_early_cap(8);
        history.set_block(16);
        history.push(100, &[0.0; 16], |_| panic!("pending take wrote audio")).unwrap();
        history.set_start(start);
        let mut written = 0;
        let result = history.push(116, &[0.0; 16], |data| written += data.len());
        assert_eq!(result.is_ok(), moved, "start {start}");
        assert_eq!(history.moved(), moved, "start {start}");
        assert_eq!(written, if moved { 32 } else { 0 }, "start {start}");
    }
}

/// #587 review F1: a writer late enough that the bounded history evicted frames is refused as
/// before, even within a block of the oldest retained frame: moving the start there would drop
/// audio the input captured.
#[test]
fn a_start_before_evicted_history_is_refused_not_moved() {
    let mut history = start::History::new(1, 16).with_early_cap(1000);
    history.set_block(16);
    history.push(100, &[0.0; 16], |_| panic!("pending take wrote audio")).unwrap();
    history.push(116, &[0.0; 16], |_| panic!("pending take wrote audio")).unwrap();
    history.set_start(110);
    assert_eq!(history.push(132, &[0.0; 16], |_| panic!("refused take wrote audio")), Err(start::OUTSIDE_HISTORY));
    assert!(!history.moved());
}

/// Design section d, replacing #587's late-observation and invalidation tests: a start before
/// missing evidence is placed from its own segment. 2048 frames, clean; the start is the middle of
/// block 20; block 22 is stamped `Invalid` (no declaration) and every later stamp is 20 ms late (a
/// dropout during it). The placement segment ends at 21 (before side 16 to 20, the after side 21,
/// cut by the boundary): Exact 41,984 within a frame, committed when 22 is admitted. The veto
/// comparison across 22 is not clean and concerns only later starts. Never approximate, never a
/// projection through a remembered map (no map is offered at all).
#[test]
fn a_start_before_missing_evidence_is_placed_from_its_own_segment() {
    let (_, clock) = device_clock::stream_clock(Direction::Input, RATE as u32).unwrap();
    let key = clock.key();
    drop(clock);
    let mut history = observed(key, BLOCK, 21);
    let start_host = 1_000_000_000 + ns(20 * BLOCK + 1_024);
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(587));
    let reader = control.prepare().unwrap();
    let (mut mapping, input_start) = start::mapping::pair(reader.clone(), key);
    assert!(publisher.start_placed(reader.ticket(), point(start_host), None, false));
    let mut committed = None;
    for k in 21..40 {
        let mut o = block(key, k, BLOCK, if k > 22 { 20_000_000 } else { 0 });
        if k == 22 {
            o.stamp.quality = Quality::Invalid;
        }
        let _ = history.push(o);
        if mapping.service(Some(&history), Some(o.stamp.host_callback_ns + 1_000_000)) {
            committed = Some(k);
            break;
        }
        assert_eq!(input_start.frame(), Ok(None), "pending until block {k}");
    }
    assert_eq!(committed, Some(22), "committed when block 22 is admitted");
    let frame = input_start.frame().unwrap().unwrap();
    assert!(frame.abs_diff(41_984) <= 1, "placed from its own segment: {frame}");
    // The three outcomes: the Invalid stamp after the start lies in Exact's span (the second before
    // the start through the decision), so the start is Estimated on its own segment's level.
    assert_eq!(reader.fallback().map(|f| f.approximate), Some(true), "estimated, never exact");
}

/// #587 with #184: a take whose start was moved to the first frame after arm reports a later ring
/// overflow from that frame, the take's actual first sample, not from the mapped start.
#[test]
fn a_moved_start_measures_its_losses_from_the_takes_first_frame() {
    let (arm_first, mapped) = (21 * BLOCK, 20 * BLOCK + 200);
    let path = transit_test_support::TestDir::file("moved-start-losses", "wav");
    let _ = std::fs::remove_file(&path);
    let takes = vec![TakeWriter::create(TrackId(1), vec![0], path.to_path_buf(), RATE as u32).unwrap()];
    let shared = Shared::new(CaptureRing::new(8192));
    shared.start_capture();
    shared.block_frames.store(BLOCK, Ordering::Relaxed);
    {
        let _lease = shared.begin_capture().unwrap();
        assert_eq!(shared.capture_at(arm_first, &frames(arm_first..arm_first + 2 * BLOCK), 1), 0);
        // The ring has room for two more blocks: the second half of these four is refused.
        assert_eq!(shared.capture_at(arm_first + 2 * BLOCK, &frames(arm_first + 2 * BLOCK..arm_first + 6 * BLOCK), 1), 2 * BLOCK as usize);
    }
    shared.stop_capture();
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(587));
    let reader = control.prepare().unwrap();
    let (mut mapping, input_start) = start::mapping::pair(reader.clone(), ClockKey { generation: 9, domain: 9, direction: Direction::Input });
    // A start the output placed without a host time and the input by its ordinal: 1848 frames
    // before the first frame captured after arm, so the writer moves it there.
    // The duplex input's callback published its position (the block holding `mapped` began at
    // 20 * 2048), and the clock worker's history holds that block delivered: the zero-T ordinal
    // passes the history check.
    control.input_progress().publish(arm_first, BLOCK);
    assert!(publisher.start_placed(reader.ticket(), point(0), Some(mapped), false));
    let history = start::observed::History::clean_for_test(
        ClockKey { generation: 9, domain: 9, direction: Direction::Input },
        RATE as u32,
        BLOCK as u32,
        1_000_000_000,
        arm_first + BLOCK,
    );
    assert!(mapping.service(Some(&history), None));
    let history = start::History::new(1, RATE as usize * 4).with_early_cap(RATE / 10);
    let gate = WriterStart::new(reader.clone(), history, input_start);
    let (takes, error) = write_takes_started(&shared, takes, 1, Some(gate));
    assert!(error.is_none(), "{error:?}");
    assert_eq!(takes.len(), 1);
    let audio = decode(&path).remove(0);
    assert_eq!(audio.len(), 6 * BLOCK as usize, "the take keeps its timing from the first frame after arm");
    assert_eq!(audio[..4 * BLOCK as usize], frames(arm_first..arm_first + 4 * BLOCK)[..]);
    // The loss begins at input frame 21*2048 + 4*2048, 0.17 s after the take's first frame
    // (from the mapped start it would read 0.21 s).
    assert_eq!(
        shared.losses.report(shared.dropped.load(Ordering::Relaxed), RATE as u32).as_deref(),
        Some(
            "85 ms of input lost from 0.17 s into the take: the take writer fell behind (a busy disk or a starved thread) and the take holds silence there"
        )
    );
    std::fs::remove_file(path).unwrap();
}

/// The review of 749dc9e9..6832b15c, item 3 (AUDIO LOST): one large buffer, a track armed and
/// Record pressed inside it. 48 kHz, three 5,760-frame callbacks stamped (host callback, backend
/// callback, backend capture) (1000, 0, 0), (1120, 120, 120), (1240, 240, 237) ms; arm at 1005 ms
/// (after block 0's callback: the first frame captured after arm is 5,760), start at 1010 ms. The
/// start is Estimated at frame 480, 5,280 frames before the first captured frame: beyond the
/// writer's move cap (100 ms, 4,800 frames). The design's outcome for a start that precedes the
/// available audio by more than the move allows is UNPLACED: every captured frame is kept, unplaced,
/// with the refusal's reason; the writer never deletes captured audio. (Before the fix the writer
/// failed the take with `OUTSIDE_HISTORY` and removed its file: both captured blocks were lost.)
#[test]
fn a_start_before_the_first_captured_frame_beyond_the_move_cap_keeps_the_audio_unplaced() {
    const LARGE: u64 = 5_760;
    let ms = |ms: u64| ms * 1_000_000;
    let (_, clock) = device_clock::stream_clock(Direction::Input, RATE as u32).unwrap();
    let key = clock.key();
    drop(clock);
    let stamps = [(1_000, 0, 0), (1_120, 120, 120), (1_240, 240, 237)];
    let mut history = start::observed::History::new(key, RATE as u32);
    for (k, &(host, callback, capture)) in stamps.iter().enumerate() {
        let _ = history.push(Observation {
            key,
            first_frame: k as u64 * LARGE,
            frames: LARGE as u32,
            nominal_rate: RATE as u32,
            stamp: Stamp {
                host_callback_ns: ms(host),
                backend_callback_ns: ms(callback) as i64,
                backend_frame_ns: ms(capture) as i64,
                quality: Quality::BackendEstimate,
                offset_uncertainty_ns: None,
                discontinuity: false,
            },
        });
    }
    let fake = ab::fake::FakeBackend::new(ab::Format::new(RATE as u32, 1, ab::SampleFormat::F32)).named("ALSA", "pipewire").with_capture(1, false);
    let mut recorder = Recorder::open_through(&crate::AudioConfig::default(), &fake).unwrap();
    let format = ab::Format::new(RATE as u32, 1, ab::SampleFormat::F32);
    let pump = |k: u64| {
        let data = frames(k * LARGE..(k + 1) * LARGE);
        assert!(fake.pump_capture(LARGE as usize, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 1 }));
    };
    // Block 0 before the arm (1005 ms), blocks 1 and 2 after it.
    pump(0);
    recorder.shared.start_capture();
    (1..3).for_each(pump);
    recorder.shared.stop_capture();

    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(3));
    let reader = control.prepare().unwrap();
    let (mut mapping, input_start) = start::mapping::pair(reader.clone(), key);
    assert!(publisher.start_placed(reader.ticket(), point(ms(1_010)), None, false));
    assert!(mapping.service(Some(&history), Some(ms(1_250))));
    assert_eq!(input_start.frame(), Ok(Some(480)), "the start is placed at frame 480");
    assert_eq!(reader.fallback().map(|f| f.approximate), Some(true), "Estimated");

    let path = transit_test_support::TestDir::file("start-before-capture-beyond-cap", "wav");
    let _ = std::fs::remove_file(&path);
    let kept = transit_model::refused_start_file(&path);
    let _ = std::fs::remove_file(&kept);
    let takes = vec![TakeWriter::create(TrackId(1), vec![0], path.to_path_buf(), RATE as u32).unwrap()];
    let history = start::History::new(1, RATE as usize * 4).with_early_cap(RATE / 10);
    let gate = WriterStart::new(reader.clone(), history, input_start);
    let ((takes, error), unplaced) = write_pass(&recorder.shared, takes, 1, Some(gate));
    assert_eq!(error, None, "never a failed take: the captured audio is kept");
    assert!(takes.is_empty(), "the start is not placed");
    let unplaced = unplaced.expect("the captured audio is kept unplaced");
    assert_eq!(unplaced.reason, start::OUTSIDE_HISTORY, "the refusal's own reason");
    assert_eq!(unplaced.kept, vec![(TrackId(1), kept.clone())]);
    assert!(unplaced.lost.is_empty(), "{unplaced:?}");
    assert_eq!(decode(&kept)[0], frames(LARGE..3 * LARGE), "every frame captured after arm is kept");
    std::fs::remove_file(kept).unwrap();
    recorder.finish();
}

/// The recorder's pending notice reads the take writer's placement through a second handle: it is
/// pending until the placement decides, then not.
#[test]
fn a_watching_handle_sees_the_placement_decide() {
    let (_, clock) = device_clock::stream_clock(Direction::Input, RATE as u32).unwrap();
    let key = clock.key();
    drop(clock);
    let (mut control, _publisher) = start::pair(transit_mix::EngineEpoch(14));
    let reader = control.prepare().unwrap();
    let (mapping, input_start) = start::mapping::pair(reader, key);
    let watch = input_start.watch();
    assert_eq!(watch.frame(), Ok(None), "pending");
    mapping.refuse_for_test(0);
    assert_eq!(watch.frame(), input_start.frame(), "the same placement");
    assert!(watch.frame().is_err(), "decided");
}
