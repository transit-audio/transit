//! The sync lane (ADR 0043 amendment 2026-12-10 (2), item 1.2): supplied stamps only, no worker.
#![allow(clippy::unwrap_used)]
use crate::{InputConfig, SYNC_CAPACITY, ring::InputSink};

#[test]
fn every_clock_reaches_the_sync_lane_with_its_stamp_and_a_contiguous_ordinal() {
    // A tiny main ring: the Clocks it cannot hold still reach the sync lane.
    let (mut sink, mut input, _) = InputSink::new(&InputConfig::new(1));
    sink.push_stamped(0, 100, &[0xf8, 0x90, 60, 100, 0xf8]);
    sink.push_stamped(0, 200, &[0x80, 60, 0, 0xf8]);
    let pulses: Vec<_> = std::iter::from_fn(|| input.pop_clock()).collect();
    assert_eq!(pulses.iter().map(|p| p.ordinal).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(pulses.iter().map(|p| p.host_ns).collect::<Vec<_>>(), [100, 100, 200], "a burst shares its callback's stamp");
    // The notes consumed sequence numbers between the Clocks, never ordinals.
    assert_eq!(pulses.iter().map(|p| p.seq).collect::<Vec<_>>(), [0, 2, 4]);
    assert!(!input.take_sync_loss());
}

#[test]
fn a_full_sync_lane_is_a_sticky_loss_and_a_gap_in_the_ordinals() {
    let (mut sink, mut input, _) = InputSink::new(&InputConfig::default());
    let ((), allocations) = transit_rt::testing::measure(|| {
        for n in 0..SYNC_CAPACITY as u64 + 3 {
            sink.push_stamped(0, n, &[0xf8]);
        }
    });
    assert!(allocations.is_zero(), "{allocations:?}");
    assert!(input.take_sync_loss());
    assert!(!input.take_sync_loss(), "taking the loss clears it");
    for _ in 0..SYNC_CAPACITY {
        input.pop_clock().unwrap();
    }
    assert!(input.pop_clock().is_none());
    sink.push_stamped(0, 99_999, &[0xf8]);
    let next = input.pop_clock().unwrap();
    // Three Clocks found the lane full: their ordinals were spent, so the consumer sees the gap.
    assert_eq!(next.ordinal, SYNC_CAPACITY as u64 + 4);
}
