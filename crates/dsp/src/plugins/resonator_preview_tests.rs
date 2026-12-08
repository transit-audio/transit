//! The panel's strike preview (#778): the render is the instrument's own output for one strike at
//! C3, deterministic on one platform and build, its window follows how long the strike rings, its partials are the render's
//! spectral peaks, and rendering one leaves a playing instrument alone.

use super::preview::{
    COLUMNS, FFT_SIZE, MAX_SECONDS, MIN_SECONDS, NOTE, PARTIALS_FLOOR_DB, PARTIALS_HIGH_HZ, PARTIALS_LOW_HZ, RATE, Request, SEGMENT, VELOCITY,
    outline, partials, render, render_until, strike, window,
};
use super::{BLOCK, RESONATOR_INFO, ResonatorInstrument};
use crate::Plugin;

fn req(set: &[(&str, f32)]) -> Request {
    let mut r = Request::defaults();
    for (id, v) in set {
        let i = RESONATOR_INFO.params.iter().position(|p| p.id == *id).unwrap();
        r.values[i] = *v;
    }
    r
}

#[test]
fn the_strike_is_the_instruments_own_output_for_one_note_at_c3() {
    let r = req(&[("damping", 30.0), ("model", 0.0)]);
    let got = strike(&r);
    // The same instrument, set and struck the way the panel's render does, through `process`.
    let mut inst = ResonatorInstrument::new();
    for (p, v) in RESONATOR_INFO.params.iter().zip(&r.values) {
        inst.set_param(p.id, *v);
    }
    inst.prepare(48_000.0, BLOCK, 2);
    inst.note_on(0, NOTE, VELOCITY);
    let mut io = vec![vec![0.0f32; got.len()]; 2];
    inst.process(&mut io, got.len());
    let want: Vec<f32> = io[0].iter().zip(&io[1]).map(|(a, b)| (a + b) * 0.5).collect();
    assert_eq!(got.len() % super::preview::SEGMENT, 0);
    assert!(got.iter().zip(&want).all(|(a, b)| a.to_bits() == b.to_bits()), "the render is the instrument's mono output, bit for bit");
    assert!(got.iter().any(|x| *x != 0.0), "a strike sounds");
    // Negative control: another key renders differently.
    let mut other = ResonatorInstrument::new();
    for (p, v) in RESONATOR_INFO.params.iter().zip(&r.values) {
        other.set_param(p.id, *v);
    }
    other.prepare(48_000.0, BLOCK, 2);
    other.note_on(0, NOTE + 7, VELOCITY);
    let mut io = vec![vec![0.0f32; got.len()]; 2];
    other.process(&mut io, got.len());
    let fifth: Vec<f32> = io[0].iter().zip(&io[1]).map(|(a, b)| (a + b) * 0.5).collect();
    assert_ne!(fifth, want);
}

#[test]
fn the_same_request_renders_the_same_values_and_the_knobs_reach_it() {
    let r = req(&[("damping", 40.0)]);
    assert_eq!(render(&r), render(&r), "deterministic");
    let at = |structure: f32| render(&req(&[("damping", 40.0), ("structure", structure)]));
    assert_ne!(at(10.0).partials, at(90.0).partials, "Structure moves the partials");
    // Negative control: identical requests do not differ.
    assert_eq!(at(10.0), at(10.0));
}

#[test]
fn the_window_follows_how_long_the_strike_rings() {
    let short = render(&req(&[("damping", 0.0)]));
    let long = render(&req(&[("damping", 100.0)]));
    assert!((MIN_SECONDS..=MAX_SECONDS).contains(&short.window_s) && (MIN_SECONDS..=MAX_SECONDS).contains(&long.window_s));
    let ring = short.ring_s.expect("a fully damped strike dies within the budget");
    assert_eq!(short.window_s, (ring.ceil() as usize).clamp(MIN_SECONDS, MAX_SECONDS));
    assert!(long.window_s > short.window_s, "full damping rings longer: {} s against {} s", long.window_s, short.window_s);
    assert_eq!(long.window_s, MAX_SECONDS, "a strike at full damping outlasts the budget");
    assert!(long.ring_s.is_none());
    assert_eq!(short.columns.len(), COLUMNS);
    // The rule on its own: a burst that stops is done after the quiet; one that keeps going is not.
    let mut x = vec![0.5f32; 48_000];
    x.extend(vec![0.0; 48_000]);
    assert_eq!(window(&x), (Some(1.0), 1));
    assert_eq!(window(&[0.5f32; 96_000]), (None, MAX_SECONDS));
    assert_eq!(window(&[0.0f32; 1_000]), (None, MIN_SECONDS), "silence");
}

#[test]
fn a_render_asked_to_stop_ends_once_the_spectrum_is_in_and_is_the_full_strike_cut_short() {
    // The panel's worker asks a render to stop when a newer request waits (a pad drag): it ends at
    // the first segment past the spectrum's frames, and what it has is the full render's.
    let r = req(&[("damping", 100.0), ("brightness", 70.0)]);
    let full = render(&r);
    let asked = std::cell::Cell::new(0usize);
    let cut = render_until(&r, &|| {
        asked.set(asked.get() + 1);
        true
    });
    assert!(full.complete && !cut.complete, "the stopped render says so");
    assert_eq!(asked.get(), 1, "asked once, after the first segment that completes the spectrum's frames");
    let rendered = FFT_SIZE.div_ceil(SEGMENT) * SEGMENT;
    assert_eq!(cut.partials, full.partials, "the partials are the full render's");
    assert_eq!((cut.window_s, cut.ring_s), (full.window_s, full.ring_s), "a strike still ringing: the longest window, as the full render's");
    // The outline: the full render's spans up to where it stopped, zero past it.
    let frames = full.window_s * RATE as usize;
    let inside = (0..COLUMNS).take_while(|c| (c + 1) * frames / COLUMNS <= rendered).count();
    assert!(inside > 0 && inside < COLUMNS);
    assert_eq!(cut.columns[..inside], full.columns[..inside]);
    assert!(cut.columns[inside + 1..].iter().all(|s| *s == [0.0, 0.0]), "nothing drawn past the end");
    assert!(cut.peak > 0.0 && cut.peak <= full.peak);
    // Negative control: a render never asked to stop is the full one.
    assert_eq!(render_until(&r, &|| false), full);
}

#[test]
fn the_outline_is_the_min_and_max_of_each_span() {
    let x: Vec<f32> = (0..4096).map(|i| if i % 2 == 0 { (i as f32) / 4096.0 } else { -(i as f32) / 4096.0 }).collect();
    let o = outline(&x, 4096);
    assert_eq!(o.len(), COLUMNS);
    assert_eq!(o[0], [-3.0 / 4096.0, 2.0 / 4096.0]);
    assert_eq!(o[COLUMNS - 1], [-4095.0 / 4096.0, 4094.0 / 4096.0]);
    // Past the render's end a span reads zero.
    assert_eq!(outline(&x, 8192)[COLUMNS - 1], [0.0, 0.0]);
}

/// A span on one side of zero reports its own extremes: an all-positive span's minimum is its
/// smallest value, not zero, and an all-negative span's maximum its largest.
#[test]
fn a_one_sided_span_reports_its_own_extremes() {
    // Four frames a span: span c holds 0.25 + k/16 + c/8192 for k = 0..3 (all positive) in the
    // first half, the negatives of the same in the second half.
    let x: Vec<f32> = (0..4096)
        .map(|i| {
            let v = 0.25 + (i % 4) as f32 / 16.0 + (i / 4) as f32 / 8192.0;
            if i < 2048 { v } else { -v }
        })
        .collect();
    let o = outline(&x, 4096);
    for (c, got) in o.iter().enumerate() {
        // The same sums as the samples, in the same order (the smallest and the largest of the span).
        let (lo, hi) = (0.25 + 0.0 / 16.0 + c as f32 / 8192.0, 0.25 + 3.0 / 16.0 + c as f32 / 8192.0);
        let want = if c < 512 { [lo, hi] } else { [-hi, -lo] };
        assert_eq!(*got, want, "span {c}");
    }
    assert!(o[..512].iter().all(|s| s[0] > 0.0), "an all-positive span's minimum is above zero");
    assert!(o[512..].iter().all(|s| s[1] < 0.0), "an all-negative span's maximum is below zero");
    // A constant span reads that value twice; an empty one (past the end) zero.
    let flat = outline(&[0.5f32; 4096], 4096);
    assert!(flat.iter().all(|s| *s == [0.5, 0.5]));
    let short = outline(&[-0.5f32; 2048], 4096);
    assert_eq!(short[0], [-0.5, -0.5]);
    assert_eq!(short[COLUMNS - 1], [0.0, 0.0], "past the render's end");
}

#[test]
fn the_partials_are_the_spectral_peaks_in_range() {
    // Two sines: 440 Hz at full scale and 1320 Hz 20 dB down; a third at 20 kHz is out of range.
    let sr = 48_000.0f32;
    let x: Vec<f32> = (0..FFT_SIZE)
        .map(|i| {
            let t = i as f32 / sr;
            (std::f32::consts::TAU * 440.0 * t).sin()
                + 0.1 * (std::f32::consts::TAU * 1320.0 * t).sin()
                + (std::f32::consts::TAU * 20_000.0 * t).sin()
        })
        .collect();
    let p = partials(&x);
    assert_eq!(p.len(), 2, "{p:?}");
    let bin = sr / FFT_SIZE as f32;
    assert!((p[0][0] - 440.0).abs() <= bin && p[0][1] == 0.0, "{p:?}");
    // Off a bin's center a Hann window reads up to 1.42 dB low (its scalloping loss).
    assert!((p[1][0] - 1320.0).abs() <= bin && (p[1][1] + 20.0).abs() < 1.5, "{p:?}");
    // A rendered strike's partials lie in the strip's range, by frequency, the strongest at 0 dB.
    let s = render(&req(&[("damping", 50.0)]));
    assert!(!s.partials.is_empty());
    assert!(s.partials.windows(2).all(|w| w[0][0] < w[1][0]));
    assert!(s.partials.iter().all(|p| (PARTIALS_LOW_HZ..=PARTIALS_HIGH_HZ).contains(&p[0]) && (PARTIALS_FLOOR_DB..=0.0).contains(&p[1])));
    assert!(s.partials.iter().any(|p| p[1] == 0.0));
    assert!(partials(&[0.0; 64]).is_empty(), "silence has none");
}

#[test]
fn rendering_a_preview_leaves_a_playing_instrument_alone() {
    // An instrument plays a strike; a preview renders in the middle of it; the output is the same
    // as without the preview (the render has its own instrument: nothing is shared).
    let play = |preview: bool| {
        let mut inst = ResonatorInstrument::new();
        inst.prepare(48_000.0, 256, 2);
        inst.note_on(0, 64, 100);
        let mut io = vec![vec![0.0f32; 256]; 2];
        let mut out = Vec::new();
        for b in 0..40 {
            if preview && b == 20 {
                let _ = render(&Request::defaults());
            }
            inst.process(&mut io, 256);
            out.extend_from_slice(&io[0]);
        }
        out
    };
    let (a, b) = (play(false), play(true));
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
}
