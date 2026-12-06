//! File fixtures of the pass-numbering tests (`takes_pass_tests.rs`): take files written and read
//! back in temporary folders.

use std::path::Path;

/// A mono float take file of `frames` frames at 48 kHz, as the recorder writes one.
pub(super) fn write_take(path: &Path, frames: i64) {
    let frames = usize::try_from(frames).unwrap();
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap();
    bytes.extend((0..frames).flat_map(|i| (i as f32 / frames as f32 - 0.5).to_le_bytes()));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

pub(super) fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}
