//! The take-origin chunk `tlpl` (ADR 0073, amendment 2026-12-13, part 2): a private, versioned
//! WAVE chunk transit writes into a punch recording before its first audio frame, saying where the
//! stream beginning at file frame zero was meant to start (the retained distance to the latch, in
//! file frames) and which take of which pass it belongs to. It does not certify that the frames
//! reached the disk. Readers that do not know it skip it (RIFF: unknown chunks are ignored).
//!
//! Version 1 payload, 80 bytes, little-endian: `TPL1`, version, flags, pass id (16), member,
//! session rate, latch position (signed session samples), retained lead (file frames), transport
//! identity, latch output frame, track id, file rate, CRC-32C of bytes 0 to 75. With its 8-byte
//! chunk header the chunk costs 88 bytes.

use crate::{AudioError, Result};

/// The chunk id.
pub const ID: [u8; 4] = *b"tlpl";
/// The version 1 payload's length (even: no pad byte).
pub const PAYLOAD_LEN: usize = 80;
/// The chunk with its header.
pub const CHUNK_LEN: usize = 8 + PAYLOAD_LEN;

/// The descriptor's flags (version 1); every other bit is reserved and zero.
pub mod flags {
    /// The descriptor is final: the writer knew the retained start and the latch.
    pub const FINALIZED: u16 = 1;
    /// A genuinely zero-length lead (no press lead on this take).
    pub const ZERO_LEAD: u16 = 1 << 1;
    /// The lead is shorter than the press asked for: history was unavailable.
    pub const SHORTENED: u16 = 1 << 2;
    /// The press was lost or could not be placed: the lead is zero for that reason.
    pub const PRESS_LOST: u16 = 1 << 3;
    /// The input clock was degraded when the origin was taken.
    pub const DEGRADED_CLOCK: u16 = 1 << 4;
    /// The start could not be placed on this audio: the file does not begin at the latch, and
    /// nothing may place it from this descriptor. Only with a zero lead. A reader that does not know
    /// the bit finds a reserved one set and does not verify the descriptor.
    pub const NOT_PLACED: u16 = 1 << 5;
    /// Every defined bit.
    pub const DEFINED: u16 = FINALIZED | ZERO_LEAD | SHORTENED | PRESS_LOST | DEGRADED_CLOCK | NOT_PLACED;
}

/// A finalized descriptor's fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakeOrigin {
    pub flags: u16,
    /// The pass's id (`PassId`'s 16 bytes).
    pub pass: [u8; 16],
    /// The take's member index within its pass.
    pub member: u32,
    pub session_rate: u32,
    /// The actual latch position, session samples.
    pub latch: i64,
    /// The retained start-to-latch distance, file frames.
    pub lead_frames: u64,
    /// The transport generation (or an equally stable mapping identity).
    pub transport: u64,
    /// The latch's output-device frame.
    pub latch_output_frame: u64,
    pub track: u64,
    /// The file's sample rate, checked against `fmt `.
    pub file_rate: u32,
}

/// Why a `tlpl` chunk does not verify.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The chunk's declared length is not version 1's.
    Length(u32),
    /// The chunk runs past the bytes read or the file.
    Truncated,
    Signature,
    Version(u16),
    Checksum,
    /// Reserved bits set, or a combination version 1 does not allow.
    Flags(u16),
    /// More than one `tlpl` before `data`.
    Duplicate,
    /// The descriptor's file rate disagrees with `fmt `.
    FileRate {
        chunk: u32,
        fmt: u32,
    },
}

/// What a take file says about its origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// No `tlpl` before `data`.
    Absent,
    /// Reserved, never finalized: never read as a zero lead.
    Pending,
    Verified(TakeOrigin),
    Unverified(Fault),
}

/// A take file's header as far as `data`: the origin and where the samples begin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scan {
    pub origin: Origin,
    /// The offset of the first sample byte.
    pub data_start: u64,
    pub channels: u16,
    pub sample_rate: u32,
}

/// CRC-32C (Castagnoli, reflected, as iSCSI and RFC 3720 use it).
pub fn crc32c(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0x82F6_3B78 } else { crc >> 1 };
        }
    }
    !crc
}

const SIGNATURE: [u8; 4] = *b"TPL1";
const VERSION: u16 = 1;
/// The checksum's offset: it covers every byte before it.
const CRC_AT: usize = 76;

fn sealed(mut p: [u8; PAYLOAD_LEN]) -> [u8; PAYLOAD_LEN] {
    let crc = crc32c(&p[..CRC_AT]);
    p[CRC_AT..].copy_from_slice(&crc.to_le_bytes());
    p
}

fn head(flags: u16) -> [u8; PAYLOAD_LEN] {
    let mut p = [0u8; PAYLOAD_LEN];
    p[0..4].copy_from_slice(&SIGNATURE);
    p[4..6].copy_from_slice(&VERSION.to_le_bytes());
    p[6..8].copy_from_slice(&flags.to_le_bytes());
    p
}

impl TakeOrigin {
    /// The version 1 payload, checksum included.
    pub fn encode(&self) -> [u8; PAYLOAD_LEN] {
        let mut p = head(self.flags);
        p[8..24].copy_from_slice(&self.pass);
        p[24..28].copy_from_slice(&self.member.to_le_bytes());
        p[28..32].copy_from_slice(&self.session_rate.to_le_bytes());
        p[32..40].copy_from_slice(&self.latch.to_le_bytes());
        p[40..48].copy_from_slice(&self.lead_frames.to_le_bytes());
        p[48..56].copy_from_slice(&self.transport.to_le_bytes());
        p[56..64].copy_from_slice(&self.latch_output_frame.to_le_bytes());
        p[64..72].copy_from_slice(&self.track.to_le_bytes());
        p[72..76].copy_from_slice(&self.file_rate.to_le_bytes());
        sealed(p)
    }

    /// Whether version 1 allows these flags with this lead: no reserved bit; a zero lead says why
    /// (genuinely none, or the press lost), and only a zero lead does; a shortened lead is not
    /// zero; a take that is not placed claims no lead; a finalized descriptor has both rates.
    fn valid(&self) -> bool {
        let f = self.flags;
        let has = |bit: u16| f & bit != 0;
        let zero = self.lead_frames == 0;
        f & !flags::DEFINED == 0
            && has(flags::FINALIZED)
            && !(has(flags::ZERO_LEAD) && has(flags::PRESS_LOST))
            && (has(flags::ZERO_LEAD) || has(flags::PRESS_LOST)) == zero
            && !(has(flags::SHORTENED) && zero)
            && !(has(flags::NOT_PLACED) && !zero)
            && self.session_rate != 0
            && self.file_rate != 0
    }
}

/// The payload of a reserved descriptor not finalized yet (no flag; every field zero).
pub fn pending() -> [u8; PAYLOAD_LEN] {
    sealed(head(0))
}

fn u32_at(p: &[u8], at: usize) -> u32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&p[at..at + 4]);
    u32::from_le_bytes(b)
}

fn u64_at(p: &[u8], at: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&p[at..at + 8]);
    u64::from_le_bytes(b)
}

/// A version 1 payload read back; `Ok(None)` for a pending descriptor.
pub fn decode(p: &[u8]) -> std::result::Result<Option<TakeOrigin>, Fault> {
    if p.len() != PAYLOAD_LEN {
        return Err(Fault::Length(u32::try_from(p.len()).unwrap_or(u32::MAX)));
    }
    if p[0..4] != SIGNATURE {
        return Err(Fault::Signature);
    }
    let version = u16::from_le_bytes([p[4], p[5]]);
    if version != VERSION {
        return Err(Fault::Version(version));
    }
    if u32_at(p, CRC_AT) != crc32c(&p[..CRC_AT]) {
        return Err(Fault::Checksum);
    }
    let f = u16::from_le_bytes([p[6], p[7]]);
    if f & flags::FINALIZED == 0 {
        return if f == 0 { Ok(None) } else { Err(Fault::Flags(f)) };
    }
    let mut pass = [0u8; 16];
    pass.copy_from_slice(&p[8..24]);
    let o = TakeOrigin {
        flags: f,
        pass,
        member: u32_at(p, 24),
        session_rate: u32_at(p, 28),
        latch: i64::from_le_bytes(u64_at(p, 32).to_le_bytes()),
        lead_frames: u64_at(p, 40),
        transport: u64_at(p, 48),
        latch_output_frame: u64_at(p, 56),
        track: u64_at(p, 64),
        file_rate: u32_at(p, 72),
    };
    if o.valid() { Ok(Some(o)) } else { Err(Fault::Flags(f)) }
}

/// The header of a recording carrying `payload` in a `tlpl` chunk between `fact` and `data`:
/// [`crate::wav_float_header`] with the chunk added. Its length does not depend on `frames`, so
/// the recorder rewrites it in place as the file grows, and RF64 promotion keeps the samples where
/// they are; only the size fields change between rewrites, never the descriptor.
pub fn wav_float_header(channels: usize, sample_rate: u32, frames: u64, payload: &[u8; PAYLOAD_LEN]) -> Result<Vec<u8>> {
    header(channels, sample_rate, frames, payload, false)
}

fn header(channels: usize, sample_rate: u32, frames: u64, payload: &[u8; PAYLOAD_LEN], force_rf64: bool) -> Result<Vec<u8>> {
    if channels == 0 || sample_rate == 0 {
        return Err(AudioError::Encode("a WAV needs channels and a sample rate".into()));
    }
    let plain = |rf64| crate::wav::header(channels, sample_rate, (32, true), None, None, frames, rf64);
    let mut h = plain(force_rf64)?;
    // A RIFF size the chunk would carry past 32 bits: the RF64 layout, as for any longer file.
    let riff = |h: &[u8]| h.get(0..4) == Some(b"RIFF".as_slice());
    if riff(&h) && u32_at(&h, 4).checked_add(CHUNK_LEN as u32).is_none() {
        h = plain(true)?;
    }
    let at = h.len().checked_sub(8).ok_or_else(|| AudioError::Encode("WAV header without data".into()))?;
    let mut chunk = Vec::with_capacity(CHUNK_LEN);
    chunk.extend_from_slice(&ID);
    chunk.extend_from_slice(&(PAYLOAD_LEN as u32).to_le_bytes());
    chunk.extend_from_slice(payload);
    h.splice(at..at, chunk);
    if riff(&h) {
        let size = u32_at(&h, 4) + CHUNK_LEN as u32;
        h[4..8].copy_from_slice(&size.to_le_bytes());
    } else {
        // RF64: the ds64 chunk is first, its 64-bit RIFF size at 20.
        let size = u64_at(&h, 20).saturating_add(CHUNK_LEN as u64);
        h[20..28].copy_from_slice(&size.to_le_bytes());
    }
    Ok(h)
}

/// The chunks of `prefix` (the first bytes of a file of `file_len` bytes) as far as `data`,
/// walked within bounds: at most the WAV reader's chunk bound, no chunk read past `prefix`
/// or the file. An error when it is not a WAVE file with `fmt ` and `data` in `prefix`. Only a
/// `tlpl` before `data` is the file's origin; one after it is not looked at.
pub fn scan(prefix: &[u8], file_len: u64) -> Result<Scan> {
    use crate::pcm::{le_u16, le_u32, tag};
    let bad = |why: &str| AudioError::Malformed(format!("take header: {why}"));
    if !crate::wav::is_wav(prefix) {
        return Err(bad("not a RIFF/RF64 WAVE file"));
    }
    let limit = prefix.len().min(usize::try_from(file_len).unwrap_or(usize::MAX));
    let mut fmt: Option<(u16, u32)> = None;
    let mut found: Option<std::result::Result<Option<TakeOrigin>, Fault>> = None;
    let mut duplicate = false;
    let mut pos = 12usize;
    for _ in 0..crate::wav::MAX_CHUNKS {
        let (Some(id), Some(size)) = (tag(prefix, pos), le_u32(prefix, pos + 4)) else {
            return Err(bad("no data chunk within the bytes read"));
        };
        let body = pos.checked_add(8).ok_or_else(|| bad("chunk offset overflow"))?;
        if id == *b"data" {
            let (channels, sample_rate) = fmt.ok_or_else(|| bad("no fmt chunk before data"))?;
            let origin = match found {
                None => Origin::Absent,
                Some(_) if duplicate => Origin::Unverified(Fault::Duplicate),
                Some(Err(f)) => Origin::Unverified(f),
                Some(Ok(None)) => Origin::Pending,
                Some(Ok(Some(o))) if o.file_rate != sample_rate => Origin::Unverified(Fault::FileRate { chunk: o.file_rate, fmt: sample_rate }),
                Some(Ok(Some(o))) => Origin::Verified(o),
            };
            return Ok(Scan { origin, data_start: body as u64, channels, sample_rate });
        }
        let declared = usize::try_from(size).map_err(|_| bad("chunk size overflow"))?;
        let end = body.checked_add(declared).filter(|&e| e <= limit).ok_or_else(|| bad("a chunk runs past the bytes read"))?;
        let c = &prefix[body..end];
        match &id {
            b"fmt " => match (le_u16(c, 2), le_u32(c, 4)) {
                (Some(ch), Some(rate)) if c.len() >= 16 && ch > 0 && rate > 0 => fmt = Some((ch, rate)),
                _ => return Err(bad("unreadable fmt chunk")),
            },
            id if *id == ID => {
                if found.is_some() {
                    duplicate = true;
                } else {
                    found = Some(decode(c));
                }
            }
            _ => {}
        }
        pos = end.checked_add(declared & 1).ok_or_else(|| bad("chunk offset overflow"))?;
    }
    Err(bad("too many chunks before data"))
}

/// [`wav_float_header`] in the promoted RF64 layout at any length (tests: RF64 above 4 GiB cannot
/// be written in one).
#[cfg(test)]
pub(crate) fn wav_float_header_rf64(channels: usize, sample_rate: u32, frames: u64, payload: &[u8; PAYLOAD_LEN]) -> Result<Vec<u8>> {
    header(channels, sample_rate, frames, payload, true)
}
