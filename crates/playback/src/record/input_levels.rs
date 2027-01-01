//! The open input's level on every channel, for a picker that shows which input has signal (a
//! track's input menu): the peak of each channel since the last read, whether or not any track
//! records or monitors it.
//!
//! The capture callback measures only while someone watches. A read renews a lease of half a
//! second of input; when nobody reads for that long (the menu closed), the callback goes back to
//! counting frames and measures nothing. Display only: nothing here touches the monitor FIFO, the
//! capture ring or a take.
//!
//! Lock-, wait- and allocation-free on the capture side: one `fetch_add` per push, and while
//! watched one strided pass over the block and one `fetch_max` per channel. The peaks are `f32`
//! bits of non-negative values, so their bit patterns order as the values do (the System Audio
//! meter's encoding).

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// The lease a read renews, in seconds of input.
pub const LEASE_SECONDS: f64 = 0.5;

/// Per-channel peaks of the open input, measured while watched.
pub struct InputLevels {
    /// The peak of each channel since the last read, as `f32` bits (non-negative).
    peaks: Box<[AtomicU32]>,
    /// Input frames the capture callback has offered so far.
    pushed: AtomicU64,
    /// The callback measures while `pushed` is below this (control writes it at each read).
    until: AtomicU64,
    /// [`LEASE_SECONDS`] in input frames.
    lease: u64,
}

impl InputLevels {
    /// Levels for an input `channels` wide at `rate` Hz (0: unknown, taken as 48 kHz), not watched.
    /// All storage is made here, on the control thread.
    pub fn new(channels: usize, rate: u32) -> InputLevels {
        let rate = if rate == 0 { 48_000 } else { rate };
        InputLevels {
            peaks: (0..channels.max(1)).map(|_| AtomicU32::new(0)).collect(),
            pushed: AtomicU64::new(0),
            until: AtomicU64::new(0),
            lease: (f64::from(rate) * LEASE_SECONDS) as u64,
        }
    }

    /// The channels measured.
    pub fn channels(&self) -> usize {
        self.peaks.len()
    }

    /// Capture callback: `samples` holds whole interleaved frames of `channels` channels (a
    /// trailing partial frame is left out). Measured only while the lease runs.
    pub fn note(&self, samples: &[f32], channels: usize) {
        if channels == 0 {
            return;
        }
        let frames = samples.len() / channels;
        let before = self.pushed.fetch_add(frames as u64, Ordering::Relaxed);
        if before >= self.until.load(Ordering::Relaxed) {
            return;
        }
        let whole = samples.get(..frames * channels).unwrap_or_default();
        for (c, slot) in self.peaks.iter().enumerate().take(channels) {
            let peak = whole.iter().skip(c).step_by(channels).fold(0.0f32, |m, &x| if x.is_finite() { m.max(x.abs()) } else { m });
            if peak > 0.0 {
                slot.fetch_max(peak.to_bits(), Ordering::Relaxed);
            }
        }
    }

    /// Control thread: each channel's peak since the last read into `out` (as many as both hold;
    /// 0 for a channel with no measured block), and the lease renewed from now. The first read
    /// after a quiet spell finds nothing: the callback starts measuring from it.
    pub fn take(&self, out: &mut [f32]) {
        self.until.store(self.pushed.load(Ordering::Relaxed).saturating_add(self.lease), Ordering::Relaxed);
        out.fill(0.0);
        for (o, slot) in out.iter_mut().zip(self.peaks.iter()) {
            *o = f32::from_bits(slot.swap(0, Ordering::Relaxed));
        }
    }

    /// Whether the callback measures the next push.
    pub fn watched(&self) -> bool {
        self.pushed.load(Ordering::Relaxed) < self.until.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn read(l: &InputLevels) -> Vec<f32> {
        let mut out = vec![9.0; l.channels()];
        l.take(&mut out);
        out
    }

    #[test]
    fn nothing_is_measured_until_a_read_starts_the_watch() {
        let l = InputLevels::new(2, 48_000);
        l.note(&[0.5, -0.25], 2);
        assert!(!l.watched());
        assert_eq!(read(&l), [0.0, 0.0], "unwatched: no peak kept");
        assert!(l.watched(), "the read started the lease");
        l.note(&[0.5, -0.25, 0.1, -0.75], 2);
        assert_eq!(read(&l), [0.5, 0.75], "each channel's peak magnitude");
        assert_eq!(read(&l), [0.0, 0.0], "a read resets the peaks");
    }

    #[test]
    fn every_channel_is_measured_on_its_own() {
        let l = InputLevels::new(8, 48_000);
        read(&l);
        let mut block = vec![0.0f32; 8 * 64];
        // Only channel 3 (input 4) gets signal: a tapped microphone.
        for frame in 0..64 {
            block[frame * 8 + 3] = if frame % 2 == 0 { 0.3 } else { -0.6 };
        }
        l.note(&block, 8);
        let got = read(&l);
        assert_eq!(got, [0.0, 0.0, 0.0, 0.6, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn the_watch_ends_half_a_second_of_input_after_the_last_read() {
        let l = InputLevels::new(1, 1_000);
        read(&l);
        let block = [0.5f32; 100];
        for _ in 0..5 {
            l.note(&block, 1);
        }
        assert!(!l.watched(), "500 frames at 1 kHz: the lease ran out");
        l.note(&[0.9], 1);
        assert_eq!(read(&l), [0.5], "the push after the lease was not measured");
        l.note(&[0.9], 1);
        assert_eq!(read(&l), [0.9], "the read renewed it");
    }

    #[test]
    fn a_partial_frame_and_values_that_are_not_finite_are_left_out() {
        let l = InputLevels::new(2, 48_000);
        read(&l);
        l.note(&[0.1, f32::NAN, 0.2, f32::INFINITY, 0.95], 2);
        assert_eq!(read(&l), [0.2, 0.0]);
    }

    #[test]
    fn a_block_wider_or_narrower_than_the_levels_is_read_by_its_own_width() {
        let l = InputLevels::new(2, 48_000);
        read(&l);
        // Three channels: the third has no level slot.
        l.note(&[0.1, 0.2, 0.9, 0.3, 0.4, 0.9], 3);
        assert_eq!(read(&l), [0.3, 0.4]);
        let mut out = vec![9.0; 3];
        l.note(&[0.7], 1);
        l.take(&mut out);
        assert_eq!(out, [0.7, 0.0, 0.0], "a wider reader gets zeros past the input");
        l.note(&[0.1, 0.2], 0);
        assert_eq!(read(&l), [0.0, 0.0], "zero channels: nothing to read");
    }
}
