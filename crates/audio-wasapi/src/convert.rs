//! Device-format conversion for the render callback: the `f32` the Player produces goes to the
//! bytes of the endpoint's format. Allocation-free (scratch is lent by the stream thread) and
//! byte-identical to the cpal adapter's conversion as of c5b93418 (cpal 0.16.0, the pinned fork at
//! commit 31b5dd4) for samples in `[-1.0, 1.0)`: the tests compare against the table captured from
//! it in `convert_golden.rs` (ADR 0046). The integer samples are `transit-audio-pcm`'s conversions
//! (#859); `F32` is copied.
#![deny(clippy::disallowed_macros, clippy::disallowed_methods)]

use transit_audio_backend::{CaptureSource, RenderSink};
use transit_audio_pcm::{decode_i16_le, decode_i24_le, decode_i32_le, encode_i16_le, encode_i24_le, encode_i32_le};

/// The sample formats of a device buffer, shared or exclusive: 32-bit float, and PCM of 16, 24
/// (packed in three bytes) and 32 (container) bits. 24 valid bits in a 32-bit container is `I32`
/// as well: the sample is left-justified, so writing scales by 2^31 (truncating toward zero) and
/// the top 24 bits carry the audio while the low byte carries only sub-LSB residue the device
/// ignores; reading scales the whole container by 2^31, which is the top 24 bits at their weight
/// because such a device delivers a zero low byte. Valid bits would only change a dither policy,
/// and there is none yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wire {
    F32,
    I16,
    I24,
    I32,
}

impl Wire {
    /// Bytes per sample in the device buffer.
    pub(crate) const fn bytes(self) -> usize {
        match self {
            Self::I16 => 2,
            Self::I24 => 3,
            Self::F32 | Self::I32 => 4,
        }
    }

    /// Convert device bytes into `f32` (`from.len()` is `to.len() * self.bytes()`), like the cpal
    /// adapter's `f32::from_sample`: the integer value over its full-scale magnitude.
    fn read(self, from: &[u8], to: &mut [f32]) {
        let width = self.bytes();
        for (out, x) in to.iter_mut().zip(from.chunks_exact(width)) {
            *out = match self {
                Self::F32 => f32::from_le_bytes([x[0], x[1], x[2], x[3]]),
                Self::I16 => decode_i16_le([x[0], x[1]]),
                Self::I24 => decode_i24_le([x[0], x[1], x[2]]),
                Self::I32 => decode_i32_le([x[0], x[1], x[2], x[3]]),
            };
        }
    }

    /// Convert `from` into `to` (`to.len()` is `from.len() * self.bytes()`).
    fn write(self, from: &[f32], to: &mut [u8]) {
        let width = self.bytes();
        for (x, out) in from.iter().zip(to.chunks_exact_mut(width)) {
            match self {
                Self::F32 => out.copy_from_slice(&x.to_le_bytes()),
                Self::I16 => out.copy_from_slice(&encode_i16_le(*x)),
                Self::I24 => {
                    // A fixed three-byte destination lets the encoder store directly (transit-libs ADR 0002).
                    if let Ok(slot) = <&mut [u8; 3]>::try_from(out) {
                        *slot = encode_i24_le(*x);
                    }
                }
                Self::I32 => out.copy_from_slice(&encode_i32_le(*x)),
            }
        }
    }
}

/// The render sink of one device callback: renders chunk by chunk through `scratch` and converts
/// each chunk into `bytes`, the device buffer.
pub(crate) struct ConvertSink<'a> {
    pub(crate) scratch: &'a mut [f32],
    pub(crate) bytes: &'a mut [u8],
    pub(crate) wire: Wire,
}

impl RenderSink for ConvertSink<'_> {
    fn render(&mut self, fill: &mut dyn FnMut(&mut [f32])) {
        let width = self.wire.bytes();
        let chunk = self.scratch.len();
        for out in self.bytes.chunks_mut(chunk * width) {
            let Some(s) = self.scratch.get_mut(..out.len() / width) else { break };
            fill(s);
            self.wire.write(s, out);
        }
    }
}

/// The capture source of one packet: converts the device bytes chunk by chunk through `scratch`,
/// or yields silence for a packet flagged silent (`bytes` is `None`; its buffer content is
/// undefined). `scratch` is a whole number of frames.
pub(crate) struct ConvertSource<'a> {
    pub(crate) scratch: &'a mut [f32],
    pub(crate) channels: usize,
    pub(crate) frames: usize,
    pub(crate) bytes: Option<&'a [u8]>,
    pub(crate) wire: Wire,
}

impl CaptureSource for ConvertSource<'_> {
    fn chunks(&mut self, each: &mut dyn FnMut(usize, &[f32])) {
        let channels = self.channels.max(1);
        let per_chunk = (self.scratch.len() / channels).max(1);
        let width = self.wire.bytes();
        let mut done = 0;
        while done < self.frames {
            let frames = per_chunk.min(self.frames - done);
            let Some(out) = self.scratch.get_mut(..frames * channels) else { return };
            match self.bytes {
                Some(bytes) => {
                    let Some(from) = bytes.get(done * channels * width..(done + frames) * channels * width) else { return };
                    self.wire.read(from, out);
                }
                None => out.fill(0.0),
            }
            each(done, out);
            done += frames;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert_golden::{I16_READ, I16_WRITE, I24_READ, I24_WRITE, I32_READ, I32_WRITE, input};

    fn through(wire: Wire, x: &[f32]) -> Vec<u8> {
        let mut scratch = vec![0.0f32; 7]; // a scratch smaller than the block forces chunking
        let mut bytes = vec![0u8; x.len() * wire.bytes()];
        let mut at = 0;
        ConvertSink { scratch: &mut scratch, bytes: &mut bytes, wire }.render(&mut |s| {
            s.copy_from_slice(&x[at..at + s.len()]);
            at += s.len();
        });
        assert_eq!(at, x.len());
        bytes
    }

    #[test]
    fn float_is_copied_bit_for_bit() {
        let x = input();
        let want: Vec<u8> = x.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(through(Wire::F32, &x), want);
    }

    #[test]
    fn i16_matches_the_cpal_adapters_conversion() {
        let x = input();
        let want: Vec<u8> = I16_WRITE.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(through(Wire::I16, &x), want);
    }

    #[test]
    fn i32_matches_the_cpal_adapters_conversion() {
        let x = input();
        let want: Vec<u8> = I32_WRITE.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(through(Wire::I32, &x), want);
    }

    #[test]
    fn i24_is_cpals_i24_value_packed_in_three_bytes() {
        let x = input();
        let want: Vec<u8> = I24_WRITE.iter().flat_map(|v| v.to_le_bytes()[..3].to_vec()).collect();
        assert_eq!(through(Wire::I24, &x), want);
    }

    #[test]
    fn out_of_range_input_saturates_and_never_wraps() {
        assert_eq!(through(Wire::I24, &[1.5, -1.5]), [0xff, 0xff, 0x7f, 0x00, 0x00, 0x80]);
        assert_eq!(through(Wire::I16, &[2.0, -2.0]), [0xff, 0x7f, 0x00, 0x80]);
    }

    /// The `width`-byte samples of `bytes`.
    fn words(bytes: &[u8], width: usize) -> impl Iterator<Item = &[u8]> {
        bytes.chunks_exact(width)
    }

    fn bytes_of(wire: Wire, x: &[f32]) -> Vec<u8> {
        through(wire, x)
    }

    fn read_through(wire: Wire, bytes: &[u8], channels: usize, scratch_frames: usize) -> Vec<f32> {
        let mut scratch = vec![0.0f32; scratch_frames * channels];
        let frames = bytes.len() / (wire.bytes() * channels);
        let mut got = vec![f32::NAN; frames * channels];
        ConvertSource { scratch: &mut scratch, channels, frames, bytes: Some(bytes), wire }.chunks(&mut |offset, s| {
            got[offset * channels..offset * channels + s.len()].copy_from_slice(s);
        });
        got
    }

    #[test]
    fn capture_conversion_matches_the_cpal_adapters_for_every_wire_format() {
        let x = input();
        // Stereo frames, a scratch of three frames: chunks and their offsets cross every boundary.
        for wire in [Wire::F32, Wire::I16, Wire::I24, Wire::I32] {
            let bytes = bytes_of(wire, &x);
            let got = read_through(wire, &bytes, 2, 3);
            let want: Vec<f32> = match wire {
                Wire::F32 => x.clone(),
                Wire::I16 => I16_READ.iter().map(|b| f32::from_bits(*b)).collect(),
                Wire::I32 => I32_READ.iter().map(|b| f32::from_bits(*b)).collect(),
                Wire::I24 => I24_READ.iter().map(|b| f32::from_bits(*b)).collect(),
            };
            assert_eq!(got.len(), want.len());
            assert!(got.iter().zip(&want).all(|(a, b)| a.to_bits() == b.to_bits()), "{wire:?} differs from cpal");
        }
    }

    #[test]
    fn capture_round_trips_the_render_conversion_within_one_lsb() {
        let x = input();
        for (wire, lsb) in [(Wire::I16, 1.0f32 / 32_768.0), (Wire::I24, 1.0 / 8_388_608.0), (Wire::I32, 1.0 / 2_147_483_648.0)] {
            let got = read_through(wire, &bytes_of(wire, &x), 2, 5);
            assert!(got.iter().zip(&x).all(|(a, b)| (a - b).abs() <= lsb.max(f32::EPSILON)), "{wire:?}");
        }
    }

    /// The little-endian integer of each `width`-byte sample (sign-extended).
    fn ints(bytes: &[u8], width: usize) -> Vec<i32> {
        words(bytes, width)
            .map(|b| match width {
                2 => i32::from(i16::from_le_bytes([b[0], b[1]])),
                3 => i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8,
                _ => i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            })
            .collect()
    }

    #[test]
    fn int_formats_write_and_read_known_values_exactly() {
        let x = [0.5, -0.5, 0.25, -1.0, 0.0];
        let cases: [(Wire, [i32; 5]); 3] = [
            (Wire::I16, [16_384, -16_384, 8_192, -32_768, 0]),
            (Wire::I24, [4_194_304, -4_194_304, 2_097_152, -8_388_608, 0]),
            (Wire::I32, [1 << 30, -(1 << 30), 1 << 29, i32::MIN, 0]),
        ];
        for (wire, want) in cases {
            let bytes = bytes_of(wire, &x);
            assert_eq!(ints(&bytes, wire.bytes()), want, "{wire:?} write");
            assert_eq!(read_through(wire, &bytes, 1, 2), x, "{wire:?} read back");
        }
    }

    #[test]
    fn float_to_int_truncates_toward_zero() {
        // 0.1 is 3276.8 LSB of 16 bits and 838_860.8 of 24.
        assert_eq!(ints(&bytes_of(Wire::I16, &[0.1, -0.1]), 2), [3_276, -3_276]);
        assert_eq!(ints(&bytes_of(Wire::I24, &[0.1, -0.1]), 3), [838_860, -838_860]);
    }

    #[test]
    fn i32_with_24_valid_bits_carries_the_audio_in_the_top_24_bits() {
        // Values on the 24-bit grid: the low byte written is zero and the top 24 bits are the
        // 24-bit sample; a 24-in-32 device sample (v << 8) reads back as v / 2^23.
        let x = [0.5, -0.5, 1.0 / 8_388_608.0, -3.0 / 8_388_608.0, -1.0];
        let bytes = bytes_of(Wire::I32, &x);
        let got = ints(&bytes, 4);
        assert!(got.iter().all(|v| v & 0xff == 0), "the low byte is zero on the 24-bit grid: {got:x?}");
        assert_eq!(got.iter().map(|v| v >> 8).collect::<Vec<_>>(), [4_194_304, -4_194_304, 1, -3, -8_388_608]);
        let device: Vec<u8> = [4_194_304i32, -1, 8_388_607].iter().flat_map(|v| (v << 8).to_le_bytes()).collect();
        assert_eq!(read_through(Wire::I32, &device, 1, 4), [0.5, -1.0 / 8_388_608.0, 8_388_607.0 / 8_388_608.0]);
        // Off the grid the top 24 bits are the sample to within one 24-bit LSB.
        let fine = bytes_of(Wire::I32, &[0.123_456_79]);
        assert!((f64::from(ints(&fine, 4)[0] >> 8) / 8_388_608.0 - 0.123_456_79).abs() <= 1.0 / 8_388_608.0);
    }

    #[test]
    fn int_formats_clamp_at_full_scale() {
        let x = [1.0, 1.5, -1.0, -1.5, f32::INFINITY, f32::NEG_INFINITY];
        assert_eq!(ints(&bytes_of(Wire::I16, &x), 2), [32_767, 32_767, -32_768, -32_768, 32_767, -32_768]);
        assert_eq!(ints(&bytes_of(Wire::I24, &x), 3), [8_388_607, 8_388_607, -8_388_608, -8_388_608, 8_388_607, -8_388_608]);
        assert_eq!(ints(&bytes_of(Wire::I32, &x), 4), [i32::MAX, i32::MAX, i32::MIN, i32::MIN, i32::MAX, i32::MIN]);
    }

    #[test]
    fn nan_and_negative_zero_write_silence_and_the_largest_32_bit_codes_read_as_one() {
        for wire in [Wire::I16, Wire::I24, Wire::I32] {
            assert!(bytes_of(wire, &[f32::NAN, -f32::NAN, -0.0]).iter().all(|b| *b == 0), "{wire:?}");
        }
        // 2^31 - 1 and 2^31 - 64 (a tie, to even) read as 1.0; 2^31 - 128 as the float just below it.
        let device: Vec<u8> = [i32::MAX, i32::MAX - 63, i32::MAX - 127].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(read_through(Wire::I32, &device, 1, 4), [1.0, 1.0, 1.0f32.next_down()]);
    }

    #[test]
    fn silence_is_zero_bytes_both_ways() {
        for wire in [Wire::F32, Wire::I16, Wire::I24, Wire::I32] {
            let bytes = bytes_of(wire, &[0.0; 9]);
            assert!(bytes.iter().all(|b| *b == 0), "{wire:?}");
            assert!(read_through(wire, &vec![0u8; 9 * wire.bytes()], 3, 2).iter().all(|v| *v == 0.0), "{wire:?}");
        }
    }

    #[test]
    fn odd_frame_counts_convert_every_frame_through_a_chunked_scratch() {
        // 7 stereo frames through a 7-sample scratch (render) and a 2-frame scratch (capture): the
        // last chunk is partial both ways.
        for wire in [Wire::I16, Wire::I24, Wire::I32] {
            let x: Vec<f32> = (0..14).map(|i| (i as f32 - 7.0) / 8.0).collect();
            let bytes = bytes_of(wire, &x);
            assert_eq!(bytes.len(), 14 * wire.bytes());
            assert_eq!(read_through(wire, &bytes, 2, 2), x, "{wire:?}");
        }
    }

    #[test]
    fn int_conversion_allocates_nothing() {
        use transit_rt::testing::measure;
        let x: Vec<f32> = (0..2 * 129).map(|i| (i as f32 / 129.0) - 1.0).collect();
        let mut scratch = vec![0.0f32; 64];
        let mut bytes = vec![0u8; x.len() * 4];
        let mut seen = 0usize;
        for wire in [Wire::I16, Wire::I24, Wire::I32] {
            let len = x.len() * wire.bytes();
            let ((), stats) = measure(|| {
                let mut at = 0;
                ConvertSink { scratch: &mut scratch, bytes: &mut bytes[..len], wire }.render(&mut |s| {
                    s.copy_from_slice(&x[at..at + s.len()]);
                    at += s.len();
                });
                ConvertSource { scratch: &mut scratch, channels: 2, frames: 129, bytes: Some(&bytes[..len]), wire }
                    .chunks(&mut |_, s| seen += s.len());
            });
            assert!(stats.is_zero(), "{wire:?} allocated: {stats:?}");
        }
        assert_eq!(seen, 3 * x.len());
    }

    #[test]
    fn a_silent_packet_yields_zeros_and_a_short_scratch_still_covers_every_frame() {
        let mut scratch = vec![1.0f32; 6];
        let mut seen = Vec::new();
        ConvertSource { scratch: &mut scratch, channels: 2, frames: 7, bytes: None, wire: Wire::I16 }
            .chunks(&mut |offset, s| seen.push((offset, s.len(), s.iter().all(|v| *v == 0.0))));
        assert_eq!(seen, [(0, 6, true), (3, 6, true), (6, 2, true)]);
    }
}
