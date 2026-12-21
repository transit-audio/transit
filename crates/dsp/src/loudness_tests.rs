//! The live loudness meter's adapter onto the library (#869): the rate it hands over, the weights, the
//! cached reading and the refused-weights path. Bit parity with the meter as it was lives in
//! `loudness_parity_tests`.

use super::*;

/// The frames per 100 ms step as the meter rounded them before the library and as the offline meter
/// still does.
fn step_frames(sr: f32) -> u32 {
    ((sr * 0.1).round() as usize).max(1) as u32
}

/// The library's step for a rate, as its documentation states it: 100 ms rounded to the nearest frame,
/// ties up (`(hz + 5) / 10`).
fn library_step(hz: u32) -> u32 {
    (hz + 5) / 10
}

/// Every `f32` rate the meter can run at (the sanitized range, every bit pattern from 1 kHz to 1.536 MHz)
/// maps to a rate the library accepts whose step is the meter's step.
#[test]
fn every_sanitized_rate_maps_to_an_accepted_rate_with_the_same_step() {
    let (lo, hi) = (1_000.0f32.to_bits(), 1_536_000.0f32.to_bits());
    let mut checked = 0u64;
    for bits in lo..=hi {
        let sr = f32::from_bits(bits);
        let hz = library_rate(sr);
        assert!((1_000..=1_536_000).contains(&hz), "{sr}: {hz}");
        assert_eq!(library_step(hz), step_frames(sr), "{sr}: {hz}");
        checked += 1;
    }
    println!("RATE|{checked} f32 rates from 1 kHz to 1.536 MHz map to accepted library rates with the same step");
    // Integer rates keep their own value wherever the step is a whole tenth of them.
    for sr in [8_000u32, 22_050, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 384_000, 768_000] {
        assert_eq!(library_rate(sr as f32), sr);
    }
    // A rate the meter refuses becomes the 48 kHz fallback, and a rate above the range is clamped, before
    // the conversion.
    for (asked, kept) in [(f32::NAN, 48_000.0), (999.9, 48_000.0), (-1.0, 48_000.0), (f32::INFINITY, 48_000.0), (2.0e6, 1_536_000.0)] {
        let m = LiveLoudness::new(asked, 2);
        assert_eq!(m.sample_rate(), kept, "{asked}");
        assert!(m.meter.is_some(), "{asked}");
    }
}

#[test]
fn construction_is_accepted_at_the_extremes_and_for_every_width() {
    for sr in [1_000.0f32, 1_004.99, 1_005.0, 44_100.5, 1_535_999.9, 1_536_000.0] {
        for ch in 0..=CHANNELS + 1 {
            let m = LiveLoudness::new(sr, ch);
            assert!(m.meter.is_some(), "{sr} {ch}");
            assert_eq!((m.channels(), m.integrated_lufs(), m.gated_blocks()), (ch.clamp(1, CHANNELS), None, 0));
        }
    }
}

#[test]
fn layout_weights_are_the_offline_meters_and_zero_past_the_bus() {
    for ch in 1..=CHANNELS {
        let w = layout_weights(ch);
        assert!(w.iter().all(|v| v.is_finite() && *v >= 0.0), "{ch}: {w:?}");
        assert!(w[ch..].iter().all(|v| *v == 0.0), "{ch}: {w:?}");
        let expected: &[f32] = if ch == 6 { &[1.0, 1.0, 1.0, 0.0, 1.41, 1.41] } else { &[1.0; CHANNELS][..ch] };
        assert_eq!(&w[..ch], expected, "{ch}");
    }
    // Every width change goes through the library's weight reset, which accepts each of them.
    let mut m = LiveLoudness::new(48_000.0, 1);
    for to in (1..=CHANNELS).chain((1..CHANNELS).rev()).chain([6, 2, 6, 16, 6]) {
        m.set_channels(to);
        assert!(m.meter.is_some(), "to {to}");
    }
}

fn noise(seed: u32, ch: usize, amp: f32, n: usize) -> Vec<Vec<f32>> {
    (0..ch)
        .map(|c| {
            let mut s = seed.wrapping_add(31 * c as u32 + 1);
            (0..n)
                .map(|_| {
                    s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    amp * ((s >> 8) as f32 / (1u32 << 23) as f32 - 1.0)
                })
                .collect()
        })
        .collect()
}

fn assert_cache_current(m: &LiveLoudness, at: &str) {
    let meter = m.meter.as_ref().expect("measuring");
    assert_eq!(m.reading.0, meter.gated_blocks(), "{at}: count");
    assert_eq!(m.integrated_lufs().map(f32::to_bits), meter.integrated_lufs().map(f32::to_bits), "{at}: reading");
}

/// After every `process`, reset and layout change the cached pair is the library's current count and a
/// direct read of its figure, `None` included, across block sizes that straddle the 100 ms steps.
#[test]
fn the_cached_reading_is_the_librarys_after_every_call() {
    let mut m = LiveLoudness::new(48_000.0, 2);
    let mut recomputed = 0;
    let mut last = m.reading;
    for (i, (ch, block, db)) in
        [(2usize, 333usize, -20.0f32), (2, 4_800, -45.0), (6, 512, -14.0), (6, 1, -30.0), (2, 9_601, -75.0), (2, 64, -18.0)].into_iter().enumerate()
    {
        m.set_channels(ch);
        assert_cache_current(&m, "after set_channels");
        let io = noise(i as u32, ch, 10f32.powf(db / 20.0), 48_000 * 3);
        let mut at = 0;
        while at < io[0].len() {
            let n = block.min(io[0].len() - at);
            let part: Vec<Vec<f32>> = io.iter().map(|c| c[at..at + n].to_vec()).collect();
            m.process(&part, n);
            at += n;
            assert_cache_current(&m, &format!("segment {i} frame {at}"));
            if m.reading != last {
                recomputed += 1;
                last = m.reading;
            }
        }
        if i == 3 {
            m.reset();
            assert_eq!(m.reading, (0, None));
            assert_cache_current(&m, "after reset");
        }
    }
    assert!(recomputed > 0);
}

/// Same-count `set_channels`, also a request clamped onto the current count, made mid-step on a populated
/// meter, changes nothing that can be observed. Checked two ways against an uncalled twin: the state `Debug`
/// shows (rate, width, filter states, whether it measures, the cached pair) is equal, and the reading and the
/// gated count stay equal after every single frame of a further program. The library meter's own state is
/// private and not printed; its equality (step phase, partial sums, window, histogram) is shown by that
/// frame-by-frame behavior, not compared field by field.
#[test]
fn a_same_count_request_changes_nothing_observable() {
    for (ch, request) in [(1usize, 1usize), (1, 0), (2, 2), (6, 6), (16, 16), (16, 99)] {
        let io = noise(7, ch, 0.3, 48_000 * 2 + 1_234);
        let (mut x, mut y) = (LiveLoudness::new(48_000.0, ch), LiveLoudness::new(48_000.0, ch));
        x.process(&io, usize::MAX);
        y.process(&io, usize::MAX);
        assert!(x.gated_blocks() > 0);
        x.set_channels(request);
        assert_eq!(format!("{x:?}"), format!("{y:?}"), "{ch} request {request}");
        let before = x.gated_blocks();
        assert_eq!(before, y.gated_blocks());
        let more = noise(8, ch, 0.5, 48_000 * 3 / 2);
        for n in 0..more[0].len() {
            let frame: Vec<Vec<f32>> = more.iter().map(|c| vec![c[n]]).collect();
            x.process(&frame, 1);
            y.process(&frame, 1);
            assert_eq!(
                (x.integrated_lufs().map(f32::to_bits), x.gated_blocks()),
                (y.integrated_lufs().map(f32::to_bits), y.gated_blocks()),
                "{ch} request {request}, frame {n} after"
            );
        }
        assert!(x.gated_blocks() >= before + 10, "{ch}: the continuation gated blocks");
        assert_eq!(format!("{x:?}"), format!("{y:?}"), "{ch} request {request}, continued");
    }
}

/// A refused weight reset (unreachable with layout weights) stops the meter: no reading, no count, no panic,
/// and feeding or resetting it afterwards does nothing.
#[test]
fn a_refused_weight_reset_stops_measuring() {
    let mut m = LiveLoudness::new(48_000.0, 2);
    let io = noise(9, 2, 0.3, 48_000 * 2);
    m.process(&io, usize::MAX);
    assert!(m.integrated_lufs().is_some());
    let mut bad = layout_weights(2);
    bad[1] = f32::NAN;
    m.restart_with(bad);
    assert!(m.meter.is_none());
    assert_eq!((m.integrated_lufs(), m.gated_blocks()), (None, 0));
    m.process(&io, usize::MAX);
    m.reset();
    m.set_channels(6);
    m.process(&noise(10, 6, 0.3, 48_000), usize::MAX);
    assert_eq!((m.integrated_lufs(), m.gated_blocks()), (None, 0));
    // Control: the same calls on a measuring meter do read.
    let mut ok = LiveLoudness::new(48_000.0, 2);
    ok.restart_with(layout_weights(2));
    ok.process(&io, usize::MAX);
    assert!(ok.integrated_lufs().is_some());
}

#[test]
fn state_size() {
    let size = std::mem::size_of::<LiveLoudness>();
    println!("SIZE|LiveLoudness {size} bytes|Integrated<16> {} bytes", std::mem::size_of::<Integrated<CHANNELS>>());
    assert!(size > std::mem::size_of::<Integrated<CHANNELS>>());
}
