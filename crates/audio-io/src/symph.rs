//! Decode path for everything that isn't native PCM WAV/AIFF, backed by `symphonia`.

use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{
    CODEC_TYPE_AAC, CODEC_TYPE_ADPCM_G722, CODEC_TYPE_ADPCM_G726, CODEC_TYPE_ADPCM_G726LE, CODEC_TYPE_ADPCM_IMA_QT, CODEC_TYPE_ADPCM_IMA_WAV,
    CODEC_TYPE_ADPCM_MS, CODEC_TYPE_ALAC, CODEC_TYPE_FLAC, CODEC_TYPE_MP1, CODEC_TYPE_MP2, CODEC_TYPE_MP3, CODEC_TYPE_NULL, CODEC_TYPE_OPUS,
    CODEC_TYPE_PCM_ALAW, CODEC_TYPE_PCM_F32BE, CODEC_TYPE_PCM_F32BE_PLANAR, CODEC_TYPE_PCM_F32LE, CODEC_TYPE_PCM_F32LE_PLANAR, CODEC_TYPE_PCM_F64BE,
    CODEC_TYPE_PCM_F64BE_PLANAR, CODEC_TYPE_PCM_F64LE, CODEC_TYPE_PCM_F64LE_PLANAR, CODEC_TYPE_PCM_MULAW, CODEC_TYPE_PCM_S8,
    CODEC_TYPE_PCM_S8_PLANAR, CODEC_TYPE_PCM_S16BE, CODEC_TYPE_PCM_S16BE_PLANAR, CODEC_TYPE_PCM_S16LE, CODEC_TYPE_PCM_S16LE_PLANAR,
    CODEC_TYPE_PCM_S24BE, CODEC_TYPE_PCM_S24BE_PLANAR, CODEC_TYPE_PCM_S24LE, CODEC_TYPE_PCM_S24LE_PLANAR, CODEC_TYPE_PCM_S32BE,
    CODEC_TYPE_PCM_S32BE_PLANAR, CODEC_TYPE_PCM_S32LE, CODEC_TYPE_PCM_S32LE_PLANAR, CODEC_TYPE_PCM_U8, CODEC_TYPE_PCM_U8_PLANAR,
    CODEC_TYPE_PCM_U16BE, CODEC_TYPE_PCM_U16BE_PLANAR, CODEC_TYPE_PCM_U16LE, CODEC_TYPE_PCM_U16LE_PLANAR, CODEC_TYPE_PCM_U24BE,
    CODEC_TYPE_PCM_U24BE_PLANAR, CODEC_TYPE_PCM_U24LE, CODEC_TYPE_PCM_U24LE_PLANAR, CODEC_TYPE_PCM_U32BE, CODEC_TYPE_PCM_U32BE_PLANAR,
    CODEC_TYPE_PCM_U32LE, CODEC_TYPE_PCM_U32LE_PLANAR, CODEC_TYPE_VORBIS, CodecParameters, CodecType, Decoder, DecoderOptions,
};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions, ReadBytes};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Instantiate;

use crate::pcm::{MAX_DECODE_SAMPLES, be_u32};
use crate::{AudioBuffer, AudioError, AudioInfo, Codec, FileFormat, Result, SampleFormat};

/// The most frames a packet may declare: decoders allocate a packet's frames up front, and ALAC
/// takes its frame length from the file (encoders use 4096).
const MAX_PACKET_FRAMES: u64 = 1 << 20;

fn map_err(e: SymError) -> AudioError {
    match e {
        SymError::Unsupported(m) => AudioError::Unsupported(m.to_string()),
        SymError::LimitError(m) => AudioError::TooLarge(m.to_string()),
        other => AudioError::Malformed(other.to_string()),
    }
}

/// Run `f`, turning a panic inside the third-party decoder into an error.
pub(crate) fn guarded<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err(AudioError::Malformed("decoder failed on malformed input".into())))
}

/// Symphonia's probe loop (`Probe::format`, whose hint 0.5 ignores), checking the container it
/// finds before its reader allocates whatever the file claims.
fn open(bytes: &[u8]) -> Result<Box<dyn FormatReader>> {
    open_source(bytes, Box::new(Cursor::new(bytes.to_vec())))
}

/// [`open`] over `source`, a reader of the same `bytes` (the checks walk `bytes`; the format
/// reader reads `source`).
fn open_source(bytes: &[u8], source: Box<dyn MediaSource>) -> Result<Box<dyn FormatReader>> {
    let mut mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
    let fmt_opts = FormatOptions { enable_gapless: true, ..FormatOptions::default() };
    loop {
        let found = symphonia::default::get_probe().next(&mut mss).map_err(map_err)?;
        let at = usize::try_from(mss.pos()).unwrap_or(usize::MAX);
        let head = bytes.get(at..).unwrap_or_default();
        match (found, head.get(..10)) {
            (Instantiate::Format(reader), _) => {
                match head.get(..4) {
                    Some(b"caff") => crate::caf::check(bytes, at)?,
                    Some(b"ftyp") => crate::mp4::check(bytes, at.saturating_sub(4))?,
                    Some(b"fLaC") => crate::flac::check_metadata(bytes, at)?,
                    Some(b"RIFF") => crate::wav::check_info(bytes, at)?,
                    _ => {}
                }
                return reader(mss, &fmt_opts).map_err(map_err);
            }
            // Tags aren't used, and symphonia allocates whatever an ID3v2 frame claims: skip it.
            (Instantiate::Metadata(_), Some([b'I', b'D', b'3', _, _, _, size @ ..])) => {
                let size = size.iter().fold(0u64, |v, &x| (v << 7) | u64::from(x & 0x7f));
                mss.ignore_bytes(10 + size).map_err(|e| AudioError::Malformed(e.to_string()))?;
            }
            (Instantiate::Metadata(tag), _) => {
                tag(&MetadataOptions::default()).read_all(&mut mss).map_err(map_err)?;
            }
        }
    }
}

fn format_from_codec(codec: CodecType, detected: FileFormat) -> FileFormat {
    if detected != FileFormat::Other {
        return detected;
    }
    match codec {
        c if c == CODEC_TYPE_FLAC => FileFormat::Flac,
        c if c == CODEC_TYPE_MP3 || c == CODEC_TYPE_MP2 || c == CODEC_TYPE_MP1 => FileFormat::Mp3,
        c if c == CODEC_TYPE_AAC => FileFormat::Aac,
        c if c == CODEC_TYPE_ALAC => FileFormat::Alac,
        c if c == CODEC_TYPE_VORBIS => FileFormat::Ogg,
        _ => FileFormat::Other,
    }
}

fn sample_format_of(p: &CodecParameters) -> SampleFormat {
    let c = p.codec;
    if c == CODEC_TYPE_PCM_F32LE || c == CODEC_TYPE_PCM_F32BE {
        return SampleFormat::Float32;
    }
    if c == CODEC_TYPE_PCM_F64LE || c == CODEC_TYPE_PCM_F64BE {
        return SampleFormat::Float64;
    }
    let lossy = [
        CODEC_TYPE_MP1,
        CODEC_TYPE_MP2,
        CODEC_TYPE_MP3,
        CODEC_TYPE_AAC,
        CODEC_TYPE_VORBIS,
        CODEC_TYPE_OPUS,
        CODEC_TYPE_ADPCM_MS,
        CODEC_TYPE_ADPCM_IMA_WAV,
        CODEC_TYPE_ADPCM_IMA_QT,
        CODEC_TYPE_ADPCM_G722,
        CODEC_TYPE_ADPCM_G726,
        CODEC_TYPE_ADPCM_G726LE,
        CODEC_TYPE_PCM_ALAW,
        CODEC_TYPE_PCM_MULAW,
    ];
    let lossless = !lossy.contains(&c);
    match (lossless, p.bits_per_sample) {
        (true, Some(1..=8)) => SampleFormat::Int8,
        (true, Some(9..=16)) => SampleFormat::Int16,
        (true, Some(17..=24)) => SampleFormat::Int24,
        (true, Some(25..=32)) => SampleFormat::Int32,
        _ => SampleFormat::Compressed,
    }
}

/// The codec's identity (PCM's many layouts as one, float apart).
fn codec_of(c: CodecType) -> Codec {
    const PCM: [CodecType; 28] = [
        CODEC_TYPE_PCM_S32LE,
        CODEC_TYPE_PCM_S32LE_PLANAR,
        CODEC_TYPE_PCM_S32BE,
        CODEC_TYPE_PCM_S32BE_PLANAR,
        CODEC_TYPE_PCM_S24LE,
        CODEC_TYPE_PCM_S24LE_PLANAR,
        CODEC_TYPE_PCM_S24BE,
        CODEC_TYPE_PCM_S24BE_PLANAR,
        CODEC_TYPE_PCM_S16LE,
        CODEC_TYPE_PCM_S16LE_PLANAR,
        CODEC_TYPE_PCM_S16BE,
        CODEC_TYPE_PCM_S16BE_PLANAR,
        CODEC_TYPE_PCM_S8,
        CODEC_TYPE_PCM_S8_PLANAR,
        CODEC_TYPE_PCM_U32LE,
        CODEC_TYPE_PCM_U32LE_PLANAR,
        CODEC_TYPE_PCM_U32BE,
        CODEC_TYPE_PCM_U32BE_PLANAR,
        CODEC_TYPE_PCM_U24LE,
        CODEC_TYPE_PCM_U24LE_PLANAR,
        CODEC_TYPE_PCM_U24BE,
        CODEC_TYPE_PCM_U24BE_PLANAR,
        CODEC_TYPE_PCM_U16LE,
        CODEC_TYPE_PCM_U16LE_PLANAR,
        CODEC_TYPE_PCM_U16BE,
        CODEC_TYPE_PCM_U16BE_PLANAR,
        CODEC_TYPE_PCM_U8,
        CODEC_TYPE_PCM_U8_PLANAR,
    ];
    const FLOAT: [CodecType; 8] = [
        CODEC_TYPE_PCM_F32LE,
        CODEC_TYPE_PCM_F32LE_PLANAR,
        CODEC_TYPE_PCM_F32BE,
        CODEC_TYPE_PCM_F32BE_PLANAR,
        CODEC_TYPE_PCM_F64LE,
        CODEC_TYPE_PCM_F64LE_PLANAR,
        CODEC_TYPE_PCM_F64BE,
        CODEC_TYPE_PCM_F64BE_PLANAR,
    ];
    const ADPCM: [CodecType; 6] = [
        CODEC_TYPE_ADPCM_G722,
        CODEC_TYPE_ADPCM_G726,
        CODEC_TYPE_ADPCM_G726LE,
        CODEC_TYPE_ADPCM_MS,
        CODEC_TYPE_ADPCM_IMA_WAV,
        CODEC_TYPE_ADPCM_IMA_QT,
    ];
    match c {
        c if PCM.contains(&c) => Codec::Pcm,
        c if FLOAT.contains(&c) => Codec::Float,
        c if ADPCM.contains(&c) => Codec::Adpcm,
        c if c == CODEC_TYPE_PCM_ALAW => Codec::ALaw,
        c if c == CODEC_TYPE_PCM_MULAW => Codec::MuLaw,
        c if c == CODEC_TYPE_FLAC => Codec::Flac,
        c if c == CODEC_TYPE_ALAC => Codec::Alac,
        c if c == CODEC_TYPE_OPUS => Codec::Opus,
        c if c == CODEC_TYPE_VORBIS => Codec::Vorbis,
        c if c == CODEC_TYPE_MP1 => Codec::Mp1,
        c if c == CODEC_TYPE_MP2 => Codec::Mp2,
        c if c == CODEC_TYPE_MP3 => Codec::Mp3,
        c if c == CODEC_TYPE_AAC => Codec::Aac,
        _ => Codec::Other,
    }
}

fn info_of(reader: &dyn FormatReader, detected: FileFormat) -> Result<(u32, AudioInfo)> {
    let track = reader
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| AudioError::Unsupported("no decodable audio track".into()))?;
    let p = &track.codec_params;
    let sample_rate = p.sample_rate.filter(|&r| r > 0).ok_or_else(|| AudioError::Malformed("unknown sample rate".into()))?;
    let channels = p.channels.map(|c| c.count()).unwrap_or(0);
    let channels = u16::try_from(channels).map_err(|_| AudioError::Unsupported("too many channels".into()))?;
    let codec = codec_of(p.codec);
    // The container's declared depth, for a codec that has one (never for a lossy or unnamed one).
    let bits =
        if codec.is_lossy() || codec == Codec::Other { None } else { p.bits_per_sample.and_then(|b| u16::try_from(b).ok()).filter(|&b| b > 0) };
    Ok((
        track.id,
        AudioInfo {
            format: format_from_codec(p.codec, detected),
            sample_format: sample_format_of(p),
            sample_rate,
            channels,
            frames: p.n_frames.unwrap_or(0),
            bwf: None,
            codec,
            bits,
        },
    ))
}

/// The first audio track of a file, decoded packet by packet: [`run`] collects every packet, the
/// streamed reader (`crate::blocks`) hands them out as it is asked for blocks. One decode path, so
/// both give the same samples.
pub(crate) struct Packets {
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    /// What the container says; `channels` follows the decoded stream once a packet decodes.
    pub(crate) info: AudioInfo,
    /// The frame count the container declares, if any.
    pub(crate) declared_frames: Option<u64>,
    sbuf: Option<SampleBuffer<f32>>,
    exact_packet_timing: bool,
    next_packet_ts: Option<u64>,
    /// Frames decoded so far.
    pub(crate) frames: u64,
    /// Channels of the first decoded packet (0 until one decodes).
    pub(crate) channels: usize,
    /// A decode error not yet known to be at the end of the stream: if the stream ends before
    /// another packet of the track, that last packet is dropped; if one follows, it is a refusal.
    pending_decode_error: Option<String>,
}

impl Packets {
    /// Open `source`, a reader of `bytes` (the container checks walk `bytes`).
    pub(crate) fn open(bytes: &[u8], source: Box<dyn MediaSource>, detected: FileFormat) -> Result<Self> {
        let reader = open_source(bytes, source)?;
        let (track_id, info) = info_of(reader.as_ref(), detected)?;
        let params = reader
            .tracks()
            .iter()
            .find(|t| t.id == track_id)
            .map(|t| t.codec_params.clone())
            .ok_or_else(|| AudioError::Malformed("track vanished".into()))?;
        let alac = params.extra_data.as_deref().filter(|_| params.codec == CODEC_TYPE_ALAC).and_then(|d| be_u32(d, 0));
        if params.max_frames_per_packet.into_iter().chain(alac.map(u64::from)).any(|n| n > MAX_PACKET_FRAMES) {
            return Err(AudioError::Malformed("the file declares packets far longer than any codec uses".into()));
        }
        let decoder = symphonia::default::get_codecs().make(&params, &DecoderOptions::default()).map_err(map_err)?;
        // Native FLAC timestamps and durations are exact sample counts. Other containers can
        // omit packet durations (Matroska) or round timestamps, so do not infer gaps there.
        let exact_packet_timing = detected == FileFormat::Flac
            && params.codec == CODEC_TYPE_FLAC
            && params.time_base.is_some_and(|base| base.numer == 1 && base.denom == info.sample_rate);
        Ok(Packets {
            reader,
            decoder,
            track_id,
            info,
            declared_frames: params.n_frames,
            sbuf: None,
            exact_packet_timing,
            next_packet_ts: None,
            frames: 0,
            channels: 0,
            pending_decode_error: None,
        })
    }

    /// The stream ended. A decode error held back from the last packet means that packet is
    /// dropped (encoders can end a stream with a frame whose last granule is empty, which the
    /// decoder rejects); with nothing decoded before it, the file is still refused.
    fn end_of_stream(&mut self) -> Result<Option<(usize, usize)>> {
        match self.pending_decode_error.take() {
            Some(m) if self.frames == 0 => Err(AudioError::Malformed(format!("corrupt audio packet: {m}"))),
            Some(m) => {
                log::warn!("the last audio packet could not be decoded and was dropped: {m}");
                Ok(None)
            }
            None => Ok(None),
        }
    }

    /// Decode the next packet of the track: `Some((frames, channels))`, its interleaved samples in
    /// [`Self::samples`] when `copy`; `None` at the end of the stream.
    pub(crate) fn next(&mut self, copy: bool) -> Result<Option<(usize, usize)>> {
        loop {
            let packet = match self.reader.next_packet() {
                Ok(p) => p,
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return self.end_of_stream(),
                Err(SymError::ResetRequired) => return self.end_of_stream(),
                Err(e) => {
                    if self.frames == 0 {
                        return Err(map_err(e));
                    }
                    log::warn!("stopping decode after demux error: {e}");
                    return self.end_of_stream();
                }
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            // A packet after a decode error: the error was in the middle of the stream.
            if let Some(m) = self.pending_decode_error.take() {
                return Err(AudioError::Malformed(format!("corrupt audio packet: {m}")));
            }
            // Some demuxers discard corrupt packets internally. Their next timestamp still
            // exposes the missing duration; never concatenate across that gap.
            if self.exact_packet_timing && self.next_packet_ts.is_some_and(|expected| packet.ts > expected) {
                return Err(AudioError::Malformed("audio packet timeline contains a gap".into()));
            }
            self.next_packet_ts = (packet.dur > 0).then(|| packet.ts.checked_add(packet.dur)).flatten();
            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                // A skipped packet would move all later audio earlier. Packet durations are not
                // available for every codec, so refuse the import instead of returning a short
                // clip, unless no packet follows: then nothing shifts and the audio so far is kept.
                Err(SymError::DecodeError(m)) => {
                    self.pending_decode_error = Some(m.to_string());
                    continue;
                }
                Err(SymError::IoError(_)) => return Ok(None),
                Err(e) => return Err(map_err(e)),
            };
            let spec = *decoded.spec();
            let ch = spec.channels.count();
            if ch == 0 {
                continue;
            }
            if self.channels == 0 {
                // The decoded stream is authoritative for the channel count.
                self.info.channels = u16::try_from(ch).map_err(|_| AudioError::Unsupported("too many channels".into()))?;
                self.channels = ch;
            }
            let n = decoded.frames();
            self.frames = self.frames.saturating_add(n as u64);
            if copy {
                let needed = decoded.capacity() as u64;
                let sb = match &mut self.sbuf {
                    Some(sb) if sb.capacity() >= decoded.capacity() * ch => sb,
                    _ => self.sbuf.insert(SampleBuffer::<f32>::new(needed, spec)),
                };
                sb.copy_interleaved_ref(decoded);
            }
            return Ok(Some((n, ch)));
        }
    }

    /// The interleaved samples of the packet [`Self::next`] last copied.
    pub(crate) fn samples(&self) -> &[f32] {
        self.sbuf.as_ref().map_or(&[], SampleBuffer::samples)
    }
}

/// Decode the whole first audio track. When `count_only`, samples are counted but not stored.
fn run(bytes: &[u8], detected: FileFormat, count_only: bool, limit: u64) -> Result<(AudioInfo, AudioBuffer)> {
    let limit = limit.min(MAX_DECODE_SAMPLES);
    let mut packets = Packets::open(bytes, Box::new(Cursor::new(bytes.to_vec())), detected)?;
    if let Some(n) = packets.declared_frames {
        let total = n.saturating_mul(u64::from(packets.info.channels.max(1)));
        if !count_only && total > limit {
            return Err(AudioError::TooLarge(format!("{total} samples exceeds the decode limit")));
        }
    }
    // The vectors grow with the samples actually decoded: a header's length is never reserved (a
    // short file can claim any length).
    let mut planar: Vec<Vec<f32>> = Vec::new();
    while let Some((_, ch)) = packets.next(!count_only)? {
        if planar.is_empty() {
            planar = (0..ch).map(|_| Vec::new()).collect();
        }
        if packets.frames.saturating_mul(ch as u64) > limit {
            return Err(AudioError::TooLarge(format!("decoded audio exceeds the {limit}-sample limit")));
        }
        if count_only {
            continue;
        }
        for frame in packets.samples().chunks_exact(ch) {
            for (dst, &s) in planar.iter_mut().zip(frame) {
                dst.push(if s.is_finite() { s } else { 0.0 });
            }
        }
    }
    let frames = packets.frames;
    let mut info = packets.info;
    if info.channels == 0 {
        return Err(AudioError::Malformed("stream contains no audio".into()));
    }
    if planar.is_empty() {
        planar = (0..usize::from(info.channels)).map(|_| Vec::new()).collect();
    }
    info.frames = if count_only { frames } else { planar.iter().map(Vec::len).min().unwrap_or(0) as u64 };
    #[cfg(test)]
    PLANAR_CAPACITY.with(|c| c.set(planar.iter().map(Vec::capacity).max().unwrap_or(0)));
    let sample_rate = info.sample_rate;
    Ok((info, AudioBuffer { sample_rate, channels: planar }))
}

#[cfg(test)]
thread_local! {
    /// The largest channel capacity the last decode on this thread ended with: a test shows a
    /// header's claimed length was not reserved.
    pub(crate) static PLANAR_CAPACITY: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn probe(bytes: &[u8], detected: FileFormat) -> Result<AudioInfo> {
    guarded(|| {
        let reader = open(bytes)?;
        let (_, info) = info_of(reader.as_ref(), detected)?;
        if info.frames > 0 && info.channels > 0 {
            return Ok(info);
        }
        // Length not in the header (e.g. MP3 without a Xing frame): count by decoding.
        run(bytes, detected, true, MAX_DECODE_SAMPLES).map(|(i, _)| i)
    })
}

/// Decodes at most `limit` samples (all channels), else [`AudioError::TooLarge`] before more is held.
pub(crate) fn decode(bytes: &[u8], detected: FileFormat, limit: u64) -> Result<(AudioInfo, AudioBuffer)> {
    guarded(|| run(bytes, detected, false, limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_huge_declared_length_is_not_reserved() {
        // 4,096 mono frames whose STREAMINFO claims 2^27 (the 36-bit total sample count is the
        // low nibble of byte 21 and bytes 22 to 25).
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4096]] };
        let mut bytes = crate::encode(&audio, &crate::EncodeOptions { format: FileFormat::Flac, ..Default::default() }).unwrap();
        bytes[21] &= 0xF0;
        bytes[22..26].copy_from_slice(&(1u32 << 27).to_be_bytes());
        assert_eq!(probe(&bytes, FileFormat::Flac).unwrap().frames, 1 << 27, "the header claims 2^27 frames");
        PLANAR_CAPACITY.with(|c| c.set(usize::MAX));
        let (info, buf) = crate::decode(&bytes, Some("flac")).unwrap();
        assert_eq!((info.frames, buf.frames()), (4096, 4096));
        let capacity = PLANAR_CAPACITY.with(std::cell::Cell::get);
        assert!(capacity < 1 << 16, "the vectors grew with the audio, not the claim: {capacity}");
    }

    #[test]
    fn a_corrupt_middle_packet_cannot_shorten_the_import() {
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 3 * 4096]] };
        let mut bytes = crate::encode(&audio, &crate::EncodeOptions { format: FileFormat::Flac, ..Default::default() }).unwrap();
        let mut reader = open(&bytes).unwrap();
        let _ = reader.next_packet().unwrap();
        let packet = reader.next_packet().unwrap();
        let at = bytes.windows(packet.data.len()).position(|w| w == packet.data.as_ref()).unwrap();
        // Our fixed-block FLAC encoder emits an eight-byte header here. Subframe type 2 is reserved.
        bytes[at + 8] = 0x04;
        assert!(matches!(decode(&bytes, FileFormat::Flac, MAX_DECODE_SAMPLES), Err(AudioError::Malformed(_))), "demux gap must be refused");
        // Repair the packet CRC so the demuxer accepts it and the decoder sees the invalid subframe.
        let end = at + packet.data.len();
        let crc = bytes[at..end - 2].iter().fold(0u16, |mut crc, &byte| {
            crc ^= u16::from(byte) << 8;
            for _ in 0..8 {
                crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x8005 } else { crc << 1 };
            }
            crc
        });
        bytes[end - 2..end].copy_from_slice(&crc.to_be_bytes());
        assert!(matches!(decode(&bytes, FileFormat::Flac, MAX_DECODE_SAMPLES), Err(AudioError::Malformed(_))), "decoder error must be refused");
    }

    /// One MPEG-1 Layer III mono frame (128 kbit/s, 44.1 kHz, 417 bytes) of silence. With
    /// `empty_last_granule`, granule 0 claims the whole main data (all ones decode as zero
    /// quadruples) and granule 1 claims none, the shape that makes the decoder report
    /// "invalid main_data offset".
    fn mp3_frame(empty_last_granule: bool) -> Vec<u8> {
        let mut f = vec![0u8; 417];
        f[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0xC0]);
        if empty_last_granule {
            let mut bits = Vec::new();
            let mut put = |v: u32, n: u32| bits.extend((0..n).rev().map(|i| (v >> i) & 1 == 1));
            put(0, 9); // main_data_begin
            put(0, 5); // private bits
            put(0, 4); // scfsi
            for part2_3_length in [(417 - 4 - 17) * 8, 0] {
                put(part2_3_length, 12);
                put(0, 9); // big_values
                put(0, 8); // global_gain
                put(0, 4); // scalefac_compress
                put(0, 1); // window switching
                put(0, 15); // table_select
                put(0, 4); // region0_count
                put(0, 3); // region1_count
                put(0, 3); // preflag, scalefac_scale, count1table_select
            }
            for (i, chunk) in bits.chunks(8).enumerate() {
                f[4 + i] = chunk.iter().fold(0u8, |a, &b| (a << 1) | u8::from(b));
            }
            for b in &mut f[4 + 17..] {
                *b = 0xFF;
            }
        }
        f
    }

    fn mp3(frames: &[bool]) -> Vec<u8> {
        frames.iter().flat_map(|&bad| mp3_frame(bad)).collect()
    }

    #[test]
    fn an_empty_last_granule_in_the_last_frame_keeps_the_audio_before_it() {
        let (info, audio) =
            decode(&mp3(&[false, false, false, true]), FileFormat::Mp3, MAX_DECODE_SAMPLES).expect("the audio before the last frame is kept");
        assert_eq!(info.channels, 1);
        assert_eq!(audio.channels[0].len(), 3 * 1152);
    }

    #[test]
    fn the_same_frame_in_the_middle_is_still_refused() {
        let err = decode(&mp3(&[false, true, false, false]), FileFormat::Mp3, MAX_DECODE_SAMPLES).unwrap_err();
        assert!(matches!(&err, AudioError::Malformed(m) if m.contains("corrupt audio packet")), "{err:?}");
    }

    #[test]
    fn a_stream_whose_only_frame_fails_is_refused() {
        assert!(matches!(decode(&mp3(&[true]), FileFormat::Mp3, MAX_DECODE_SAMPLES), Err(AudioError::Malformed(_))));
    }
}
