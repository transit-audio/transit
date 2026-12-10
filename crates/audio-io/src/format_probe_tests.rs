//! Tests for `format_probe` (ADR 0056 decision 2.9; ADR 0067 step 3a0). Fixtures are built here:
//! headers written byte by byte from the public format specifications (RIFF/WAVE and
//! `WAVE_FORMAT_EXTENSIBLE` from the Microsoft multimedia specification, AIFF 1.3 and AIFF-C,
//! FLAC's STREAMINFO block), and whole files from the crate's own encoders. No file is read from
//! disk.

use crate::{
    AudioBuffer, AudioInfo, BitDepth, Codec, EncodeOptions, FileFormat, FormatProbes, FormatState, Opener, ReadSeek, Result, SampleFormat, encode,
    probe_format,
};
use std::io::Cursor;
use std::sync::{Arc, Mutex};

fn chunk(id: &[u8; 4], body: &[u8], big_endian: bool) -> Vec<u8> {
    let mut b = id.to_vec();
    let n = body.len() as u32;
    b.extend(if big_endian { n.to_be_bytes() } else { n.to_le_bytes() });
    b.extend(body);
    if body.len() % 2 == 1 {
        b.push(0);
    }
    b
}

/// A RIFF WAVE file of `chunks`.
fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = chunks.concat();
    let mut b = b"RIFF".to_vec();
    b.extend((4 + body.len() as u32).to_le_bytes());
    b.extend(b"WAVE");
    b.extend(body);
    b
}

/// A 16-byte `fmt ` body: format tag, channels, rate, byte rate, block align, bits per sample.
fn fmt_body(tag: u16, channels: u16, rate: u32, bits: u16) -> Vec<u8> {
    let align = channels * bits.div_ceil(8);
    let mut b = Vec::new();
    b.extend(tag.to_le_bytes());
    b.extend(channels.to_le_bytes());
    b.extend(rate.to_le_bytes());
    b.extend((rate * u32::from(align)).to_le_bytes());
    b.extend(align.to_le_bytes());
    b.extend(bits.to_le_bytes());
    b
}

/// A 40-byte `WAVE_FORMAT_EXTENSIBLE` body: the 16 bytes with tag 0xFFFE, cbSize 22, the valid
/// bits, the channel mask and the subformat GUID (its first two bytes the subformat's tag).
fn ext_body(channels: u16, rate: u32, container: u16, valid: u16, sub: u16) -> Vec<u8> {
    let mut b = fmt_body(0xFFFE, channels, rate, container);
    b.extend(22u16.to_le_bytes());
    b.extend(valid.to_le_bytes());
    b.extend(3u32.to_le_bytes());
    b.extend(sub.to_le_bytes());
    b.extend([0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);
    b
}

/// A non-PCM `fmt ` body (WAVEFORMATEX): the 16 bytes and a zero cbSize.
fn fmtex_body(tag: u16, channels: u16, rate: u32, bits: u16) -> Vec<u8> {
    let mut b = fmt_body(tag, channels, rate, bits);
    b.extend(0u16.to_le_bytes());
    b
}

fn wav(fmt: Vec<u8>, data: usize) -> Vec<u8> {
    riff(&[chunk(b"fmt ", &fmt, false), chunk(b"data", &vec![0u8; data], false)])
}

/// The 80-bit extended rates (AIFF 1.3: sign and 15-bit exponent, then a 64-bit mantissa with its
/// integer bit set), written out by hand.
const RATE_44100: [u8; 10] = [0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0];
const RATE_48000: [u8; 10] = [0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0];
const RATE_96000: [u8; 10] = [0x40, 0x0F, 0xBB, 0x80, 0, 0, 0, 0, 0, 0];
const RATE_INFINITE: [u8; 10] = [0x7F, 0xFF, 0x80, 0, 0, 0, 0, 0, 0, 0];

/// A FORM file (`AIFF` or `AIFC`) with a COMM chunk (channels, frames, sample size, rate and, for
/// AIFF-C, the compression type and an empty name) and an SSND chunk of `data` bytes.
fn aiff(compression: Option<&[u8; 4]>, channels: u16, frames: u32, bits: u16, rate: [u8; 10], data: usize) -> Vec<u8> {
    let mut comm = Vec::new();
    comm.extend(channels.to_be_bytes());
    comm.extend(frames.to_be_bytes());
    comm.extend(bits.to_be_bytes());
    comm.extend(rate);
    if let Some(c) = compression {
        comm.extend(c);
        comm.extend([0, 0]);
    }
    let mut ssnd = vec![0u8; 8];
    ssnd.extend(vec![0u8; data]);
    let mut body = if compression.is_some() { b"AIFC".to_vec() } else { b"AIFF".to_vec() };
    if compression.is_some() {
        body.extend(chunk(b"FVER", &0xA280_5140u32.to_be_bytes(), true));
    }
    body.extend(chunk(b"COMM", &comm, true));
    body.extend(chunk(b"SSND", &ssnd, true));
    let mut b = b"FORM".to_vec();
    b.extend((body.len() as u32).to_be_bytes());
    b.extend(body);
    b
}

/// `fLaC` and a last-block STREAMINFO (34 bytes): block sizes 4096, frame sizes unknown (0), then
/// 20 bits of rate, 3 of channels − 1, 5 of bits per sample − 1 and 36 of total samples, and a
/// zero MD5.
fn flac(rate: u32, channels: u8, bits: u8, frames: u64) -> Vec<u8> {
    flac_block(0x80, 34, rate, channels, bits, frames)
}

fn flac_block(kind: u8, len: u8, rate: u32, channels: u8, bits: u8, frames: u64) -> Vec<u8> {
    let mut b = b"fLaC".to_vec();
    b.extend([kind, 0, 0, len]);
    b.extend(4096u16.to_be_bytes());
    b.extend(4096u16.to_be_bytes());
    b.extend([0u8; 6]);
    let packed = (u64::from(rate) << 44) | (u64::from(channels - 1) << 41) | (u64::from(bits - 1) << 36) | frames;
    b.extend(packed.to_be_bytes());
    b.extend([0u8; 16]);
    b
}

fn read(bytes: &[u8]) -> Result<AudioInfo> {
    probe_format(&mut Cursor::new(bytes), None)
}

/// One fixture and what its header declares: (name, bytes, format, codec, rate, channels, bits).
type Case = (&'static str, Vec<u8>, FileFormat, Codec, u32, u16, Option<u16>);

fn cases() -> Vec<Case> {
    use Codec::*;
    use FileFormat::{Aiff, Flac as FlacFile, Wav};
    vec![
        ("wav pcm 16", wav(fmt_body(1, 2, 44_100, 16), 400), Wav, Pcm, 44_100, 2, Some(16)),
        ("wav pcm 8", wav(fmt_body(1, 1, 22_050, 8), 100), Wav, Pcm, 22_050, 1, Some(8)),
        ("wav pcm 24", wav(fmt_body(1, 2, 48_000, 24), 600), Wav, Pcm, 48_000, 2, Some(24)),
        ("wav ext 20 in 24", wav(ext_body(2, 96_000, 24, 20, 1), 600), Wav, Pcm, 96_000, 2, Some(20)),
        ("wav ext no valid bits", wav(ext_body(2, 48_000, 24, 0, 1), 600), Wav, Pcm, 48_000, 2, Some(24)),
        ("wav ext valid past container", wav(ext_body(2, 48_000, 24, 28, 1), 600), Wav, Pcm, 48_000, 2, None),
        ("wav float 32", wav(fmt_body(3, 2, 48_000, 32), 800), Wav, Float, 48_000, 2, Some(32)),
        ("wav ext float 64", wav(ext_body(1, 44_100, 64, 64, 3), 800), Wav, Float, 44_100, 1, Some(64)),
        ("wav a-law", wav(fmtex_body(6, 1, 8_000, 8), 400), Wav, ALaw, 8_000, 1, None),
        ("aiff 20", aiff(None, 2, 100, 20, RATE_96000, 600), Aiff, Pcm, 96_000, 2, Some(20)),
        ("aiff 16", aiff(None, 1, 100, 16, RATE_44100, 200), Aiff, Pcm, 44_100, 1, Some(16)),
        ("aifc sowt 16", aiff(Some(b"sowt"), 2, 100, 16, RATE_48000, 400), Aiff, Pcm, 48_000, 2, Some(16)),
        ("aifc fl32", aiff(Some(b"fl32"), 2, 100, 32, RATE_48000, 800), Aiff, Float, 48_000, 2, Some(32)),
        ("flac 20", flac(96_000, 2, 20, 48_000), FlacFile, Flac, 96_000, 2, Some(20)),
        ("flac 16", flac(44_100, 1, 16, 1_000), FlacFile, Flac, 44_100, 1, Some(16)),
        ("flac 24 six channels", flac(48_000, 6, 24, 1_000), FlacFile, Flac, 48_000, 6, Some(24)),
        ("flac 12", flac(32_000, 2, 12, 1_000), FlacFile, Flac, 32_000, 2, Some(12)),
        ("flac 32", flac(192_000, 8, 32, 1_000), FlacFile, Flac, 192_000, 8, Some(32)),
    ]
}

#[test]
fn a_twenty_bit_flac_reports_twenty_bits() {
    let info = read(&flac(96_000, 2, 20, 48_000)).unwrap();
    assert_eq!((info.format, info.codec, info.sample_rate, info.channels, info.bits), (FileFormat::Flac, Codec::Flac, 96_000, 2, Some(20)));
    // The bucket stays a bucket: the exact depth is `bits`, never read back from it.
    assert_eq!(info.sample_format, SampleFormat::Int24);
}

#[test]
fn each_header_reports_its_exact_declared_depth_and_codec() {
    for (name, bytes, format, codec, rate, channels, bits) in cases() {
        let info = read(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((info.format, info.codec, info.sample_rate, info.channels, info.bits), (format, codec, rate, channels, bits), "{name}");
        assert_eq!(info.codec.is_lossy(), codec == Codec::ALaw, "{name}");
    }
}

#[test]
fn files_the_encoders_write_report_their_depth() {
    let mut buf = AudioBuffer::new(44_100, 2, 2_000);
    for (i, s) in buf.channels[0].iter_mut().enumerate() {
        *s = ((i % 100) as f32 - 50.0) / 100.0;
    }
    let cases = [
        (FileFormat::Wav, BitDepth::Int16, Codec::Pcm, Some(16)),
        (FileFormat::Wav, BitDepth::Int24, Codec::Pcm, Some(24)),
        (FileFormat::Wav, BitDepth::Float32, Codec::Float, Some(32)),
        (FileFormat::Aiff, BitDepth::Int24, Codec::Pcm, Some(24)),
        (FileFormat::Aiff, BitDepth::Float32, Codec::Float, Some(32)),
        (FileFormat::Flac, BitDepth::Int16, Codec::Flac, Some(16)),
        (FileFormat::Flac, BitDepth::Int24, Codec::Flac, Some(24)),
    ];
    for (format, bit_depth, codec, bits) in cases {
        let bytes = encode(&buf, &EncodeOptions { format, bit_depth, ..EncodeOptions::default() }).unwrap();
        let info = read(&bytes).unwrap();
        assert_eq!(
            (info.format, info.codec, info.sample_rate, info.channels, info.bits),
            (format, codec, 44_100, 2, bits),
            "{format:?} {bit_depth:?}"
        );
    }
    // A lossy file (read by `probe`, not header-only): its codec, no bit depth.
    let opus = encode(&AudioBuffer::new(48_000, 2, 4_800), &EncodeOptions { format: FileFormat::Opus, ..EncodeOptions::default() }).unwrap();
    let info = probe_format(&mut Cursor::new(&opus), Some("opus")).unwrap();
    assert_eq!((info.format, info.codec, info.sample_rate, info.channels, info.bits), (FileFormat::Opus, Codec::Opus, 48_000, 2, None));
    assert!(info.codec.is_lossy());
}

#[test]
fn truncated_headers_are_refused_or_read_exactly() {
    for (name, bytes, _, codec, rate, channels, bits) in cases() {
        let mut refused = 0;
        for cut in 0..bytes.len() {
            // Never a panic, and never a wrong answer: a prefix either fails or reads what the
            // whole header declares.
            if let Ok(info) = read(&bytes[..cut]) {
                assert_eq!((info.codec, info.sample_rate, info.channels, info.bits), (codec, rate, channels, bits), "{name} cut at {cut}");
            } else {
                refused += 1;
            }
        }
        // Every cut inside the header itself is refused.
        assert!(refused >= 12, "{name}: {refused} cuts refused");
    }
}

#[test]
fn malformed_headers_are_refused_without_panicking() {
    let mut huge = wav(fmt_body(1, 2, 44_100, 16), 4);
    huge[16..20].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        ("garbage", (0u8..=255).collect()),
        ("wav zero channels", wav(fmt_body(1, 0, 44_100, 16), 4)),
        ("wav zero rate", wav(fmt_body(1, 2, 0, 16), 4)),
        ("wav fmt too short", riff(&[chunk(b"fmt ", &[1, 0, 2, 0], false), chunk(b"data", &[0; 4], false)])),
        ("wav ext too short", riff(&[chunk(b"fmt ", &ext_body(2, 44_100, 24, 20, 1)[..20], false), chunk(b"data", &[0; 4], false)])),
        ("wav no fmt", riff(&[chunk(b"data", &[0; 4], false)])),
        ("wav no data", riff(&[chunk(b"fmt ", &fmt_body(1, 2, 44_100, 16), false)])),
        ("wav fmt larger than the file", huge),
        ("wav pcm 0 bits", wav(fmt_body(1, 2, 44_100, 0), 4)),
        ("wav pcm 40 bits", wav(fmt_body(1, 2, 44_100, 40), 10)),
        ("aiff 0 bits", aiff(None, 2, 1, 0, RATE_44100, 4)),
        ("aiff 40 bits", aiff(None, 2, 1, 40, RATE_44100, 10)),
        ("aiff zero channels", aiff(None, 0, 1, 16, RATE_44100, 4)),
        ("aiff infinite rate", aiff(None, 2, 1, 16, RATE_INFINITE, 4)),
        ("aiff zero rate", aiff(None, 2, 1, 16, [0; 10], 4)),
        ("flac not streaminfo first", flac_block(0x81, 34, 44_100, 2, 16, 10)),
        ("flac short streaminfo", flac_block(0x80, 33, 44_100, 2, 16, 10)),
        ("flac zero rate", flac(0, 2, 16, 10)),
        ("flac unknown length", flac(44_100, 2, 16, 0)),
        ("flac header only", b"fLaC".to_vec()),
    ];
    for (name, bytes) in cases {
        assert!(read(&bytes).is_err(), "{name}: {:?}", read(&bytes));
    }
}

#[test]
fn flipped_header_bytes_never_panic() {
    // Fuzz-style, deterministic: every byte of each header's first 64 set to each of four values.
    for (name, bytes, ..) in cases() {
        for at in 0..bytes.len().min(64) {
            for v in [0x00, 0x01, 0x80, 0xFF] {
                let mut b = bytes.clone();
                b[at] = v;
                // Only the absence of a panic is asserted; the answer may be either.
                let _ = read(&b).map(|info| assert!(info.sample_rate > 0, "{name} byte {at} = {v:#x}"));
            }
        }
    }
}

fn opener(bytes: Vec<u8>) -> Opener {
    Box::new(move || Ok(Box::new(Cursor::new(bytes)) as Box<dyn ReadSeek>))
}

#[test]
fn a_request_is_read_off_the_calling_thread_and_kept_per_key() {
    let mut store: FormatProbes<u32> = FormatProbes::new();
    let reader = Arc::new(Mutex::new(None));
    let seen = Arc::clone(&reader);
    let bytes = flac(96_000, 2, 20, 48_000);
    let open: Opener = Box::new(move || {
        *seen.lock().unwrap() = Some(std::thread::current().id());
        Ok(Box::new(Cursor::new(bytes)) as Box<dyn ReadSeek>)
    });
    assert!(store.state(&1).is_none());
    assert!(store.request(1, Some("flac"), open));
    assert!(store.request(2, None, opener(wav(fmt_body(1, 2, 44_100, 16), 40))));
    assert_eq!(store.state(&1), Some(&FormatState::Pending));
    assert!(store.pending());
    assert!(store.wait_one());
    assert!(store.wait_one());
    assert!(!store.pending());
    assert_eq!(store.info(&1).map(|i| (i.sample_rate, i.bits, i.codec)), Some((96_000, Some(20), Codec::Flac)));
    assert_eq!(store.info(&2).map(|i| (i.sample_rate, i.bits, i.codec)), Some((44_100, Some(16), Codec::Pcm)));
    let thread = reader.lock().unwrap().expect("the opener ran");
    assert_ne!(thread, std::thread::current().id(), "the read runs on the store's worker");
    // Kept: a second request for the same key reads nothing.
    assert!(!store.request(1, None, Box::new(|| Err(std::io::Error::other("not read again")))));
    assert_eq!(store.poll(), 0);
    assert_eq!(store.info(&1).map(|i| i.bits), Some(Some(20)));
}

#[test]
fn an_unreadable_or_malformed_file_is_unknown() {
    let mut store: FormatProbes<&str> = FormatProbes::new();
    store.request("missing", None, Box::new(|| Err(std::io::Error::new(std::io::ErrorKind::NotFound, "gone"))));
    store.request("malformed", None, opener(flac(0, 2, 16, 10)));
    store.request("truncated", None, opener(wav(fmt_body(1, 2, 44_100, 16), 40)[..30].to_vec()));
    for _ in 0..3 {
        assert!(store.wait_one());
    }
    for key in ["missing", "malformed", "truncated"] {
        assert!(matches!(store.state(&key), Some(FormatState::Unknown(_))), "{key}: {:?}", store.state(&key));
        assert!(store.info(&key).is_none(), "{key}: no rate and no depth");
    }
}

#[test]
fn a_forgotten_key_drops_its_late_answer() {
    let mut store: FormatProbes<u32> = FormatProbes::new();
    // The first read waits on the test (a handshake, no clock) until the key is forgotten and
    // asked for again with another file.
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let old = wav(fmt_body(1, 2, 44_100, 16), 40);
    store.request(
        7,
        None,
        Box::new(move || {
            let _ = gate.recv();
            Ok(Box::new(Cursor::new(old)) as Box<dyn ReadSeek>)
        }),
    );
    assert_eq!(store.poll(), 0, "the read is held");
    store.forget(&7);
    assert!(store.state(&7).is_none());
    assert!(store.request(7, None, opener(flac(96_000, 2, 20, 48_000))));
    release.send(()).unwrap();
    assert!(!store.wait_one(), "the forgotten request's answer is dropped");
    assert!(store.wait_one());
    assert_eq!(store.info(&7).map(|i| (i.sample_rate, i.bits)), Some((96_000, Some(20))));
}
