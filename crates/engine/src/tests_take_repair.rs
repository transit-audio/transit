//! ADR 0073 amendment 2026-12-13, part 3 and 4.5: the autosave repair of a take file knows both
//! header layouts the recorder writes, the plain one and the one carrying the take-origin chunk
//! before `data`; it counts the complete frames from the data offset it found, rewrites only the
//! sizes of the layout it found with the descriptor's bytes as read, never adds a chunk to a
//! recording, and refuses anything else.
#![allow(clippy::unwrap_used)]

use super::*;
use transit_audio_io::take_origin::{self, TakeOrigin, flags};

fn origin() -> TakeOrigin {
    TakeOrigin {
        flags: flags::FINALIZED,
        pass: [7; 16],
        member: 0,
        session_rate: 48_000,
        latch: 48_000,
        lead_frames: 1_000,
        transport: 7,
        latch_output_frame: 123_456,
        track: 3,
        file_rate: 48_000,
    }
}

/// A take file as a crash leaves it: the header written at 0 frames, `frames` frames of
/// `channels` after it, and `tail` bytes of an incomplete frame.
fn crashed(dir: &Path, name: &str, header: &[u8], channels: usize, frames: usize, tail: usize) -> (PathBuf, Vec<u8>) {
    let path = dir.join(name);
    let data: Vec<u8> = (0..channels * frames).flat_map(|i| (i as f32 * 0.001 - 0.3).to_le_bytes()).chain(std::iter::repeat_n(0xAB, tail)).collect();
    std::fs::write(&path, [header, &data].concat()).unwrap();
    (path, data)
}

fn folder(tag: &str) -> (transit_test_support::TestDir, Vec<PathBuf>) {
    let dir = transit_test_support::TestDir::new(tag);
    std::fs::create_dir_all(&*dir).unwrap();
    let folders = vec![std::fs::canonicalize(&*dir).unwrap()];
    (dir, folders)
}

#[test]
fn a_take_carrying_its_origin_is_repaired_with_the_descriptor_untouched() {
    let (dir, folders) = folder("repair-origin");
    for channels in [1usize, 2] {
        let payload = origin().encode();
        let header = take_origin::wav_float_header(channels, 48_000, 0, &payload).unwrap();
        let name = format!("Take_{channels}.wav");
        let (path, data) = crashed(&dir, &name, &header, channels, 1_000, 3);
        assert_eq!(repair_take(&path, &folders, channels, 48_000).unwrap(), 1_000, "complete frames only");
        let bytes = std::fs::read(&path).unwrap();
        let want = take_origin::wav_float_header(channels, 48_000, 1_000, &payload).unwrap();
        assert_eq!(&bytes[..want.len()], &want[..], "the sizes of the layout found, the descriptor as it was");
        assert_eq!(&bytes[want.len()..], &data[..], "every sample byte where it was, the tail kept");
        let s = take_origin::scan(&bytes, bytes.len() as u64).unwrap();
        assert_eq!(s.origin, take_origin::Origin::Verified(origin()));
    }
}

#[test]
fn a_plain_take_is_repaired_as_before_and_gains_no_chunk() {
    let (dir, folders) = folder("repair-plain");
    let header = transit_audio_io::wav_float_header(2, 48_000, 0).unwrap();
    let (path, data) = crashed(&dir, "Take.wav", &header, 2, 500, 5);
    assert_eq!(repair_take(&path, &folders, 2, 48_000).unwrap(), 500);
    let bytes = std::fs::read(&path).unwrap();
    let want = transit_audio_io::wav_float_header(2, 48_000, 500).unwrap();
    assert_eq!(bytes.len(), want.len() + data.len(), "nothing inserted");
    assert_eq!(&bytes[..want.len()], &want[..]);
    assert_eq!(take_origin::scan(&bytes, bytes.len() as u64).unwrap().origin, take_origin::Origin::Absent);
}

#[test]
fn a_pending_or_torn_descriptor_survives_repair_byte_for_byte() {
    let (dir, folders) = folder("repair-pending");
    let mut torn = origin().encode();
    torn[40] ^= 0x10;
    for (name, payload) in [("Pending.wav", take_origin::pending()), ("Torn.wav", torn)] {
        let header = take_origin::wav_float_header(1, 48_000, 0, &payload).unwrap();
        let (path, _) = crashed(&dir, name, &header, 1, 200, 0);
        assert_eq!(repair_take(&path, &folders, 1, 48_000).unwrap(), 200, "{name}");
        let bytes = std::fs::read(&path).unwrap();
        let at = header.len() - 8 - take_origin::PAYLOAD_LEN;
        assert_eq!(&bytes[at..at + take_origin::PAYLOAD_LEN], &payload[..], "{name}: the descriptor bytes as they were");
    }
}

#[test]
fn a_header_of_another_layout_is_refused() {
    let (dir, folders) = folder("repair-refused");
    let plain = transit_audio_io::wav_float_header(1, 48_000, 0).unwrap();
    let at = plain.len() - 8;
    let with = |id: &[u8; 4], size: u32, body: &[u8]| -> Vec<u8> {
        let mut h = plain[..at].to_vec();
        h.extend_from_slice(id);
        h.extend_from_slice(&size.to_le_bytes());
        h.extend_from_slice(body);
        h.extend_from_slice(&plain[at..]);
        h
    };
    // "Misdeclared.wav": an 80-byte body whose size field says 82, with `data` where the recorder
    // puts it, so only the chunk-size check refuses it (the fixed-position check finds `data`).
    for (name, header) in [
        ("Unknown.wav", with(b"abcd", 80, &[0; 80])),
        ("Long.wav", with(b"tlpl", 82, &[0; 82])),
        ("Short.wav", with(b"tlpl", 78, &[0; 78])),
        ("Misdeclared.wav", with(b"tlpl", 82, &[0; 80])),
    ] {
        let (path, _) = crashed(&dir, name, &header, 1, 100, 0);
        let before = std::fs::read(&path).unwrap();
        assert!(repair_take(&path, &folders, 1, 48_000).is_err(), "{name}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{name}: untouched");
    }
}
