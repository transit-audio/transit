//! The take-origin chunk (ADR 0073, amendment 2026-12-13, parts 2 and 3; acceptance 8.2, 8.7 and
//! 8.8 at the file level).
//!
//! Requirement 8.7, external readers: RIFF is decoded by transit's native reader and,
//! independently, by Symphonia 0.5.5's RIFF reader (`symphonia-format-riff`, the workspace's
//! pinned version). **RF64 is decoded by transit's reader only: no RF64-capable external reader
//! (FFmpeg, libsndfile) is available to this build, so the RF64 half of 8.7 stays open**
//! (Symphonia 0.5.5 does not read RF64).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::take_origin::{self, Fault, Origin, PAYLOAD_LEN, TakeOrigin, flags};
use crate::{AudioBuffer, FileFormat};

// --- CRC-32C -------------------------------------------------------------------------------

#[test]
fn crc32c_matches_the_published_check_values() {
    // The catalogue check value of CRC-32/ISCSI (CRC-32C) over "123456789".
    assert_eq!(take_origin::crc32c(b"123456789"), 0xE306_9283);
    // RFC 3720 appendix B.4 (the CRC bytes as sent, aa 36 91 8a and so on, little-endian).
    assert_eq!(take_origin::crc32c(&[0u8; 32]), 0x8A91_36AA);
    assert_eq!(take_origin::crc32c(&[0xFFu8; 32]), 0x62A8_AB43);
    let up: Vec<u8> = (0u8..32).collect();
    assert_eq!(take_origin::crc32c(&up), 0x46DD_794E);
    let down: Vec<u8> = (0u8..32).rev().collect();
    assert_eq!(take_origin::crc32c(&down), 0x113F_DB5C);
    assert_eq!(take_origin::crc32c(&[]), 0);
}

// --- The payload ---------------------------------------------------------------------------

fn origin() -> TakeOrigin {
    TakeOrigin {
        flags: flags::FINALIZED,
        pass: *b"pass-0123456789!",
        member: 2,
        session_rate: 48_000,
        latch: 48_000,
        lead_frames: 1_000,
        transport: 7,
        latch_output_frame: 123_456,
        track: 42,
        file_rate: 48_000,
    }
}

/// `payload` with its checksum recomputed, so a test reaches the check after the checksum.
fn resealed(mut payload: [u8; PAYLOAD_LEN]) -> [u8; PAYLOAD_LEN] {
    let crc = take_origin::crc32c(&payload[..76]);
    payload[76..].copy_from_slice(&crc.to_le_bytes());
    payload
}

#[test]
fn version_1_lays_its_fields_out_as_the_record_says() {
    let o = TakeOrigin { latch: -5, lead_frames: u64::MAX - 1, track: u64::MAX, ..origin() };
    let p = o.encode();
    assert_eq!(&p[0..4], b"TPL1");
    assert_eq!(u16::from_le_bytes([p[4], p[5]]), 1);
    assert_eq!(u16::from_le_bytes([p[6], p[7]]), flags::FINALIZED);
    assert_eq!(&p[8..24], b"pass-0123456789!");
    assert_eq!(u32::from_le_bytes(p[24..28].try_into().unwrap()), 2);
    assert_eq!(u32::from_le_bytes(p[28..32].try_into().unwrap()), 48_000);
    assert_eq!(i64::from_le_bytes(p[32..40].try_into().unwrap()), -5);
    assert_eq!(u64::from_le_bytes(p[40..48].try_into().unwrap()), u64::MAX - 1);
    assert_eq!(u64::from_le_bytes(p[48..56].try_into().unwrap()), 7);
    assert_eq!(u64::from_le_bytes(p[56..64].try_into().unwrap()), 123_456);
    assert_eq!(u64::from_le_bytes(p[64..72].try_into().unwrap()), u64::MAX);
    assert_eq!(u32::from_le_bytes(p[72..76].try_into().unwrap()), 48_000);
    assert_eq!(u32::from_le_bytes(p[76..80].try_into().unwrap()), take_origin::crc32c(&p[..76]));
    assert_eq!(take_origin::decode(&p), Ok(Some(o)), "it reads back");
}

#[test]
fn a_pending_descriptor_is_never_read_as_a_zero_lead() {
    let p = take_origin::pending();
    assert_eq!(&p[0..4], b"TPL1");
    assert_eq!(u16::from_le_bytes([p[6], p[7]]), 0, "no flag: not finalized");
    assert_eq!(take_origin::decode(&p), Ok(None));
}

#[test]
fn every_lead_flag_combination_version_1_allows_reads_back() {
    for (f, lead) in [
        (flags::FINALIZED, 1_000),
        (flags::FINALIZED | flags::ZERO_LEAD, 0),
        (flags::FINALIZED | flags::PRESS_LOST, 0),
        (flags::FINALIZED | flags::SHORTENED, 400),
        (flags::FINALIZED | flags::SHORTENED | flags::DEGRADED_CLOCK, 400),
        (flags::FINALIZED | flags::ZERO_LEAD | flags::DEGRADED_CLOCK, 0),
    ] {
        let o = TakeOrigin { flags: f, lead_frames: lead, ..origin() };
        assert_eq!(take_origin::decode(&o.encode()), Ok(Some(o)), "flags {f:#x}, lead {lead}");
    }
}

#[test]
fn a_damaged_or_foreign_payload_is_unverified_with_its_reason() {
    let good = origin().encode();
    assert_eq!(take_origin::decode(&good[..79]), Err(Fault::Length(79)));
    assert_eq!(take_origin::decode(&[good.as_slice(), &[0]].concat()), Err(Fault::Length(81)));
    let mut sig = good;
    sig[0] = b'X';
    assert_eq!(take_origin::decode(&resealed(sig)), Err(Fault::Signature));
    let mut ver = good;
    ver[4] = 2;
    assert_eq!(take_origin::decode(&resealed(ver)), Err(Fault::Version(2)));
    for at in [8, 33, 40, 75, 76, 79] {
        let mut torn = good;
        torn[at] ^= 0x01;
        assert_eq!(take_origin::decode(&torn), Err(Fault::Checksum), "byte {at} flipped");
    }
    let bad = |f: u16, lead: u64| resealed(TakeOrigin { flags: f, lead_frames: lead, ..origin() }.encode());
    for (f, lead) in [
        (flags::FINALIZED | 1 << 5, 1_000),                           // not placed, yet a lead
        (flags::FINALIZED | 1 << 6, 1_000),                           // a reserved bit
        (flags::FINALIZED | 1 << 15, 1_000),                          // the top reserved bit
        (flags::FINALIZED | flags::ZERO_LEAD, 1_000),                 // zero lead with a lead
        (flags::FINALIZED, 0),                                        // a zero lead that says not why
        (flags::FINALIZED | flags::ZERO_LEAD | flags::PRESS_LOST, 0), // both reasons
        (flags::FINALIZED | flags::SHORTENED, 0),                     // shortened to nothing is lost
        (flags::FINALIZED | flags::PRESS_LOST, 10),                   // lost, yet a lead
        (flags::ZERO_LEAD, 0),                                        // a pending descriptor with flags
    ] {
        assert_eq!(take_origin::decode(&bad(f, lead)), Err(Fault::Flags(f)), "flags {f:#x}, lead {lead}");
    }
    let zero_rate = resealed(TakeOrigin { file_rate: 0, ..origin() }.encode());
    assert_eq!(take_origin::decode(&zero_rate), Err(Fault::Flags(flags::FINALIZED)), "a finalized descriptor has rates");
}

/// A take whose start could not be placed on its audio says so in its own file (#846).
#[test]
fn a_descriptor_can_say_that_its_take_is_not_placed() {
    let o = TakeOrigin { flags: flags::FINALIZED | flags::PRESS_LOST | flags::NOT_PLACED, lead_frames: 0, ..origin() };
    assert_eq!(take_origin::decode(&o.encode()), Ok(Some(o)));
}

// --- The header ----------------------------------------------------------------------------

/// The chunk ids of `header` from offset 12, through `data`.
fn chunk_ids(header: &[u8]) -> Vec<String> {
    let mut ids = Vec::new();
    let mut at = 12;
    while at + 8 <= header.len() {
        let id = String::from_utf8_lossy(&header[at..at + 4]).into_owned();
        let size = u32::from_le_bytes(header[at + 4..at + 8].try_into().unwrap()) as usize;
        ids.push(id.clone());
        if id == "data" {
            break;
        }
        at += 8 + size + (size & 1);
    }
    ids
}

/// The RIFF size the header declares (RF64: the ds64 64-bit size).
fn riff_size(header: &[u8]) -> u64 {
    if &header[0..4] == b"RIFF" {
        u64::from(u32::from_le_bytes(header[4..8].try_into().unwrap()))
    } else {
        u64::from_le_bytes(header[20..28].try_into().unwrap())
    }
}

#[test]
fn the_chunk_sits_between_fact_and_data_at_a_fixed_header_length() {
    let payload = origin().encode();
    for channels in [1usize, 2, 6] {
        let plain = crate::wav_float_header(channels, 48_000, 0).unwrap();
        let mut lens = Vec::new();
        // 0 and 1,000 frames stay RIFF; 300 million frames at 6 channels is past 4 GiB, RF64.
        for frames in [0u64, 1_000, 300_000_000] {
            let h = take_origin::wav_float_header(channels, 48_000, frames, &payload).unwrap();
            let rf64 = channels * 4 * frames as usize > u32::MAX as usize - 200;
            assert_eq!(&h[0..4], if rf64 { b"RF64" } else { b"RIFF" }, "{channels} ch, {frames} frames");
            assert_eq!(chunk_ids(&h), [if rf64 { "ds64" } else { "JUNK" }, "fmt ", "fact", "tlpl", "data"]);
            let at = h.len() - 8 - take_origin::CHUNK_LEN;
            assert_eq!(&h[at..at + 4], b"tlpl");
            assert_eq!(u32::from_le_bytes(h[at + 4..at + 8].try_into().unwrap()), 80, "the size excludes the chunk header");
            assert_eq!(&h[at + 8..at + 88], &payload, "the descriptor as given");
            let data = (channels * 4) as u64 * frames;
            assert_eq!(riff_size(&h), h.len() as u64 - 8 + data, "the RIFF size counts the chunk");
            if !rf64 {
                assert_eq!(u32::from_le_bytes(h[h.len() - 4..].try_into().unwrap()) as u64, data);
            }
            lens.push(h.len());
        }
        assert!(lens.iter().all(|&l| l == plain.len() + take_origin::CHUNK_LEN), "fixed length {lens:?}");
    }
}

/// A recording: `header` and `frames` frames of `channels` interleaved, distinct samples.
fn samples(channels: usize, frames: usize) -> Vec<f32> {
    (0..channels * frames).map(|i| (i as f32 * 0.000_37).sin() * 0.9 + f32::from_bits(0x3380_0000 + i as u32 % 97)).collect()
}

fn file(header: Vec<u8>, data: &[f32]) -> Vec<u8> {
    let mut out = header;
    data.iter().for_each(|s| out.extend_from_slice(&s.to_le_bytes()));
    out
}

#[test]
fn a_scan_reads_the_origin_and_where_the_samples_begin() {
    let o = origin();
    let h = take_origin::wav_float_header(2, 48_000, 10, &o.encode()).unwrap();
    let f = file(h.clone(), &samples(2, 10));
    let s = take_origin::scan(&f, f.len() as u64).unwrap();
    assert_eq!((s.origin, s.data_start, s.channels, s.sample_rate), (Origin::Verified(o), h.len() as u64, 2, 48_000));
    // The header alone (the recorder reads only that much) says the same.
    assert_eq!(take_origin::scan(&h, f.len() as u64).unwrap(), s);
    let plain = crate::wav_float_header(2, 48_000, 10).unwrap();
    let s = take_origin::scan(&plain, plain.len() as u64 + 80).unwrap();
    assert_eq!((s.origin, s.data_start), (Origin::Absent, plain.len() as u64));
    let pending = take_origin::wav_float_header(2, 48_000, 0, &take_origin::pending()).unwrap();
    assert_eq!(take_origin::scan(&pending, pending.len() as u64).unwrap().origin, Origin::Pending);
}

/// `header` with `chunk` (id and body, padded) inserted before `data`, sizes fixed up (RIFF).
fn with_chunk(header: &[u8], id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let at = header.len() - 8;
    let mut c = id.to_vec();
    c.extend_from_slice(&(body.len() as u32).to_le_bytes());
    c.extend_from_slice(body);
    if body.len() % 2 == 1 {
        c.push(0);
    }
    let mut h = [&header[..at], &c, &header[at..]].concat();
    let size = u32::from_le_bytes(h[4..8].try_into().unwrap()) + c.len() as u32;
    h[4..8].copy_from_slice(&size.to_le_bytes());
    h
}

#[test]
fn a_scan_walks_unknown_chunks_and_odd_padding_and_reports_what_does_not_verify() {
    let o = origin();
    let plain = crate::wav_float_header(1, 48_000, 0).unwrap();
    // An unrelated odd-length chunk before the descriptor: padded, skipped, the origin verified.
    let h = with_chunk(&with_chunk(&plain, b"abcd", &[1, 2, 3]), b"tlpl", &o.encode());
    assert_eq!(take_origin::scan(&h, h.len() as u64).unwrap().origin, Origin::Verified(o));
    assert_eq!(take_origin::scan(&h, h.len() as u64).unwrap().data_start, h.len() as u64);
    // Two descriptors.
    let two = with_chunk(&h, b"tlpl", &o.encode());
    assert_eq!(take_origin::scan(&two, two.len() as u64).unwrap().origin, Origin::Unverified(Fault::Duplicate));
    // A descriptor of the wrong length (odd, padded): unverified, and `data` is still found.
    let long = with_chunk(&plain, b"tlpl", &[o.encode().as_slice(), &[9]].concat());
    let s = take_origin::scan(&long, long.len() as u64).unwrap();
    assert_eq!((s.origin, s.data_start), (Origin::Unverified(Fault::Length(81)), long.len() as u64));
    // A file rate that is not the file's.
    let other = TakeOrigin { file_rate: 44_100, ..o };
    let h = with_chunk(&plain, b"tlpl", &other.encode());
    assert_eq!(take_origin::scan(&h, h.len() as u64).unwrap().origin, Origin::Unverified(Fault::FileRate { chunk: 44_100, fmt: 48_000 }));
    // A torn descriptor.
    let mut torn = o.encode();
    torn[50] ^= 0xFF;
    let h = with_chunk(&plain, b"tlpl", &torn);
    assert_eq!(take_origin::scan(&h, h.len() as u64).unwrap().origin, Origin::Unverified(Fault::Checksum));
    // A descriptor after `data` is not this file's origin (a writer never puts one there).
    let mut after = plain.clone();
    after.extend_from_slice(b"tlpl");
    after.extend_from_slice(&80u32.to_le_bytes());
    after.extend_from_slice(&o.encode());
    assert_eq!(take_origin::scan(&after, after.len() as u64).unwrap().origin, Origin::Absent);
}

#[test]
fn a_scan_stays_in_bounds_on_malicious_lengths() {
    let plain = crate::wav_float_header(1, 48_000, 0).unwrap();
    let at = plain.len() - 8;
    // A chunk claiming u32::MAX bytes before `data`: `data` is unreachable; an error, no panic.
    let mut huge = plain[..at].to_vec();
    huge.extend_from_slice(b"tlpl");
    huge.extend_from_slice(&u32::MAX.to_le_bytes());
    huge.extend_from_slice(&plain[at..]);
    assert!(take_origin::scan(&huge, huge.len() as u64).is_err());
    assert!(take_origin::scan(&huge, u64::MAX).is_err(), "a file length beyond the bytes read changes nothing");
    // A prefix cut inside the descriptor.
    let h = take_origin::wav_float_header(1, 48_000, 0, &origin().encode()).unwrap();
    assert!(take_origin::scan(&h[..h.len() - 40], h.len() as u64).is_err());
    // Not a WAVE file, and a header with no `fmt `.
    assert!(take_origin::scan(b"RIFF\0\0\0\0AIFF", 12).is_err());
    let mut nofmt = b"RIFF\x0c\0\0\0WAVEdata\0\0\0\0".to_vec();
    nofmt[4] = 12;
    assert!(take_origin::scan(&nofmt, nofmt.len() as u64).is_err());
    // Tens of thousands of empty chunks: bounded.
    let mut many = plain[..at].to_vec();
    for _ in 0..200_000 {
        many.extend_from_slice(b"junk\0\0\0\0");
    }
    many.extend_from_slice(&plain[at..]);
    assert!(take_origin::scan(&many, many.len() as u64).is_err(), "past the chunk bound: refused, not walked forever");
}

// --- 8.7 and 8.8: readers decode the same samples ------------------------------------------

/// The samples of `f` as a reader gives them back: rate, channels, frames and every bit.
fn decoded(buf: &AudioBuffer) -> (u32, usize, usize, Vec<Vec<u32>>) {
    (buf.sample_rate, buf.channels.len(), buf.frames(), buf.channels.iter().map(|c| c.iter().map(|s| s.to_bits()).collect()).collect())
}

fn planar(interleaved: &[f32], channels: usize) -> Vec<Vec<u32>> {
    (0..channels).map(|c| interleaved.iter().skip(c).step_by(channels).map(|s| s.to_bits()).collect()).collect()
}

/// The `data` payload of `f`, located by the scan.
fn data_bytes(f: &[u8]) -> &[u8] {
    let s = take_origin::scan(f, f.len() as u64).unwrap();
    &f[s.data_start as usize..]
}

#[test]
fn riff_recordings_with_the_chunk_decode_to_the_same_samples_in_transit_and_symphonia() {
    for channels in [1usize, 2, 8] {
        for frames in [1usize, 147, 1_000, 1_919, 4_410] {
            let audio = samples(channels, frames);
            let with = file(take_origin::wav_float_header(channels, 48_000, frames as u64, &origin().encode()).unwrap(), &audio);
            let without = file(crate::wav_float_header(channels, 48_000, frames as u64).unwrap(), &audio);
            let want = (48_000, channels, frames, planar(&audio, channels));
            // 8.8: the samples themselves are byte for byte those of the recording without it.
            assert_eq!(data_bytes(&with), data_bytes(&without), "{channels} ch, {frames} frames: data unchanged");
            let (info, native) = crate::decode(&with, Some("wav")).unwrap();
            assert_eq!((info.format, decoded(&native)), (FileFormat::Wav, want.clone()), "transit's reader, {channels} ch, {frames}");
            let (_, plain) = crate::decode(&without, Some("wav")).unwrap();
            assert_eq!(decoded(&plain), want, "and without the chunk");
            let (_, sym) = crate::symph::decode(&with, FileFormat::Wav, u64::MAX).unwrap();
            assert_eq!(decoded(&sym), want, "Symphonia 0.5.5, {channels} ch, {frames} frames");
            // The probes agree too.
            let p = crate::probe_sized(&with[..with.len() - audio.len() * 4], with.len() as u64).unwrap();
            assert_eq!((p.frames, p.channels, p.sample_rate), (frames as u64, channels as u16, 48_000));
        }
    }
}

#[test]
fn rf64_recordings_with_the_chunk_decode_to_the_same_samples_in_transit() {
    // RF64 above 4 GiB cannot be written in a test; the promoted layout at a small length is the
    // same bytes but for the sizes. The external RF64 half of 8.7 is open (module doc).
    for channels in [1usize, 2, 8] {
        let frames = 1_919usize;
        let audio = samples(channels, frames);
        let with = file(take_origin::wav_float_header_rf64(channels, 48_000, frames as u64, &origin().encode()).unwrap(), &audio);
        assert_eq!(&with[0..4], b"RF64");
        assert_eq!(chunk_ids(&with), ["ds64", "fmt ", "fact", "tlpl", "data"]);
        let without = file(crate::wav_float_header(channels, 48_000, frames as u64).unwrap(), &audio);
        assert_eq!(data_bytes(&with), data_bytes(&without), "data unchanged by the chunk and the promotion");
        let (_, native) = crate::decode(&with, Some("wav")).unwrap();
        assert_eq!(decoded(&native), (48_000, channels, frames, planar(&audio, channels)));
        assert_eq!(take_origin::scan(&with, with.len() as u64).unwrap().origin, Origin::Verified(origin()));
    }
}

#[test]
fn a_chunk_size_that_misses_data_is_detected() {
    // The 8.7 control: the descriptor's size field corrupted so that the walk skips past `data`.
    let audio = samples(2, 147);
    let mut f = file(take_origin::wav_float_header(2, 48_000, 147, &origin().encode()).unwrap(), &audio);
    let at = f.len() - audio.len() * 4 - 8 - take_origin::CHUNK_LEN;
    assert_eq!(&f[at..at + 4], b"tlpl");
    f[at + 4..at + 8].copy_from_slice(&(80u32 + 8 + 16).to_le_bytes());
    let native = crate::decode(&f, Some("wav"));
    let same = native.as_ref().is_ok_and(|(_, b)| decoded(b) == (48_000, 2, 147, planar(&audio, 2)));
    assert!(!same, "transit's reader must not give the recording's samples back");
    let sym = crate::symph::decode(&f, FileFormat::Wav, u64::MAX);
    let same = sym.as_ref().is_ok_and(|(_, b)| decoded(b) == (48_000, 2, 147, planar(&audio, 2)));
    assert!(!same, "nor Symphonia's");
    assert!(
        take_origin::scan(&f, f.len() as u64)
            .map_or(true, |s| s.origin != Origin::Verified(origin()) || s.data_start != (f.len() - audio.len() * 4) as u64)
    );
}
