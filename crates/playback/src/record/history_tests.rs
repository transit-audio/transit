//! The shared input history (ADR 0073 rule 3.13, step S5): every proof by a frame-index input,
//! each sample carrying its own frame and channel, so a frame read from the wrong place, torn or
//! overwritten shows as a wrong value.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// Frame `f`, channel `c` of the frame-index input: a value no other sample has (below 2^24, so
/// exact in `f32`, for the stretches these tests write).
fn sample(f: u64, c: usize, ch: usize) -> f32 {
    ((f * ch as u64 + c as u64) % (1 << 24)) as f32
}

fn block(first: u64, frames: usize, ch: usize) -> Vec<f32> {
    (first..first + frames as u64).flat_map(|f| (0..ch).map(move |c| sample(f, c, ch))).collect()
}

/// Every frame of `span` in `data` is the frame-index input's, whole.
fn assert_frames(span: Span, data: &[f32], ch: usize) {
    assert_eq!(data.len() as u64, (span.to - span.from) * ch as u64, "{span:?}");
    for (k, frame) in data.chunks(ch).enumerate() {
        let f = span.from + k as u64;
        for (c, x) in frame.iter().enumerate() {
            assert_eq!(*x, sample(f, c, ch), "frame {f} channel {c} of {span:?}");
        }
    }
}

#[test]
fn the_committed_read_names_the_exclusive_end_and_every_frame_before_it_reads_back() {
    let h = InputHistory::with_frames(48_000, 2, 1_000);
    assert_eq!(h.committed(), None, "nothing written yet");
    let mut out = Vec::new();
    assert_eq!(h.read(h.generation(), 0, &mut out).unwrap(), Span { from: 0, to: 0 });
    h.write(0, &block(0, 256, 2));
    assert_eq!(h.committed(), Some(Committed { generation: h.generation(), from: 0, end: 256 }), "the first frame not committed");
    let span = h.read(h.generation(), 100, &mut out).unwrap();
    assert_eq!(span, Span { from: 100, to: 256 });
    assert_frames(span, &out, 2);
    // Asking past the end gives nothing, and says so at the end.
    assert_eq!(h.read(h.generation(), 300, &mut out).unwrap(), Span { from: 300, to: 300 });
    assert!(out.is_empty());
}

#[test]
fn a_read_returns_whole_frames_as_written_and_where_retention_begins_after_wrapping() {
    for block_frames in [64, 256, 1024] {
        let h = InputHistory::with_frames(48_000, 3, 1_000);
        let mut first = 0;
        while first < 5_000 {
            h.write(first, &block(first, block_frames, 3));
            first += block_frames as u64;
        }
        let mut out = Vec::new();
        let span = h.read(h.generation(), 0, &mut out).unwrap();
        assert_eq!(span, Span { from: first - 1_000, to: first }, "block {block_frames}: the last 1,000 frames");
        assert_frames(span, &out, 3);
    }
}

/// Deterministic overwrite: the writer has claimed a block and overwritten part of the oldest
/// frames, but not committed it. A read then returns none of the frames the claim covers, though
/// the committed end still says they were held.
#[test]
fn a_frame_the_writer_has_claimed_for_overwriting_is_never_returned() {
    let h = InputHistory::with_frames(48_000, 2, 1_000);
    h.write(0, &block(0, 1_000, 2));
    let next = block(1_000, 100, 2);
    let (start, end) = h.begin(1_000, next.len()).unwrap();
    // Half the block copied: slots of frames 0..50 now hold frames 1000..1050.
    h.copy(1_000, &next[..100], start, start + 50);
    let mut out = Vec::new();
    let span = h.read(h.generation(), 0, &mut out).unwrap();
    assert_eq!(span, Span { from: 100, to: 1_000 }, "frames 0..100 are claimed: not retained");
    assert_frames(span, &out, 2);
    h.copy(1_000, &next, start + 50, end);
    h.commit(end, 200);
    let span = h.read(h.generation(), 0, &mut out).unwrap();
    assert_eq!(span, Span { from: 100, to: 1_100 });
    assert_frames(span, &out, 2);
}

/// The callback overwriting while readers read, on real threads: every frame a read returns is
/// the frame it claims to be, whole. A prime capacity and blocks of every size from 1 to 300
/// frames put the overwrite at every slot.
///
/// It also counts the reads that met the race (the writer claimed frames of the read's range while
/// it copied, so the read returned less than was retained when it began: `span.from` past both
/// the frame asked for and `span.to - 997`). With two or more CPUs the count must be above zero, so
/// a pass shows the overwrite happened mid-read and was caught, not that it never happened; on one
/// CPU it is printed only (the writer then runs only between the reader's time slices).
#[test]
fn concurrent_reads_never_return_a_torn_or_overwritten_frame() {
    const CH: usize = 3;
    let h = Arc::new(InputHistory::with_frames(48_000, CH, 997));
    let done = Arc::new(AtomicBool::new(false));
    let writer = {
        let (h, done) = (Arc::clone(&h), Arc::clone(&done));
        std::thread::spawn(move || {
            let mut first = 0u64;
            let mut size = 1usize;
            let mut data = Vec::with_capacity(300 * CH);
            while first < 3_000_000 {
                data.clear();
                data.extend((first..first + size as u64).flat_map(|f| (0..CH).map(move |c| sample(f, c, CH))));
                h.write(first, &data);
                first += size as u64;
                size = size % 300 + 1;
            }
            done.store(true, Ordering::Release);
        })
    };
    let (mut reads, mut frames, mut raced, mut out) = (0u64, 0u64, 0u64, Vec::new());
    while !done.load(Ordering::Acquire) || reads < 1_000 {
        let Some(c) = h.committed() else {
            std::hint::spin_loop();
            continue;
        };
        let from = c.end.saturating_sub(997 + (reads % 400));
        let span = h.read(c.generation, from, &mut out).unwrap();
        assert!(span.from >= from && span.to >= span.from);
        assert_frames(span, &out, CH);
        if span.from > from.max(span.to.saturating_sub(997)) {
            raced += 1;
        }
        reads += 1;
        frames += span.to - span.from;
    }
    writer.join().unwrap();
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    println!("input history stress: {reads} reads checked {frames} frames; {raced} reads met an overwrite mid-read ({cpus} CPUs)");
    assert!(frames > 0, "the reads returned frames: {reads} reads");
    if cpus >= 2 {
        assert!(raced > 0, "no read met the writer mid-read in {reads} reads: the race this test is for was not exercised");
    }
}

#[test]
fn a_block_that_does_not_follow_starts_a_new_run_and_nothing_before_it_is_returned() {
    let h = InputHistory::with_frames(48_000, 1, 1_000);
    h.write(0, &block(0, 100, 1));
    h.write(500, &block(500, 100, 1));
    let mut out = Vec::new();
    let span = h.read(h.generation(), 0, &mut out).unwrap();
    assert_eq!(span, Span { from: 500, to: 600 }, "frames 100..500 were never written; 0..100 belong to an earlier run");
    assert_frames(span, &out, 1);
    // A block overlapping what is held keeps only its new frames.
    h.write(550, &block(550, 100, 1));
    let span = h.read(h.generation(), 500, &mut out).unwrap();
    assert_eq!(span, Span { from: 500, to: 650 });
    assert_frames(span, &out, 1);
}

#[test]
fn a_read_naming_another_generation_is_refused() {
    let (a, b) = (InputHistory::new(48_000, 2), InputHistory::new(48_000, 2));
    assert_ne!(a.generation(), b.generation());
    a.write(0, &block(0, 64, 2));
    let mut out = Vec::new();
    assert_eq!(b.read(a.generation(), 0, &mut out), Err(Stale { asked: a.generation(), current: b.generation() }));
}

#[test]
fn after_a_cut_no_block_is_history() {
    let h = InputHistory::with_frames(48_000, 2, 1_000);
    h.write(0, &block(0, 64, 2));
    h.cut();
    assert_eq!(h.write(64, &block(64, 64, 2)), 0);
    let mut out = Vec::new();
    assert_eq!(h.read(h.generation(), 0, &mut out).unwrap(), Span { from: 0, to: 64 }, "what came before the cut stays readable");
}

/// N1 of the review: the committed-frame read is one consistent pair of the current run, never an
/// end of 0, an end from the run before, or an end after a cut.
#[test]
fn the_committed_read_is_none_until_a_frame_of_the_current_run_is_committed() {
    // A first block of no frames commits nothing: no `end - 1` to take.
    let h = InputHistory::with_frames(48_000, 2, 1_000);
    h.write(0, &[]);
    assert_eq!(h.committed(), None, "an end of 0");
    h.write(0, &block(0, 100, 2));
    assert_eq!(h.committed(), Some(Committed { generation: h.generation(), from: 0, end: 100 }));
    // A new run's first block claimed but not committed: the end is the old run's.
    let (start, end) = h.begin(500, 200).unwrap();
    assert_eq!(h.committed(), None, "the old run's end with the new run's origin");
    h.copy(500, &block(500, 100, 2), start, end);
    h.commit(end, 200);
    assert_eq!(h.committed(), Some(Committed { generation: h.generation(), from: 500, end: 600 }));
    // After a cut the input is being reopened: no committed frame is current.
    h.cut();
    assert_eq!(h.committed(), None, "an end after a cut");
}

/// A block larger than the whole ring keeps its last ring's worth of frames, each where it
/// belongs; a partial trailing frame is not kept; a block that goes backward changes nothing.
#[test]
fn an_oversized_block_a_partial_frame_and_a_backward_block() {
    let h = InputHistory::with_frames(48_000, 3, 100);
    assert_eq!(h.write(0, &block(0, 250, 3)), 300, "the last 100 frames of 250");
    let mut out = Vec::new();
    let span = h.read(h.generation(), 0, &mut out).unwrap();
    assert_eq!(span, Span { from: 150, to: 250 });
    assert_frames(span, &out, 3);
    // Ten frames and two samples of an eleventh: whole frames only.
    let mut partial = block(250, 11, 3);
    partial.truncate(32);
    assert_eq!(h.write(250, &partial), 30);
    assert_eq!(h.committed().map(|c| c.end), Some(260));
    // Backward, wholly behind what is held: nothing.
    assert_eq!(h.write(200, &block(200, 40, 3)), 0);
    let span = h.read(h.generation(), 0, &mut out).unwrap();
    assert_eq!(span, Span { from: 160, to: 260 });
    assert_frames(span, &out, 3);
}

/// The size is capped at the capture FIFO's limit: unchanged at ordinary widths, under four
/// seconds for a very wide fast input (2.73 s at 64 channels and 192 kHz), never an allocation the
/// open could abort on.
#[test]
fn the_history_is_capped_at_the_capture_fifos_limit() {
    assert_eq!(frames_for(48_000, 2), 192_000, "four seconds");
    assert_eq!(frames_for(48_000, 12), 192_000, "four seconds at 12 channels");
    assert_eq!(frames_for(192_000, 64), MAX_SAMPLES / 64);
    assert_eq!(frames_for(192_000, 64), 524_288);
    assert_eq!(format!("{:.2}", 524_288.0 / 192_000.0), "2.73");
    assert!(frames_for(192_000, 64) * 64 <= MAX_SAMPLES);
    assert_eq!(frames_for(48_000, 0), 0);
}

/// Storage that cannot be had is an error, not an abort, and the input then has a history that
/// holds nothing: writes keep nothing and reads find nothing.
#[test]
fn storage_that_cannot_be_had_leaves_an_empty_history_not_an_abort() {
    assert!(InputHistory::try_with_frames(48_000, 64, usize::MAX / 256).is_err(), "too large to allocate");
    let h = InputHistory::with_frames(48_000, 64, usize::MAX / 256);
    assert_eq!((h.capacity(), h.storage_bytes()), (0, 0));
    assert_eq!(h.write(0, &block(0, 64, 64)), 0);
    assert_eq!(h.committed(), None);
}

#[test]
fn the_handoff_takes_every_frame_once_in_order_and_says_where_a_gap_is() {
    let mut taken = Vec::new();
    let mut handoff = Handoff::new(10, 2);
    // The history from 10 to 100, then a live block from 90 that overlaps it, then the next.
    taken.extend_from_slice(handoff.take(10, &block(10, 90, 2)).unwrap());
    taken.extend_from_slice(handoff.take(90, &block(90, 64, 2)).unwrap());
    assert!(handoff.take(100, &block(100, 50, 2)).unwrap().is_empty(), "nothing new");
    taken.extend_from_slice(handoff.take(154, &block(154, 64, 2)).unwrap());
    assert_eq!(handoff.next(), 218);
    assert_frames(Span { from: 10, to: 218 }, &taken, 2);
    assert_eq!(handoff.take(300, &block(300, 1, 2)), Err(Gap { from: 218, to: 300 }));
    assert_eq!(handoff.next(), 218, "nothing taken past a gap");
}

/// What it costs: four seconds of every channel, measured as the allocation it makes, and a
/// write and a read into a reserved buffer that allocate nothing.
#[test]
fn its_storage_is_four_seconds_of_every_channel_and_writing_allocates_nothing() {
    for (rate, ch, bytes) in [(48_000, 2, 1_536_000u64), (48_000, 12, 9_216_000), (96_000, 2, 3_072_000), (44_100, 1, 705_600)] {
        let (h, made) = transit_rt::testing::measure(|| InputHistory::new(rate, ch));
        assert_eq!(h.storage_bytes() as u64, bytes);
        assert_eq!(made.allocs, 1, "one allocation: {made:?}");
        assert_eq!(made.bytes, bytes, "{rate} Hz, {ch} channels");
        let data = block(0, 1_024, ch);
        let (copied, wrote) = transit_rt::testing::measure(|| h.write(0, &data));
        assert!(wrote.is_zero(), "{wrote:?}");
        assert_eq!(copied, 1_024 * ch, "one copy of the block");
        let mut out = Vec::with_capacity(1_024 * ch);
        let (span, read) = transit_rt::testing::measure(|| h.read(h.generation(), 0, &mut out).unwrap());
        assert!(read.is_zero(), "{read:?}");
        assert_frames(span, &out, ch);
    }
}
