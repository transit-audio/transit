//! ADR 0073 amendment 2026-12-13, part 2 and tests 8.1 and 8.8: the take writer's file contract.
//! An ordinary take keeps today's bytes exactly; a punch take under the press protocol carries the
//! `tlpl` chunk, reserved pending at creation and finalized before its first audio byte, and its
//! audio is the same bytes either way.
use super::*;

const RATE: u32 = 48_000;

/// A frame's sample on device channel `c`: distinct, signs mixed, exact in `f32`.
fn sample(frame: u64, c: usize) -> f32 {
    let v = (frame * 8 + c as u64) as f32 / 65_536.0;
    if (frame + c as u64) % 3 == 0 { -v } else { v }
}

/// `frames` interleaved device frames `width` channels wide, from device frame `from`.
fn block(from: u64, frames: u64, width: usize) -> Vec<f32> {
    (from..from + frames).flat_map(|f| (0..width).map(move |c| sample(f, c))).collect()
}

/// An ordinary take (no press) is byte for byte what the writer wrote before the chunk existed: the
/// plain float header for its frame count, then its channels' samples, at every header rewrite.
/// The expected bytes are built the previous writer's way (its header function and the samples in
/// order), not read from a stored file.
#[test]
fn an_ordinary_take_is_byte_identical_to_the_previous_writer() {
    for channels in [1usize, 2, 8] {
        for frames in [1u64, 147, 1_000, 1_919, 4_410] {
            let width = channels + 1;
            let inputs: Vec<usize> = (1..=channels).rev().collect();
            let path = transit_test_support::TestDir::file(&format!("plain-{channels}-{frames}"), "wav");
            let _ = std::fs::remove_file(&path);
            let mut take = TakeWriter::create(TrackId(3), inputs.clone(), path.to_path_buf(), RATE).unwrap();
            let mut at = 0;
            for (k, step) in [7u64, 1, 333, 64].into_iter().cycle().enumerate() {
                if at == frames {
                    break;
                }
                let n = step.min(frames - at);
                take.write(&block(at, n, width), width);
                at += n;
                if k % 3 == 2 {
                    take.write_header();
                }
            }
            take.write_header();
            assert!(take.error.is_none(), "{:?}", take.error);
            drop(take);
            let mut expected = transit_audio_io::wav_float_header(channels, RATE, frames).unwrap();
            for f in 0..frames {
                for &i in &inputs {
                    expected.extend_from_slice(&sample(f, i).to_le_bytes());
                }
            }
            assert!(std::fs::read(&path).unwrap() == expected, "{channels} channels, {frames} frames: the file differs from the previous writer's");
        }
    }
}
