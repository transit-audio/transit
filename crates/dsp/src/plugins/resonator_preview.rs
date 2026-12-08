//! A picture of one strike for the Resonator's panel (#778): one note struck at C3 from the
//! current parameters, rendered by an instrument of its own, and the partials of that render. The
//! panel's strike well draws it; it is never a scope of the played output.
//!
//! - **Off the audio thread.** [`render`] builds its own [`ResonatorInstrument`] at the part's rate
//!   (48 kHz), sets every parameter the request carries, and allocates; the panel runs it on a
//!   worker. It never touches an instrument that plays.
//! - **The instrument's own path.** The render is the instrument as a track plays it: the part,
//!   the spread, the shaper and the matrix (with its sources at rest: no wheel, bend or pressure,
//!   the transport stopped), and the level. One note-on, key [`NOTE`] at full velocity (so Accent
//!   leaves Brightness at its knob), at frame 0; the key stays held through the render, so a shaper
//!   that is on holds its sustain. The picture is the mean of the two outputs, what a mono track
//!   hears.
//! - **The window** follows how long the strike rings: the render runs in [`SEGMENT`] steps until
//!   it has fallen [`FLOOR_DB`] below its peak for [`QUIET`] frames, and the window is that time
//!   rounded up to a whole second, at least [`MIN_SECONDS`] and at most [`MAX_SECONDS`] (the render
//!   stops there: the budget of one request).
//! - **Stopping early** ([`render_until`]): a render asked to stop (the panel's worker asks when
//!   its editor closed, and never shows a render it asked to stop: a strike cut short is not the
//!   request's picture) ends at the next segment once the spectrum's [`FFT_SIZE`] frames are in,
//!   and is marked incomplete. It is the same strike cut short: its
//!   partials and its outline up to where it stopped are the full render's, its window is the one
//!   the strike so far implies (the longest while it still rings), and past its end the outline
//!   reads 0.
//! - **The outline** is the render's own minimum and maximum over each of [`COLUMNS`] equal spans of
//!   the window (zero only for a span past the render's end).
//! - **The partials** are the peaks of the spectrum of the first [`FFT_SIZE`] frames (Hann window):
//!   local maxima between [`PARTIALS_LOW_HZ`] and [`PARTIALS_HIGH_HZ`] no more than
//!   [`PARTIALS_FLOOR_DB`] below the strongest, at most [`MAX_PARTIALS`] of them, in dB relative to
//!   the strongest.
//! - Deterministic: the same request renders the same values on the same platform and build
//!   (repeatability, not cross-platform equality: the render uses the platform's floating-point
//!   library, so another platform may differ in the last bits).

use super::{BLOCK, RESONATOR_INFO, ResonatorInstrument};
use crate::Plugin;
use rustfft::FftPlanner;
use rustfft::num_complex::Complex32;

/// The preview's rate: the part's own.
pub const RATE: u32 = super::ENGINE_RATE;
/// The key struck: C3 (MIDI 60, middle C).
pub const NOTE: u8 = 60;
/// The strike's velocity: full, so Accent leaves Brightness at its knob.
pub const VELOCITY: u8 = 127;
/// The shortest and the longest window, seconds.
pub const MIN_SECONDS: usize = 1;
pub const MAX_SECONDS: usize = 4;
/// How far below its peak the strike has fallen when it is done, dB.
pub const FLOOR_DB: f32 = -60.0;
/// The render's step and how long the strike must stay under the floor: 100 ms each.
pub const SEGMENT: usize = 4_800;
pub const QUIET: usize = 4_800;
/// The outline's columns across the window.
pub const COLUMNS: usize = 1_024;
/// The spectrum's length (341 ms at 48 kHz) and the partials' range.
pub const FFT_SIZE: usize = 16_384;
pub const PARTIALS_LOW_HZ: f32 = 50.0;
pub const PARTIALS_HIGH_HZ: f32 = 12_000.0;
pub const PARTIALS_FLOOR_DB: f32 = -54.0;
pub const MAX_PARTIALS: usize = 64;

/// What to render: every parameter's value, in the order of the instrument's parameter table.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub values: Vec<f32>,
}

impl Request {
    /// The request of the parameters' defaults.
    #[must_use]
    pub fn defaults() -> Request {
        Request { values: RESONATOR_INFO.params.iter().map(|p| p.default).collect() }
    }
}

/// One rendered strike.
#[derive(Debug, Clone, PartialEq)]
pub struct Strike {
    /// The window, whole seconds from [`MIN_SECONDS`] to [`MAX_SECONDS`].
    pub window_s: usize,
    /// When the strike fell [`FLOOR_DB`] under its peak, seconds (`None`: not within
    /// [`MAX_SECONDS`]).
    pub ring_s: Option<f32>,
    /// The render's largest magnitude (0 for a silent render).
    pub peak: f32,
    /// The minimum and the maximum of each of the [`COLUMNS`] spans of the window.
    pub columns: Vec<[f32; 2]>,
    /// The partials: frequency (Hz) and level (dB under the strongest, 0 for it), by frequency.
    pub partials: Vec<[f32; 2]>,
    /// Whether the render ran to its end (`false`: it was stopped early, [`render_until`]).
    pub complete: bool,
}

/// Renders `req`. Allocates: never on the audio thread.
#[must_use]
pub fn render(req: &Request) -> Strike {
    render_until(req, &|| false)
}

/// Renders `req`, ending early when `stop` returns `true`: it is asked after each segment once
/// the first [`FFT_SIZE`] frames are in (so the partials are always the full render's), and a
/// render it stops is marked incomplete. Allocates: never on the audio thread.
#[must_use]
pub fn render_until(req: &Request, stop: &dyn Fn() -> bool) -> Strike {
    let (samples, complete) = strike_until(req, stop);
    let (ring_s, window_s) = window(&samples);
    let frames = window_s * RATE as usize;
    let peak = samples.iter().take(frames).fold(0.0f32, |m, x| m.max(x.abs()));
    Strike { window_s, ring_s, peak, columns: outline(&samples, frames), partials: partials(&samples), complete }
}

/// The instrument's mono output from the strike on: whole segments, until the strike has stayed
/// under the floor for [`QUIET`] frames and its window is rendered, or [`MAX_SECONDS`].
#[must_use]
pub fn strike(req: &Request) -> Vec<f32> {
    strike_until(req, &|| false).0
}

/// [`strike`], ending after a segment when `stop` returns `true` once [`FFT_SIZE`] frames are in;
/// `false` with the samples when it was stopped.
fn strike_until(req: &Request, stop: &dyn Fn() -> bool) -> (Vec<f32>, bool) {
    let mut inst = ResonatorInstrument::new();
    for (p, v) in RESONATOR_INFO.params.iter().zip(&req.values) {
        inst.set_param(p.id, *v);
    }
    inst.prepare(RATE as f32, BLOCK, 2);
    inst.note_on(0, NOTE, VELOCITY);
    let max = MAX_SECONDS * RATE as usize;
    let mut out = Vec::with_capacity(max);
    let mut io = vec![vec![0.0f32; SEGMENT]; 2];
    while out.len() < max {
        inst.process(&mut io, SEGMENT);
        let (l, r) = (&io[0], &io[1]);
        out.extend(l.iter().zip(r).map(|(a, b)| if (a + b).is_finite() { (a + b) * 0.5 } else { 0.0 }));
        if let (Some(ring), _) = window(&out)
            && out.len() >= ring_end(ring) + QUIET
            && out.len() >= window_of(ring) * RATE as usize
        {
            break;
        }
        if out.len() >= FFT_SIZE && out.len() < max && stop() {
            return (out, false);
        }
    }
    (out, true)
}

/// The frame after which the render stays under the floor, rounded to a segment.
fn ring_end(ring_s: f32) -> usize {
    (ring_s * RATE as f32).round() as usize
}

/// The window of a strike that rings for `ring_s`.
fn window_of(ring_s: f32) -> usize {
    (ring_s.ceil() as usize).clamp(MIN_SECONDS, MAX_SECONDS)
}

/// When `x` fell under the floor for good, seconds (the end of the last segment that reaches it),
/// and the window; `None` while the render's last [`QUIET`] frames still reach it, or for silence.
#[must_use]
pub fn window(x: &[f32]) -> (Option<f32>, usize) {
    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if peak <= 0.0 {
        return (None, MIN_SECONDS);
    }
    let floor = peak * 10f32.powf(FLOOR_DB / 20.0);
    let last = x.iter().rposition(|v| v.abs() >= floor).unwrap_or(0);
    let end = (last / SEGMENT + 1) * SEGMENT;
    if x.len() < end + QUIET {
        return (None, MAX_SECONDS);
    }
    let ring = end as f32 / RATE as f32;
    (Some(ring), window_of(ring))
}

/// The minimum and maximum of each of [`COLUMNS`] equal spans of the first `frames` of `x`: the
/// span's own extremes (an all-positive span's minimum is above zero, an all-negative span's
/// maximum below it); an empty span (past the render's end) reads 0.
#[must_use]
pub fn outline(x: &[f32], frames: usize) -> Vec<[f32; 2]> {
    (0..COLUMNS)
        .map(|c| {
            let (a, b) = (c * frames / COLUMNS, ((c + 1) * frames / COLUMNS).max(c * frames / COLUMNS + 1));
            let span = x.get(a.min(x.len())..b.min(x.len())).unwrap_or(&[]);
            match span.split_first() {
                None => [0.0, 0.0],
                Some((first, rest)) => rest.iter().fold([*first, *first], |[lo, hi], v| [lo.min(*v), hi.max(*v)]),
            }
        })
        .collect()
}

/// The partials of the first [`FFT_SIZE`] frames of `x` (zero-padded when shorter).
#[must_use]
pub fn partials(x: &[f32]) -> Vec<[f32; 2]> {
    let n = FFT_SIZE;
    let mut buf: Vec<Complex32> = (0..n)
        .map(|i| {
            let w = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos();
            Complex32::new(x.get(i).copied().unwrap_or(0.0) * w, 0.0)
        })
        .collect();
    FftPlanner::<f32>::new().plan_fft_forward(n).process(&mut buf);
    let mag: Vec<f32> = buf.iter().take(n / 2).map(|c| c.norm()).collect();
    let bin_hz = RATE as f32 / n as f32;
    let (lo, hi) = ((PARTIALS_LOW_HZ / bin_hz).ceil() as usize, ((PARTIALS_HIGH_HZ / bin_hz).floor() as usize).min(mag.len() - 3));
    let top = mag.get(lo..=hi).unwrap_or(&[]).iter().fold(0.0f32, |m, v| m.max(*v));
    if top <= 0.0 {
        return Vec::new();
    }
    let floor = top * 10f32.powf(PARTIALS_FLOOR_DB / 20.0);
    // A partial is a bin above its two neighbors on each side, at or over the floor.
    let mut peaks: Vec<(usize, f32)> = (lo.max(2)..=hi)
        .filter(|&i| {
            let m = mag[i];
            m >= floor && m > mag[i - 1] && m > mag[i - 2] && m >= mag[i + 1] && m >= mag[i + 2]
        })
        .map(|i| (i, mag[i]))
        .collect();
    peaks.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    peaks.truncate(MAX_PARTIALS);
    peaks.sort_by_key(|p| p.0);
    peaks.into_iter().map(|(i, m)| [i as f32 * bin_hz, 20.0 * (m / top).log10()]).collect()
}
