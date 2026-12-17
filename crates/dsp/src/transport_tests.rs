//! [`Transport::advanced`]: the transport a host hands the native calls of one cut block.
use super::Transport;

fn at(samples: i64) -> Transport {
    let quarters = samples as f64 / 24_000.0;
    let bar = (quarters / 3.0).floor();
    Transport {
        playing: true,
        recording: false,
        tempo: 120.0,
        numerator: 3,
        denominator: 4,
        samples,
        seconds: samples as f64 / 48_000.0,
        quarters,
        bar_start: bar * 3.0,
        bar: bar as i64,
    }
}

#[test]
fn a_playing_transport_advances_by_its_frames_and_crosses_bar_lines_of_its_meter() {
    // 3/4 at 120 BPM, 48 kHz: a bar is 72,000 samples. From 71,990, 16 frames cross into bar 1.
    let t = at(71_990).advanced(16, 48_000.0);
    assert_eq!((t.samples, t.bar, t.bar_start), (72_006, 1, 3.0));
    assert!((t.quarters - 72_006.0 / 24_000.0).abs() < 1e-12 && (t.seconds - 72_006.0 / 48_000.0).abs() < 1e-12);
    // Negative positions advance the same way (the bar before 0 is bar -1).
    let n = at(-48_000).advanced(16, 48_000.0);
    assert_eq!((n.samples, n.bar, n.bar_start), (-47_984, -1, -3.0));
}

#[test]
fn a_stopped_transport_and_zero_frames_stay_where_they_are() {
    let stopped = Transport { playing: false, ..at(96_000) };
    assert_eq!(stopped.advanced(16, 48_000.0), stopped);
    assert_eq!(at(96_000).advanced(0, 48_000.0), at(96_000));
    assert_eq!(at(96_000).advanced(16, 0.0), at(96_000));
}
