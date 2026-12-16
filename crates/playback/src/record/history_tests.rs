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
/// It also counts and prints the reads that met the race (the writer claimed frames of the read's
/// range while it copied, so the read returned less than was retained when it began: `span.from`
/// past both the frame asked for and `span.to - 997`), so a run's log shows whether the overwrite
/// happened mid-read and was caught. The count is printed, not asserted: whether the two threads
/// meet mid-read is the scheduler's (pinned to one or two CPUs, 3 of 10 local runs met no race).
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
    println!("input history stress: {reads} reads checked {frames} frames; {raced} reads met an overwrite mid-read");
    assert!(frames > 0, "the reads returned frames: {reads} reads");
}

/// The reader's fence on a weakly ordered CPU (landing condition 4): the race the fence closes is
/// a claim load satisfied before the slot loads it must follow. In the test above a read loads
/// about 3,000 slots (997 frames, three channels) and the frames the writer overwrites are the
/// OLDEST, loaded first, thousands of loads before the claim: far outside any core's reorder
/// window, so removing the fence cannot show there (the arm64 run's mutated build passed it).
/// Here the ring holds 4 frames of one channel and the writer writes one or two frames at a time,
/// so every read is four slot loads next to the claim load, and every write overwrites the slot
/// a read loads first: a claim read early (stale) beside a slot already overwritten returns the
/// wrong frame. Read at 1, 2 and 4 reading threads; the reads that met an overwrite are counted
/// and printed as evidence the race ran.
#[test]
fn short_reads_of_a_tiny_ring_never_return_an_overwritten_frame() {
    const CAP: u64 = 4;
    const FRAMES: u64 = 4_000_000;
    let (mut reads, mut raced, mut bad) = (0u64, 0u64, Vec::new());
    for readers in [1usize, 2, 4] {
        let h = Arc::new(InputHistory::with_frames(48_000, 1, CAP as usize));
        let done = Arc::new(AtomicBool::new(false));
        let ready = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let threads: Vec<_> = (0..readers)
            .map(|_| {
                let (h, done, ready) = (Arc::clone(&h), Arc::clone(&done), Arc::clone(&ready));
                std::thread::spawn(move || {
                    let (mut reads, mut raced, mut bad, mut out) = (0u64, 0u64, Vec::new(), Vec::with_capacity(CAP as usize));
                    ready.fetch_add(1, Ordering::AcqRel);
                    while !done.load(Ordering::Acquire) {
                        let Some(c) = h.committed() else {
                            std::hint::spin_loop();
                            continue;
                        };
                        let from = c.end.saturating_sub(CAP);
                        let span = h.read(c.generation, from, &mut out).unwrap();
                        reads += 1;
                        if span.from > from.max(span.to.saturating_sub(CAP)) {
                            raced += 1;
                        }
                        for (k, x) in out.iter().enumerate() {
                            let f = span.from + k as u64;
                            if *x != sample(f, 0, 1) && bad.len() < 5 {
                                bad.push(format!("frame {f} channel 0 of {span:?} held frame {x}"));
                            }
                        }
                    }
                    (reads, raced, bad)
                })
            })
            .collect();
        // Every reading thread runs before the writer starts: a handshake, not a wait on the clock.
        while ready.load(Ordering::Acquire) < readers {
            std::hint::spin_loop();
        }
        let mut first = 0u64;
        let mut data = [0f32; 2];
        while first < FRAMES {
            let size = 1 + (first % 2) as usize;
            for (k, x) in data.iter_mut().enumerate().take(size) {
                *x = sample(first + k as u64, 0, 1);
            }
            h.write(first, &data[..size]);
            first += size as u64;
        }
        done.store(true, Ordering::Release);
        for t in threads {
            let (r, n, b) = t.join().unwrap();
            reads += r;
            raced += n;
            bad.extend(b);
        }
    }
    println!("tiny ring stress: {reads} reads; {raced} reads met an overwrite mid-read");
    assert!(reads > 0, "the readers read");
    assert!(bad.is_empty(), "{} bad, first: {:?}", bad.len(), bad.first());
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

/// A writer's schedule for [`committed_pairs_under_new_runs_oversized_and_empty_blocks`]: blocks of
/// 1 to 40 frames, one in 20 larger than the ring (61 to 182 frames), one in 20 empty, and one in 23
/// after a gap (a new run); with, for every committed end, the run's first frame the writer holds at
/// that commit. Deterministic (xorshift).
fn pair_schedule(total: u64, cap: u64) -> (Vec<(u64, usize)>, std::collections::HashMap<u64, u64>) {
    let mut r = 0x9e37_79b9_7f4a_7c15u64;
    let (mut first, mut blocks, mut pairs) = (0u64, Vec::new(), std::collections::HashMap::new());
    let (mut held, mut origin): (u64, Option<u64>) = (0, None);
    while first < total {
        r ^= r << 13;
        r ^= r >> 7;
        r ^= r << 17;
        let size = match r % 20 {
            0 => cap as usize + (r as usize >> 8) % (2 * cap as usize),
            1 => 0,
            _ => 1 + (r as usize >> 8) % 40,
        };
        if r % 23 == 3 {
            first += 1 + (r >> 20) % 200;
        }
        blocks.push((first, size));
        let end = first + size as u64;
        let running = origin.is_some();
        if !(running && end <= held) {
            let start = if running { first.max(held) } else { first }.max(end.saturating_sub(cap));
            if !running || first > held {
                origin = Some(start);
            }
            held = end;
            if let Some(o) = origin.filter(|o| *o < end) {
                pairs.insert(end, o);
            }
        }
        first += size as u64;
    }
    (blocks, pairs)
}

/// The committed-frame read on real threads, with new runs, blocks larger than the ring and empty
/// blocks (review r2's `pair_stress`): every `Some` pair three concurrent readers see is exactly the
/// (run start, end) the writer held when it committed that end, and every frame a read of that run
/// returns is the frame it names. The writer's schedule is fixed, so the readers stop when it does.
#[test]
fn committed_pairs_under_new_runs_oversized_and_empty_blocks() {
    const CH: usize = 3;
    const CAP: u64 = 61;
    let (blocks, pairs) = pair_schedule(4_000_000, CAP);
    let (blocks, pairs) = (Arc::new(blocks), Arc::new(pairs));
    let (mut some, mut bad) = (0u64, Vec::new());
    // Four rounds of the same schedule, each on a fresh history: more chances to meet the race.
    for _ in 0..4 {
        let h = Arc::new(InputHistory::with_frames(48_000, CH, CAP as usize));
        let done = Arc::new(AtomicBool::new(false));
        let writer = {
            let (h, done, blocks) = (Arc::clone(&h), Arc::clone(&done), Arc::clone(&blocks));
            std::thread::spawn(move || {
                let mut data = Vec::new();
                for &(first, size) in blocks.iter() {
                    data.clear();
                    data.extend(block(first, size, CH));
                    h.write(first, &data);
                }
                done.store(true, Ordering::Release);
            })
        };
        let readers: Vec<_> = (0..3)
            .map(|_| {
                let (h, done, pairs) = (Arc::clone(&h), Arc::clone(&done), Arc::clone(&pairs));
                std::thread::spawn(move || {
                    let (mut some, mut bad, mut out) = (0u64, Vec::new(), Vec::new());
                    while !done.load(Ordering::Acquire) {
                        let Some(c) = h.committed() else {
                            std::hint::spin_loop();
                            continue;
                        };
                        some += 1;
                        if pairs.get(&c.end) != Some(&c.from) || c.from >= c.end {
                            bad.push(format!("pair {c:?}, the writer held {:?}", pairs.get(&c.end)));
                        }
                        let span = h.read(c.generation, c.from, &mut out).unwrap();
                        for (k, frame) in out.chunks(CH).enumerate() {
                            let f = span.from + k as u64;
                            if (0..CH).any(|ch| frame[ch] != sample(f, ch, CH)) {
                                bad.push(format!("frame {f} of {span:?}"));
                                break;
                            }
                        }
                    }
                    (some, bad)
                })
            })
            .collect();
        writer.join().unwrap();
        for reader in readers {
            let (s, b) = reader.join().unwrap();
            some += s;
            bad.extend(b);
        }
    }
    println!("input history pairs: {some} committed pairs checked, {} bad", bad.len());
    assert!(bad.is_empty(), "{} bad, first: {:?}", bad.len(), bad.first());
}

/// The handoff from history to live at callback sizes 32, 128, 512, 480, 7 and 1, each callback
/// whole or split into two chunks (at 1 frame and at half plus 3): the history written up to a chunk
/// boundary `p`, the take starting `back` frames before it (0, 1, half a block plus 3, a block,
/// three blocks less one, five blocks) or inside the chunk after it (1 frame and half that chunk
/// in, where the live chunk holding the start is cut), the live chunks beginning anywhere from four chunks before
/// `p` to two after. Every frame from the start is taken once, in order, or the exact gap between
/// the history's end and the first live chunk is reported (review r2 N5, its probe ported).
#[test]
fn the_handoff_is_exact_at_every_callback_size_and_split() {
    const CH: usize = 2;
    let mut cases = 0;
    for b in [32u64, 128, 512, 480, 7, 1] {
        for c in [0u64, 1, b / 2 + 3] {
            let mut chunks = Vec::new();
            let mut at = 0;
            while at < 40 * b {
                if c > 0 && c < b {
                    chunks.push((at, c));
                    chunks.push((at + c, b - c));
                } else {
                    chunks.push((at, b));
                }
                at += b;
            }
            let stop = chunks[chunks.len() - 1].0;
            for pi in 8..chunks.len() - 8 {
                let p = chunks[pi].0;
                for li in pi.saturating_sub(4)..=(pi + 2) {
                    let l = chunks[li].0;
                    // Starts before the history's end, and inside the chunk after it (the history
                    // does not hold the start yet: the live chunk holding it is taken from it on).
                    let before =
                        [0u64, 1, b / 2 + 3, b, 3 * b - 1, 5 * b].into_iter().filter(|back| *back <= p && *back <= 1_900).map(|back| p - back);
                    let inside = [1u64, chunks[pi].1 / 2 + 1].into_iter().filter(|ahead| *ahead < chunks[pi].1).map(|ahead| p + ahead);
                    for f in before.chain(inside) {
                        let h = InputHistory::with_frames(48_000, CH, 2_000);
                        for &(first, n) in &chunks[..pi] {
                            h.write(first, &block(first, n as usize, CH));
                        }
                        let (mut handoff, mut got, mut out) = (Handoff::new(f, CH), Vec::new(), Vec::new());
                        let span = h.read(h.generation(), f, &mut out).unwrap();
                        assert_eq!(span.from, f, "retained");
                        let mut gap = handoff.take(span.from, &out).map(|x| got.extend_from_slice(x)).err();
                        for &(first, n) in chunks.iter().filter(|(s, _)| *s >= l && *s < stop) {
                            if gap.is_some() {
                                break;
                            }
                            gap = handoff.take(first, &block(first, n as usize, CH)).map(|x| got.extend_from_slice(x)).err();
                        }
                        let case = format!("block {b} split {c} history to {p} live from {l} start {f}");
                        if l > p.max(f) {
                            let g = gap.unwrap_or_else(|| panic!("{case}: a gap must be reported"));
                            assert_eq!((g.from, g.to), (p.max(f), l), "{case}");
                        } else {
                            assert!(gap.is_none(), "{case}: {gap:?}");
                            assert_eq!(got, block(f, (stop - f) as usize, CH), "{case}");
                        }
                        cases += 1;
                    }
                }
            }
        }
    }
    println!("handoff sweep: {cases} cases");
}
