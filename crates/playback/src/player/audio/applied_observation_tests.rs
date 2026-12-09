//! Stopped device clock observations (ADR 0043 section 5: "Stopped idle generation requires clock
//! observations, not transport render spans"; installment 2b) through the real callback: while
//! stopped with a valid presentation mapping the callback publishes a stopped span at its first block
//! boundary and then once 4800 output frames went by since its last record (within one block), each
//! with the fitted map's host time and time per frame; the publishing allocates nothing and takes no
//! lock (the callback's whole fill measured). Nothing opens a device; every time is injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::tests::{drained, fill};
use super::*;
use crate::device_clock::ClockMap;
use transit_model::Session;

const H0: u64 = 1_000_000_000;

/// A quarter of a second stopped, in blocks of 64 frames, on a device clock 30 ppm slow: every record
/// is a stopped span of the fitted map, the first at frame 0 and each later one 4800 to 4863 frames
/// after the one before; publishing them allocates nothing.
#[test]
fn the_callback_publishes_stopped_clock_observations_without_allocating() {
    let (control, mut audio, _shared) = super::super::tests::fixture_session(48_000, Arc::new(Session::default()));
    let (publisher, mut consumer) = channel(1);
    audio.set_applied(publisher);
    let map = ClockMap::linear_ns_for_test(audio.transport.clock_key, H0, 1e9 / 48_000.0 * 1.000_03);
    audio.transport.clock_map = Some(map);
    audio.transport.clock_now = Some(H0);
    let mut out = [0.0f32; 128];
    let ((), heap) = transit_rt::testing::measure(|| {
        for _ in 0..12_000 / 64 {
            super::super::tests::fill(&mut audio, &mut out);
        }
    });
    assert!(heap.is_zero(), "{heap:?}");
    let records = drained(&mut consumer);
    assert_eq!(records.len(), 3, "frames 0, about 4800 and about 9600: {records:?}");
    let fs = map.femtoseconds_per_frame();
    for e in &records {
        assert_eq!((e.kind, e.playing, e.action, e.span_frames), (AppliedKind::Span, false, None, 4_800), "{e:?}");
        assert_eq!(e.frame_fs, fs);
        assert_eq!(e.host_ns, map.frame_to_host(map.key, e.output_frame, H0).ok());
    }
    assert_eq!(records[0].output_frame, 0);
    for pair in records.windows(2) {
        let gap = pair[1].output_frame - pair[0].output_frame;
        assert!((4_800..4_800 + 64).contains(&gap), "{gap} frames between observations");
    }
    // Without a valid presentation mapping nothing is published.
    audio.transport.clock_map = None;
    for _ in 0..12_000 / 64 {
        fill(&mut audio, 64);
    }
    assert!(drained(&mut consumer).is_empty(), "no observation without a fitted map");
    control.retire(audio.plans, audio.actions);
}
