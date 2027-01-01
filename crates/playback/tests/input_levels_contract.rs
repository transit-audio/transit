//! The input picker's levels through the production capture entry ([`InputRing::push`]): every
//! channel of the input is measured while watched, allocation-free, and nothing changes in what the
//! monitor FIFO delivers.
#![forbid(unsafe_code)]

use transit_playback::record::{InputRing, MonitorTelemetry};
use transit_rt::testing::measure;

#[global_allocator]
static ALLOC: transit_rt::testing::CountingAlloc = transit_rt::testing::CountingAlloc;

/// Eight channels, signal on input 6 alone (a tapped microphone nothing is routed from).
fn block(frames: usize, frame0: usize) -> Vec<f32> {
    let mut v = vec![0.0f32; frames * 8];
    for f in 0..frames {
        v[f * 8 + 5] = (((frame0 + f) as f32) * 0.05).sin() * 0.5;
    }
    v
}

#[test]
fn a_watched_push_measures_every_channel_without_heap_work() {
    let ring = InputRing::new(8, 48_000);
    let mut peaks = vec![0.0f32; 8];
    ring.levels().take(&mut peaks);
    let blocks: Vec<Vec<f32>> = (0..20).map(|b| block(256, b * 256)).collect();
    let ((), stats) = measure(|| {
        for b in &blocks {
            ring.push(b);
        }
    });
    assert!(stats.is_zero(), "the capture side allocates nothing while watched: {stats:?}");
    ring.levels().take(&mut peaks);
    assert!(peaks[5] > 0.49 && peaks[5] <= 0.5, "input 6 reads its peak: {peaks:?}");
    assert!(peaks.iter().enumerate().all(|(c, &p)| c == 5 || p == 0.0), "the silent inputs read silence: {peaks:?}");
}

#[test]
fn the_levels_leave_the_monitor_path_bit_for_bit_unchanged() {
    let (watched, plain) = (InputRing::new(8, 48_000), InputRing::new(8, 48_000));
    let mut peaks = vec![0.0f32; 8];
    watched.levels().take(&mut peaks);
    let (mut a, mut b) = (vec![vec![0.0f32; 256]; 8], vec![vec![0.0f32; 256]; 8]);
    for n in 0..8 {
        let input = block(256, n * 256);
        watched.push(&input);
        plain.push(&input);
        watched.pop_into(&mut a, 256, 48_000);
        plain.pop_into(&mut b, 256, 48_000);
        assert_eq!(a, b, "block {n}");
    }
    assert_eq!(watched.telemetry(), plain.telemetry());
    assert_eq!(watched.telemetry(), MonitorTelemetry::default());
}

#[test]
fn an_unwatched_input_measures_nothing() {
    let ring = InputRing::new(8, 48_000);
    // Never read: the lease never started.
    for n in 0..4 {
        ring.push(&block(256, n * 256));
    }
    assert!(!ring.levels().watched());
    let mut peaks = vec![1.0f32; 8];
    ring.levels().take(&mut peaks);
    assert_eq!(peaks, [0.0; 8], "nothing was kept while nobody watched");
}
