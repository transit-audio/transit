//! The shared input history in the capture callback and across a recorder's life (ADR 0073 rule
//! 3.13, step S5, its infrastructure half): written by every callback, armed or not, with one
//! copy and no allocation; the exact handoff from history to the live capture; kept across takes;
//! fresh at every open. Frame-index inputs throughout: each sample carries its frame and channel.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::history::{Handoff, InputHistory, Span};
use super::*;
use transit_audio_backend::fake::{FakeBackend, SliceSource};

/// Frame `f`, channel `c` of the frame-index input, offset by `mark` (an open's own values).
fn sample(f: u64, c: usize, ch: usize, mark: u64) -> f32 {
    ((mark + f * ch as u64 + c as u64) % (1 << 24)) as f32
}

fn frames(first: u64, n: usize, ch: usize, mark: u64) -> Vec<f32> {
    (first..first + n as u64).flat_map(|f| (0..ch).map(move |c| sample(f, c, ch, mark))).collect()
}

fn assert_frames(from: u64, data: &[f32], ch: usize, mark: u64) {
    for (k, frame) in data.chunks(ch).enumerate() {
        let f = from + k as u64;
        for (c, x) in frame.iter().enumerate() {
            assert_eq!(*x, sample(f, c, ch, mark), "frame {f} channel {c}");
        }
    }
}

/// A callback's samples in two chunks, split at frame `at`, running `between` after the first: a
/// reader acting in the middle of a callback.
struct Split<'a> {
    data: &'a [f32],
    channels: usize,
    at: usize,
    between: &'a mut dyn FnMut(),
}

impl ab::CaptureSource for Split<'_> {
    fn chunks(&mut self, each: &mut dyn FnMut(usize, &[f32])) {
        let cut = (self.at * self.channels).min(self.data.len());
        each(0, &self.data[..cut]);
        (self.between)();
        if cut < self.data.len() {
            each(self.at, &self.data[cut..]);
        }
    }
}

const CH: usize = 2;

fn format() -> ab::Format {
    ab::Format::new(48_000, CH as u16, ab::SampleFormat::F32)
}

/// A take whose writer starts from the history at frame `F`, five blocks before the arm, and then
/// continues from the live capture: every frame from `F` exactly once, in order. The history is
/// read at a callback boundary and in the middle of a callback (between its chunks), at buffers of
/// 64, 256 and 1024 frames.
#[test]
fn a_take_from_the_history_then_live_has_every_frame_once_in_order() {
    for block in [64usize, 256, 1024] {
        for mid in [block, block / 2 + 3, 1] {
            let shared = Arc::new(Shared::with_history(CaptureRing::new(1 << 18), InputHistory::new(48_000, CH)));
            let monitor = InputRing::new(CH, 48_000);
            let (clock, _reader) = crate::device_clock::stream_clock(crate::device_clock::Direction::Input, 48_000).unwrap();
            let (mut capture, _error) = capture_callbacks(&shared, &monitor, clock, None, None, None);
            let mut next = 0u64;
            let mut pump = |capture: &mut ab::CaptureCallback, n: usize, between: &mut dyn FnMut()| {
                for k in 0..n {
                    let data = frames(next, block, CH, 0);
                    let mut nothing = || {};
                    let last = k + 1 == n;
                    let mut source = Split {
                        data: &data,
                        channels: CH,
                        at: if last { mid } else { block },
                        between: if last { &mut *between } else { &mut nothing },
                    };
                    capture(&mut ab::CaptureBlock::new(block, ab::Stamp::INVALID, format(), &mut source));
                    next += block as u64;
                }
            };
            // The input runs with nothing armed: the history fills.
            pump(&mut capture, 8, &mut || {});
            // The take's arm: the live capture admits from the next callback on.
            shared.start_capture();
            pump(&mut capture, 2, &mut || {});
            // The press, five blocks before the arm (mid-block), read from the history during the
            // next callback, between its two chunks.
            let from = 3 * block as u64 + 7;
            let mut handoff = Handoff::new(from, CH);
            let mut taken = Vec::new();
            let mut read = None;
            pump(&mut capture, 1, &mut || {
                let mut out = Vec::new();
                let span = shared.history.read(shared.history.generation(), from, &mut out).unwrap();
                read = Some((span, out));
            });
            let (span, out) = read.take().unwrap();
            assert_eq!(span, Span { from, to: 10 * block as u64 + mid as u64 }, "block {block}, read at {mid}");
            taken.extend_from_slice(handoff.take(span.from, &out).unwrap());
            pump(&mut capture, 3, &mut || {});
            // The live capture, from the arm's first frame on, overlapping what the history gave.
            let mut live = Vec::new();
            shared.ring.pop_all(&mut live);
            let first = shared.first_frame.load(Ordering::Acquire);
            assert_eq!(first, 8 * block as u64);
            taken.extend_from_slice(handoff.take(first, &live).unwrap());
            transit_mix::unmark_audio_thread();
            assert_eq!(handoff.next(), 14 * block as u64);
            assert_eq!(taken.len(), (14 * block - from as usize) * CH, "block {block}, read at {mid}: no frame twice, none missing");
            assert_frames(from, &taken, CH, 0);
        }
    }
}

/// The callback's added work is one copy of each block into the history, with or without a take,
/// and it allocates nothing.
#[test]
fn every_callback_copies_its_block_into_the_history_once_and_allocates_nothing() {
    let shared = Arc::new(Shared::with_history(CaptureRing::new(1 << 16), InputHistory::new(48_000, CH)));
    let monitor = InputRing::new(CH, 48_000);
    let (clock, _reader) = crate::device_clock::stream_clock(crate::device_clock::Direction::Input, 48_000).unwrap();
    let (mut capture, _error) = capture_callbacks(&shared, &monitor, clock, None, None, None);
    let data = frames(0, 256, CH, 0);
    let ((), heap) = transit_rt::testing::measure(|| {
        for k in 0..20 {
            if k == 10 {
                shared.start_capture();
            }
            let mut source = SliceSource { data: &data, channels: CH };
            capture(&mut ab::CaptureBlock::new(256, ab::Stamp::INVALID, format(), &mut source));
        }
    });
    transit_mix::unmark_audio_thread();
    assert!(heap.is_zero(), "{heap:?}");
    assert_eq!(shared.history.copied_samples(), 20 * 256 * CH as u64, "one copy per block, armed or not");
    assert_eq!(shared.history.committed().map(|c| c.end), Some(20 * 256));
}

fn opened(fake: &FakeBackend) -> Recorder {
    let plan = ab::Backend::plan_capture(fake, &ab::InputWish::default()).unwrap();
    let recorder = Recorder::build(fake, &plan.endpoint, &plan.attempts[0], None, None, false).unwrap();
    recorder.start().unwrap();
    recorder
}

/// Pump `n` callbacks of `block` frames of the frame-index input (with `mark`) from `*next` on.
fn pump(fake: &FakeBackend, format: ab::Format, next: &mut u64, n: usize, block: usize, mark: u64) {
    let ch = usize::from(format.channels);
    for _ in 0..n {
        let data = frames(*next, block, ch, mark);
        assert!(fake.pump_capture(block, ab::Stamp::INVALID, format, &mut SliceSource { data: &data, channels: ch }));
        *next += block as u64;
    }
    transit_mix::unmark_audio_thread();
}

/// The history belongs to the input, not to a take: punch after punch, a quick arm then finish
/// with no callback between, and finishing a take leave it running with every frame in place.
#[test]
fn the_history_runs_on_across_takes_punch_after_punch() {
    let dir = transit_test_support::TestDir::new("history-across-takes");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let fake = FakeBackend::new(format()).with_capture(CH as u16, false);
    let mut recorder = opened(&fake);
    let generation = recorder.input_history().generation();
    let mut next = 0;
    pump(&fake, format(), &mut next, 10, 256, 0);
    for pass in 0..3 {
        recorder.arm(vec![(TrackId(1), vec![0], dir.join(format!("Punch_{pass}.wav")))]).unwrap();
        pump(&fake, format(), &mut next, 4, 256, 0);
        let (takes, problem) = recorder.finish();
        assert_eq!((takes.len(), problem), (1, None), "pass {pass}");
        pump(&fake, format(), &mut next, 2, 256, 0);
    }
    // Armed and finished before any callback.
    recorder.arm(vec![(TrackId(1), vec![0], dir.join("Quick.wav"))]).unwrap();
    let _ = recorder.finish();
    pump(&fake, format(), &mut next, 1, 256, 0);
    let history = recorder.input_history();
    assert_eq!(history.generation(), generation, "the same history throughout");
    assert_eq!(history.committed().map(|c| c.end), Some(next));
    let mut out = Vec::new();
    let span = history.read(generation, 0, &mut out).unwrap();
    assert_eq!(span, Span { from: 0, to: next }, "every frame since the open, none lost to a take's start or end");
    assert_frames(0, &out, CH, 0);
    drop(recorder);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A reset request ends the history at once, like the take; the reopen, a new rate and a new
/// channel count each build a fresh history of their own generation, holding none of the old
/// open's frames, sized for the new open.
#[test]
fn a_reset_cuts_the_history_and_every_reopen_starts_a_fresh_one() {
    let mut old = Vec::new();
    for error in [ab::StreamError::ResetRequested, ab::StreamError::Stalled] {
        let fake = FakeBackend::new(format()).with_capture(CH as u16, false);
        let recorder = opened(&fake);
        let mut next = 0;
        pump(&fake, format(), &mut next, 4, 256, 0);
        assert!(fake.inject_error(ab::Direction::Input, error));
        pump(&fake, format(), &mut next, 2, 256, 0);
        let history = recorder.input_history();
        old.push(history.generation());
        assert_eq!(history.committed(), None, "{error:?}: no current committed frame after the cut");
        let mut out = Vec::new();
        assert_eq!(history.read(history.generation(), 0, &mut out).unwrap(), Span { from: 0, to: 1_024 }, "{error:?}: nothing after it");
        drop(recorder);
    }

    for (rate, channels) in [(48_000u32, CH as u16), (44_100, CH as u16), (48_000, 4)] {
        let format = ab::Format::new(rate, channels, ab::SampleFormat::F32);
        let fake = FakeBackend::new(format).with_capture(channels, false);
        let recorder = opened(&fake);
        let history = recorder.input_history();
        assert!(!old.contains(&history.generation()));
        assert_eq!((history.rate(), history.channels()), (rate, usize::from(channels)));
        assert_eq!(history.capacity(), u64::from(rate) * 4);
        assert_eq!(history.committed(), None, "a fresh history holds nothing");
        let mut out = Vec::new();
        assert!(old.iter().all(|g| history.read(*g, 0, &mut out).is_err()), "the old opens' generations are refused");
        let mut next = 0;
        pump(&fake, format, &mut next, 3, 256, 1_000_000);
        let span = history.read(history.generation(), 0, &mut out).unwrap();
        assert_eq!(span, Span { from: 0, to: 768 });
        assert_frames(0, &out, usize::from(channels), 1_000_000);
    }
}

/// What the history adds to the capture callback, measured (printed, not asserted: no wall-clock
/// assertion): the same callbacks through a recorder's shared state without and with it. A bench,
/// ignored in test runs: `cargo test -p transit-playback --lib -- --ignored
/// the_history_cost_per_callback_is_measured --nocapture --test-threads=1`.
#[test]
#[ignore = "a bench: prints the added time per callback, asserts nothing"]
fn the_history_cost_per_callback_is_measured() {
    for ch in [2usize, 12] {
        for block in [64usize, 256, 1024] {
            let format = ab::Format::new(48_000, ch as u16, ab::SampleFormat::F32);
            let mut cost = [0f64; 2];
            for (i, with) in [false, true].into_iter().enumerate() {
                let history = if with { InputHistory::new(48_000, ch) } else { InputHistory::with_frames(0, 0, 0) };
                let shared = Arc::new(Shared::with_history(CaptureRing::new(1 << 16), history));
                let monitor = InputRing::new(ch, 48_000);
                let (clock, _reader) = crate::device_clock::stream_clock(crate::device_clock::Direction::Input, 48_000).unwrap();
                let (mut capture, _error) = capture_callbacks(&shared, &monitor, clock, None, None, None);
                let data = frames(0, block, ch, 0);
                let calls = 4_000;
                let mut best = f64::MAX;
                for _ in 0..5 {
                    let started = Instant::now();
                    for _ in 0..calls {
                        let mut source = SliceSource { data: &data, channels: ch };
                        capture(&mut ab::CaptureBlock::new(block, ab::Stamp::INVALID, format, &mut source));
                    }
                    best = best.min(started.elapsed().as_nanos() as f64 / f64::from(calls));
                }
                cost[i] = best;
            }
            transit_mix::unmark_audio_thread();
            println!(
                "input history: {ch} channels, {block} frames: callback {:.0} ns without, {:.0} ns with, +{:.0} ns",
                cost[0],
                cost[1],
                cost[1] - cost[0]
            );
        }
    }
}

/// A take recorded through the callback is the same file, byte for byte, whether the input has a
/// history or none (an input whose history storage could not be had records as before). Both runs
/// are at this head; the comparison against the base's files is the baseline harness's
/// (`placement_matches_the_baseline`, ADR 0073 section 7).
#[test]
fn a_take_file_is_the_same_with_no_history_as_with_one() {
    let dir = transit_test_support::TestDir::new("history-byte-identical");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut files = Vec::new();
    for with in [false, true] {
        let history = if with { InputHistory::new(48_000, CH) } else { InputHistory::with_frames(0, 0, 0) };
        let shared = Arc::new(Shared::with_history(CaptureRing::new(1 << 16), history));
        let monitor = InputRing::new(CH, 48_000);
        let (clock, _reader) = crate::device_clock::stream_clock(crate::device_clock::Direction::Input, 48_000).unwrap();
        let (mut capture, _error) = capture_callbacks(&shared, &monitor, clock, None, None, None);
        let mut next = 0u64;
        for k in 0..12 {
            if k == 4 {
                shared.start_capture();
            }
            let data = frames(next, 256, CH, 0);
            let mut source = SliceSource { data: &data, channels: CH };
            capture(&mut ab::CaptureBlock::new(256, ab::Stamp::INVALID, format(), &mut source));
            next += 256;
        }
        transit_mix::unmark_audio_thread();
        shared.stop_capture();
        let path = dir.join(format!("Take_{with}.wav"));
        let (takes, problem) = write_takes(&shared, vec![TakeWriter::create(TrackId(1), vec![0, 1], path.clone(), 48_000).unwrap()], CH);
        assert_eq!((takes.len(), problem), (1, None));
        files.push(std::fs::read(&path).unwrap());
    }
    assert!(files[0].len() > 44, "the take holds audio");
    assert_eq!(files[0], files[1], "byte-identical take files");
    let _ = std::fs::remove_dir_all(&dir);
}

/// System Audio rides on the same capture callback (`tap.widen` in `capture_callbacks`, no
/// callback of its own): the history holds the device's channels and the loopback pair, every
/// frame once, at the frames the device delivered them.
#[test]
fn the_history_holds_the_system_audio_pair_beside_the_device_channels() {
    let device = format();
    let fake = FakeBackend::new(device).with_capture(CH as u16, false).with_loopback(device);
    let plan = ab::Backend::plan_capture(&fake, &ab::InputWish::default()).unwrap();
    let mut recorder = Recorder::build(&fake, &plan.endpoint, &plan.attempts[0], None, None, true).unwrap();
    recorder.start().unwrap();
    recorder.attach_system_audio(crate::system_audio::open_on(&fake, None));
    assert_eq!((recorder.channels, recorder.input_history().channels()), (4, 4));
    let browser: Vec<f32> = (0..480).flat_map(|_| [0.5, -0.5]).collect();
    for _ in 0..6 {
        assert!(fake.pump_loopback(480, &mut SliceSource { data: &browser, channels: 2 }));
    }
    let mut next = 0;
    pump(&fake, device, &mut next, 4, 480, 0);
    let history = recorder.input_history();
    let mut out = Vec::new();
    let span = history.read(history.generation(), 0, &mut out).unwrap();
    assert_eq!(span, Span { from: 0, to: 1_920 }, "every frame once");
    for (f, frame) in out.chunks(4).enumerate() {
        let f = f as u64;
        assert_eq!(frame[..2], [sample(f, 0, CH, 0), sample(f, 1, CH, 0)], "frame {f}: the device's channels");
        assert!(frame[2..].iter().all(|x| x.is_finite()), "frame {f}: the pair");
    }
    // A threshold, not the exact 0.5: the pair comes through the band-limited reader, whose first
    // frames depend on its fill trim (review r2 N6).
    assert!(out.chunks(4).any(|frame| frame[2] > 0.25 && frame[3] < -0.25), "the loopback reached the history");
}

/// A System Audio pair that is kept out of the mix (it is not heard) is in the history all the
/// same: what a record start or a punch reads back is the capture, not the mix's silence.
#[test]
fn the_history_holds_a_system_audio_pair_that_is_not_heard() {
    let device = format();
    let fake = FakeBackend::new(device).with_capture(CH as u16, false).with_loopback(device);
    let plan = ab::Backend::plan_capture(&fake, &ab::InputWish::default()).unwrap();
    let mut recorder = Recorder::build(&fake, &plan.endpoint, &plan.attempts[0], None, None, true).unwrap();
    recorder.start().unwrap();
    recorder.attach_system_audio(crate::system_audio::open_on(&fake, None));
    let browser: Vec<f32> = (0..480).flat_map(|_| [0.5, -0.5]).collect();
    // Two packets ahead, as the capture's line holds before it delivers.
    for _ in 0..2 {
        assert!(fake.pump_loopback(480, &mut SliceSource { data: &browser, channels: 2 }));
    }
    let mut next = 0;
    for reason in [
        crate::system_audio::Monitoring::NotChecked,
        crate::system_audio::Monitoring::OwnOutput,
        crate::system_audio::Monitoring::Unknown,
        crate::system_audio::Monitoring::AsioSession,
        crate::system_audio::Monitoring::NoOutput,
    ] {
        recorder.monitor.set_system_monitoring(reason);
        assert_eq!(recorder.monitor.withheld_system_channels(), Some((2, 2)), "{reason:?}: kept out of the mix");
        let from = next;
        for _ in 0..4 {
            assert!(fake.pump_loopback(480, &mut SliceSource { data: &browser, channels: 2 }));
        }
        pump(&fake, device, &mut next, 4, 480, 0);
        let history = recorder.input_history();
        let mut out = Vec::new();
        let span = history.read(history.generation(), from, &mut out).unwrap();
        assert_eq!(span, Span { from, to: next }, "{reason:?}: every frame of the pass");
        let carried = out.chunks(4).filter(|frame| frame[2] > 0.25 && frame[3] < -0.25).count();
        assert!(carried > 480, "{reason:?}: the history holds the pair as captured ({carried} of {} frames)", out.len() / 4);
    }
}

/// The capture callback commits each block to the input's history before the capture FIFO
/// receives it, whatever the block and its chunking (the independent read's F1): the history is
/// never behind what the take writer reads, which the press lead relies on when the writer's
/// buffer has let go of its start (`press::Lead::begin`, the `oldest` block).
#[test]
fn the_callback_commits_each_block_to_the_history_before_the_capture_fifo() {
    for block in [1usize, 64, 256, 1024] {
        for mid in [block, block / 2 + 1] {
            let shared = Arc::new(Shared::with_history(CaptureRing::new(1 << 18), InputHistory::new(48_000, CH)));
            let monitor = InputRing::new(CH, 48_000);
            let (clock, _reader) = crate::device_clock::stream_clock(crate::device_clock::Direction::Input, 48_000).unwrap();
            let (mut capture, _error) = capture_callbacks(&shared, &monitor, clock, None, None, None);
            shared.start_capture();
            for k in 0..6 {
                let data = frames((k * block) as u64, block, CH, 0);
                let mut nothing = || {};
                let mut source = Split { data: &data, channels: CH, at: mid, between: &mut nothing };
                capture(&mut ab::CaptureBlock::new(block, ab::Stamp::INVALID, format(), &mut source));
            }
            transit_mix::unmark_audio_thread();
            let mut live = Vec::new();
            shared.ring.pop_all(&mut live);
            assert_eq!(live.len(), 6 * block * CH, "block {block}, split at {mid}: the FIFO received every block");
            assert_eq!(
                shared.fifo_before_history.load(Ordering::Relaxed),
                0,
                "block {block}, split at {mid}: no block reached the FIFO before the history held it"
            );
        }
    }
}
