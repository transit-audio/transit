//! The header's format string for each probe state (ADR 0056 decision 2.9, ADR 0067 decision 4.2):
//! `the_header_shows_the_files_own_format`, the strings built from real header reads of files
//! written in code (the crate's encoders, and a 20-bit FLAC header packed by hand from the format
//! specification), nothing read from disk.

use super::format::{Known, channels_text, format_text, length_text, rate_text, rest_text};
use std::io::Cursor;
use transit_audio_io::{AudioBuffer, AudioInfo, BitDepth, EncodeOptions, FileFormat, encode, probe_format};

fn tone(rate: u32, channels: usize, frames: usize) -> AudioBuffer {
    // Integer arithmetic only: a square wave of small steps.
    let ch: Vec<f32> = (0..frames).map(|i| if (i / 50) % 2 == 0 { 0.25 } else { -0.25 }).collect();
    AudioBuffer { sample_rate: rate, channels: vec![ch; channels] }
}

fn probed(buf: &AudioBuffer, format: FileFormat, depth: BitDepth, ext: &str) -> AudioInfo {
    let bytes = encode(buf, &EncodeOptions { format, bit_depth: depth, dither: false, ..EncodeOptions::default() }).expect("encoded");
    probe_format(&mut Cursor::new(bytes), Some(ext)).expect("the header reads")
}

/// A FLAC stream of only its STREAMINFO block: `rate` Hz, `channels`, `bits` per sample.
fn flac_header(rate: u32, channels: u8, bits: u8, frames: u64) -> Vec<u8> {
    let mut out = b"fLaC".to_vec();
    out.extend([0x80, 0, 0, 34]); // last block, STREAMINFO, 34 bytes
    out.extend(4096u16.to_be_bytes()); // min block size
    out.extend(4096u16.to_be_bytes()); // max block size
    out.extend([0, 0, 0, 0, 0, 0]); // min and max frame size: unknown
    let packed = (u64::from(rate) << 44) | (u64::from(channels - 1) << 41) | (u64::from(bits - 1) << 36) | frames;
    out.extend(packed.to_be_bytes());
    out.extend([0u8; 16]); // MD5: not computed
    out
}

/// `the_header_shows_the_files_own_format`: a 44.1 kHz 24-bit stereo WAV in a 48 kHz session reads
/// `44.1 kHz · 24 bit · stereo, played at 48 kHz`; a 48 kHz file reads `48 kHz · 24 bit · mono`
/// with no note; a 20-bit FLAC reports 20 bit, not 24; an Opus file shows its codec in place of a
/// bit depth; while the read is pending, and for a missing or unreadable file, only the channels.
#[test]
fn the_header_shows_the_files_own_format() {
    let wav = probed(&tone(44_100, 2, 4410), FileFormat::Wav, BitDepth::Int24, "wav");
    assert_eq!(format_text(Known::Format(&wav), 2, 48_000, 48_000), "44.1 kHz · 24 bit · stereo, played at 48 kHz");
    let mono = probed(&tone(48_000, 1, 4800), FileFormat::Wav, BitDepth::Int24, "wav");
    assert_eq!(format_text(Known::Format(&mono), 1, 48_000, 48_000), "48 kHz · 24 bit · mono");
    let flac = probe_format(&mut Cursor::new(flac_header(96_000, 2, 20, 96_000)), Some("flac")).expect("a 20-bit FLAC header");
    assert_eq!(format_text(Known::Format(&flac), 2, 48_000, 48_000), "96 kHz · 20 bit · stereo, played at 48 kHz");
    let opus = probed(&tone(48_000, 2, 9600), FileFormat::Opus, BitDepth::Int16, "opus");
    assert_eq!(format_text(Known::Format(&opus), 2, 48_000, 48_000), "Opus · 48 kHz · stereo");
    let float = probed(&tone(48_000, 2, 4800), FileFormat::Wav, BitDepth::Float32, "wav");
    assert_eq!(format_text(Known::Format(&float), 2, 48_000, 48_000), "48 kHz · 32 bit · stereo");
    // A depth the header does not declare is left out, never guessed from the sample bucket.
    let undeclared = AudioInfo { bits: None, ..wav.clone() };
    assert_eq!(format_text(Known::Format(&undeclared), 2, 48_000, 48_000), "44.1 kHz · stereo, played at 48 kHz");
    for k in [Known::Pending, Known::Unknown, Known::Missing] {
        assert_eq!(format_text(k, 2, 48_000, 48_000), "stereo", "{k:?}: channels only, no rate or depth");
    }
    assert_eq!(format_text(Known::Unsaved, 1, 48_000, 48_000), "48 kHz · mono · not saved yet");
}

#[test]
fn rates_channels_and_lengths_read_as_the_record_writes_them() {
    assert_eq!(
        [rate_text(44_100), rate_text(48_000), rate_text(22_050), rate_text(88_200), rate_text(11_025)],
        ["44.1 kHz", "48 kHz", "22.05 kHz", "88.2 kHz", "11.025 kHz"]
    );
    assert_eq!([channels_text(1), channels_text(2), channels_text(6)], ["mono", "stereo", "6 ch"]);
    assert_eq!(length_text(384_000, 48_000), "0:08.000");
    assert_eq!(length_text(48_000 * 125 + 24, 48_000), "2:05.001");
    assert_eq!(rest_text("stereo", "0:08.000", true), "stereo · 0:08.000 · disk");
}
