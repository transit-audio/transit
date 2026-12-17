//! SoundCraft audio file I/O.
//!
//! Bytes in, bytes out (no filesystem access):
//!
//! * [`detect_format`] / [`probe`] / [`decode`] read WAV (PCM 8/16/24/32, float 32/64,
//!   `WAVE_FORMAT_EXTENSIBLE`, RF64/BW64, BWF `bext`) and AIFF/AIFF-C (big-endian, `sowt`,
//!   `fl32`/`fl64`) with native readers, and everything else (FLAC, MP3, Ogg Vorbis, AAC/ALAC in
//!   MP4, CAF, Matroska, ADPCM/A-law/µ-law WAV, ...) through `symphonia`.
//! * [`encode`] writes WAV/BWF (RF64 above 4 GiB), AIFF / AIFF-C `fl32`, and FLAC (built-in
//!   encoder), with optional TPDF dither, and Ogg Opus (RFC 7845, libopus from transit-opus, #238),
//!   transit's only lossy export. Ogg Opus also reads back through the same libopus decoder.
//! * [`wav_float_header`] heads a float WAV written while it grows (recording).
//! * [`take_origin`] is the private `tlpl` chunk a punch recording carries before its samples:
//!   where the recording was meant to start (ADR 0073), and its bounded reader.
//! * [`wav_cues`] / [`wav_tempo`] read a WAV's cue points with labels and its `acid` tempo.
//! * [`probe_format`] reads a file's own rate, exact declared bit depth and codec without decoding;
//!   [`FormatProbes`] does it off the calling thread and keeps each answer in memory per key.
//! * [`peaks`] builds multi-resolution min/max overviews for waveform drawing.
//! * [`FileEncoder`] writes the same formats block by block into any `Write + Seek`, so a file
//!   of any length never has to fit in memory.
//! * [`BlockReader`] reads a file's audio block by block (the browser's preview): native PCM
//!   straight from any `Read + Seek`, everything else through the same decoder as [`decode`].
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod aiff;
mod blocks;
mod buffer;
mod caf;
mod flac;
mod format_probe;
#[cfg(test)]
mod format_probe_tests;
mod metadata;
mod mp4;
mod ogg;
mod opus;
mod pcm;
pub mod peaks;
mod resample;
mod symph;
pub mod take_origin;
#[cfg(test)]
mod take_origin_tests;
mod wav;
mod wav_cues;

pub use blocks::{BlockReader, MAX_HELD_BYTES, ReadSeek};
pub use buffer::AudioBuffer;
pub use format_probe::{FormatProbes, FormatState, Opener, PROBE_PREFIX_BYTES, probe_format};
pub use metadata::probe_metadata;
pub use opus::{
    DEFAULT_OPUS_KBPS, DEFAULT_OPUS_MONO_KBPS, OPUS_BITRATES_KBPS, OPUS_MONO_BITRATES_KBPS, default_opus_kbps, opus_bitrates_kbps, opus_granules,
    opus_tags,
};
pub use pcm::MAX_DECODE_SAMPLES;
use std::io::{Seek, Write};
pub use wav_cues::{BadChunk, BadChunkReason, Cue, CueDiscard, CueDiscardReason, CueRead, MAX_CUE_LABEL_BYTES, MAX_CUE_POINTS, wav_cues, wav_tempo};

/// Errors from probing, decoding and encoding.
#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    /// The format, codec or option is valid but not supported.
    #[error("unsupported audio: {0}")]
    Unsupported(String),
    /// The input is corrupt or not what it claims to be.
    #[error("malformed audio: {0}")]
    Malformed(String),
    /// The input (or requested output) exceeds a size limit.
    #[error("audio too large: {0}")]
    TooLarge(String),
    /// Encoding failed (e.g. an empty buffer).
    #[error("audio encode failed: {0}")]
    Encode(String),
    /// Writing the output failed.
    #[error("audio write failed: {0}")]
    Io(#[from] std::io::Error),
}

/// Result alias for this crate.
pub type Result<T> = std::result::Result<T, AudioError>;

/// Container / codec family of an audio file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FileFormat {
    Wav,
    Aiff,
    Flac,
    Mp3,
    Ogg,
    /// Ogg Opus (RFC 7845).
    Opus,
    Aac,
    Alac,
    Caf,
    Other,
}

/// Stored sample representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SampleFormat {
    Int8,
    Int16,
    Int24,
    Int32,
    Float32,
    Float64,
    /// A lossy codec (MP3, AAC, Vorbis, ...): no fixed bit depth.
    Compressed,
}

/// The codec a file's audio is stored in: its identity, beside the container family of
/// [`FileFormat`] (a WAV may hold PCM, float or A-law).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Codec {
    /// Integer PCM, either byte order.
    Pcm,
    /// IEEE float PCM.
    Float,
    Flac,
    Alac,
    Opus,
    Vorbis,
    /// MPEG-1/2 audio layer I.
    Mp1,
    /// MPEG-1/2 audio layer II.
    Mp2,
    /// MPEG-1/2 audio layer III.
    Mp3,
    Aac,
    /// G.711 A-law.
    ALaw,
    /// G.711 µ-law.
    MuLaw,
    /// Any ADPCM variant.
    Adpcm,
    /// A codec this crate does not name.
    #[default]
    Other,
}

impl Codec {
    /// A lossy codec has no bit depth to show; its name is shown instead (ADR 0056 decision 2.9).
    pub fn is_lossy(self) -> bool {
        matches!(self, Self::Opus | Self::Vorbis | Self::Mp1 | Self::Mp2 | Self::Mp3 | Self::Aac | Self::ALaw | Self::MuLaw | Self::Adpcm)
    }
}

/// Broadcast Wave (`bext`) metadata.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BwfInfo {
    pub description: String,
    pub originator: String,
    pub originator_reference: String,
    /// `yyyy-mm-dd`.
    pub origination_date: String,
    /// `hh:mm:ss`.
    pub origination_time: String,
    /// Sample count since midnight of the first sample (the timestamp Pro Tools spots to).
    pub time_reference: u64,
}

/// What [`probe`] learns about a file without decoding all of it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AudioInfo {
    pub format: FileFormat,
    pub sample_format: SampleFormat,
    pub sample_rate: u32,
    pub channels: u16,
    pub frames: u64,
    pub bwf: Option<BwfInfo>,
    /// The codec the audio is stored in.
    #[serde(default)]
    pub codec: Codec,
    /// The bit depth the header declares, exactly (a 20-bit FLAC or AIFF is 20, a WAV's
    /// `WAVE_FORMAT_EXTENSIBLE` valid bits are its depth); `None` for a lossy codec or a header that
    /// declares none consistently. Never inferred from `sample_format`, whose integer variants
    /// bucket depths (ADR 0056 decision 2.9).
    #[serde(default)]
    pub bits: Option<u16>,
}

impl AudioInfo {
    /// Duration in seconds.
    pub fn duration_secs(&self) -> f64 {
        if self.sample_rate == 0 { 0.0 } else { self.frames as f64 / f64::from(self.sample_rate) }
    }
}

/// Bit depth for [`encode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BitDepth {
    Int16,
    Int24,
    Int32,
    Float32,
}

/// Options for [`encode`].
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EncodeOptions {
    /// `Wav`, `Aiff`, `Flac` or `Opus`; anything else is [`AudioError::Unsupported`].
    pub format: FileFormat,
    /// Ignored for Opus (a lossy codec has no bit depth).
    pub bit_depth: BitDepth,
    /// Add TPDF dither when quantizing to an integer depth (ignored for Opus).
    pub dither: bool,
    /// Write a BWF `bext` chunk (WAV only; ignored for other formats).
    pub bwf: Option<BwfInfo>,
    /// The Opus bitrate in kb/s (the VBR target; `None`: [`default_opus_kbps`], 160 stereo, 96 mono). Ignored for the
    /// lossless formats.
    #[serde(default)]
    pub bitrate_kbps: Option<u16>,
    /// The title tag (`TITLE` in the Opus OpusTags; ignored for the other formats).
    #[serde(default)]
    pub title: Option<String>,
}

impl Default for EncodeOptions {
    fn default() -> Self {
        Self { format: FileFormat::Wav, bit_depth: BitDepth::Int24, dither: false, bwf: None, bitrate_kbps: None, title: None }
    }
}

/// Size of an ID3v2 tag at the start of `b`, if there is one.
fn id3v2_len(b: &[u8]) -> Option<usize> {
    if b.get(..3)? != b"ID3" {
        return None;
    }
    let flags = *b.get(5)?;
    let size = b.get(6..10)?.iter().fold(0usize, |acc, &x| (acc << 7) | usize::from(x & 0x7F));
    Some(10 + size + if flags & 0x10 != 0 { 10 } else { 0 })
}

fn detect_by_magic(b: &[u8], depth: u32) -> Option<FileFormat> {
    let head = |n: usize| b.get(..n);
    if wav::is_wav(b) {
        return Some(FileFormat::Wav);
    }
    if aiff::is_aiff(b) {
        return Some(FileFormat::Aiff);
    }
    match head(4)? {
        b"fLaC" => return Some(FileFormat::Flac),
        b"OggS" if opus::is_opus(b) => return Some(FileFormat::Opus),
        b"OggS" => return Some(FileFormat::Ogg),
        b"caff" => return Some(FileFormat::Caf),
        [0x1A, 0x45, 0xDF, 0xA3] => return Some(FileFormat::Other),
        _ => {}
    }
    if b.get(4..8) == Some(b"ftyp") {
        // MP4 / M4A: the sample entry inside `stsd` names the codec.
        let found = b.windows(4).position(|w| w == b"stsd");
        let codec = found.and_then(|p| b.get(p.checked_add(16)?..p.checked_add(20)?));
        return Some(if codec == Some(b"alac") { FileFormat::Alac } else { FileFormat::Aac });
    }
    if let Some(len) = id3v2_len(b) {
        if depth == 0
            && let Some(f) = b.get(len..).and_then(|rest| detect_by_magic(rest, 1))
        {
            return Some(f);
        }
        return Some(FileFormat::Mp3);
    }
    let (b0, b1) = (*b.first()?, *b.get(1)?);
    if b0 == 0xFF && b1 & 0xE0 == 0xE0 {
        let layer = (b1 >> 1) & 0x3;
        if b1 & 0xF0 == 0xF0 && layer == 0 {
            return Some(FileFormat::Aac); // ADTS
        }
        if layer != 0 {
            return Some(FileFormat::Mp3);
        }
    }
    None
}

fn detect_by_ext(ext: &str) -> FileFormat {
    match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
        "wav" | "wave" | "bwf" | "rf64" => FileFormat::Wav,
        "aif" | "aiff" | "aifc" => FileFormat::Aiff,
        "flac" => FileFormat::Flac,
        "mp3" | "mp2" | "mp1" => FileFormat::Mp3,
        "ogg" | "oga" => FileFormat::Ogg,
        "opus" => FileFormat::Opus,
        "aac" | "m4a" | "m4b" | "mp4" | "adts" => FileFormat::Aac,
        "caf" => FileFormat::Caf,
        _ => FileFormat::Other,
    }
}

/// Identify a file by its magic bytes, falling back to the extension hint (`"wav"`, `".flac"`).
pub fn detect_format(bytes: &[u8], ext_hint: Option<&str>) -> FileFormat {
    detect_by_magic(bytes, 0).unwrap_or_else(|| ext_hint.map(detect_by_ext).unwrap_or(FileFormat::Other))
}

/// Read a file's format, sample rate, channel count, length and BWF metadata.
pub fn probe(bytes: &[u8], ext_hint: Option<&str>) -> Result<AudioInfo> {
    let format = detect_format(bytes, ext_hint);
    match format {
        FileFormat::Wav if wav::is_wav(bytes) => match wav::parse(bytes)? {
            wav::WavParse::Native(l) => Ok(l.info),
            wav::WavParse::Foreign { bwf } => {
                let mut info = symph::probe(bytes, format)?;
                info.bwf = bwf;
                Ok(info)
            }
        },
        FileFormat::Aiff if aiff::is_aiff(bytes) => match aiff::parse(bytes)? {
            aiff::AiffParse::Native(l) => Ok(l.info),
            aiff::AiffParse::Foreign => symph::probe(bytes, format),
        },
        FileFormat::Opus if opus::is_opus(bytes) => opus::probe(bytes),
        _ => symph::probe(bytes, format),
    }
}

/// What the first bytes `prefix` of a file of `file_len` bytes say about a WAV/RF64 file the native
/// reader decodes: its format and, from the header and the file size alone, its frame count (the
/// data chunk's size, capped by the bytes the file holds, as [`decode`] reads it). Lets a caller
/// refuse a file over [`MAX_DECODE_SAMPLES`] without reading it. Other files, and a header that
/// does not fit in `prefix`, are an error: the caller falls back to reading the file.
pub fn probe_sized(prefix: &[u8], file_len: u64) -> Result<AudioInfo> {
    if !wav::is_wav(prefix) {
        return Err(AudioError::Unsupported("only WAV files are sized from their header".into()));
    }
    match wav::parse_sized(prefix, usize::try_from(file_len).unwrap_or(usize::MAX))? {
        wav::WavParse::Native(l) => Ok(l.info),
        wav::WavParse::Foreign { .. } => Err(AudioError::Unsupported("this WAV codec is not sized from its header".into())),
    }
}

/// Decode a whole file to planar `f32`.
pub fn decode(bytes: &[u8], ext_hint: Option<&str>) -> Result<(AudioInfo, AudioBuffer)> {
    decode_limited(bytes, ext_hint, MAX_DECODE_SAMPLES)
}

/// [`decode`], holding at most `limit` samples (frames times channels, and never more than
/// [`MAX_DECODE_SAMPLES`]): a file that turns out longer, whatever its header said, is refused with
/// [`AudioError::TooLarge`] before more than that is held.
pub fn decode_limited(bytes: &[u8], ext_hint: Option<&str>, limit: u64) -> Result<(AudioInfo, AudioBuffer)> {
    // The native readers' frame counts are the data chunk's, capped by the bytes there: exact.
    let fits = |info: &AudioInfo| {
        let total = info.frames.saturating_mul(u64::from(info.channels));
        if total > limit { Err(AudioError::TooLarge(format!("{total} samples exceeds the {limit}-sample limit"))) } else { Ok(()) }
    };
    let format = detect_format(bytes, ext_hint);
    match format {
        FileFormat::Wav if wav::is_wav(bytes) => match wav::parse(bytes)? {
            wav::WavParse::Native(l) => {
                fits(&l.info)?;
                let buf = wav::decode(bytes, &l)?;
                let mut info = l.info;
                info.frames = buf.frames() as u64;
                Ok((info, buf))
            }
            wav::WavParse::Foreign { bwf } => {
                let (mut info, buf) = symph::decode(bytes, format, limit)?;
                info.bwf = bwf;
                Ok((info, buf))
            }
        },
        FileFormat::Aiff if aiff::is_aiff(bytes) => match aiff::parse(bytes)? {
            aiff::AiffParse::Native(l) => {
                fits(&l.info)?;
                let buf = aiff::decode(bytes, &l)?;
                let mut info = l.info;
                info.frames = buf.frames() as u64;
                Ok((info, buf))
            }
            aiff::AiffParse::Foreign => symph::decode(bytes, format, limit),
        },
        FileFormat::Opus if opus::is_opus(bytes) => opus::decode(bytes, limit),
        _ => symph::decode(bytes, format, limit),
    }
}

/// Encode `buf` as WAV/BWF, AIFF/AIFF-C, FLAC or Ogg Opus. 32-bit float files keep every finite
/// sample as it is, beyond full scale too; integer files (and the Opus encoder's input) clip at
/// full scale. A NaN sample is written as silence; so is an infinite one in a float file (an
/// integer file clips it to full scale).
pub fn encode(buf: &AudioBuffer, opts: &EncodeOptions) -> Result<Vec<u8>> {
    match opts.format {
        FileFormat::Wav => wav::encode(buf, opts.bit_depth, opts.dither, opts.bwf.as_ref(), false, None),
        FileFormat::Aiff => aiff::encode(buf, opts.bit_depth, opts.dither),
        FileFormat::Flac => flac::encode(buf, opts.bit_depth, opts.dither),
        FileFormat::Opus => opus::encode(buf, opts.bitrate_kbps, opts.title.as_deref()),
        other => Err(AudioError::Unsupported(format!("encoding {other:?} is not supported"))),
    }
}

/// Formats [`encode`] can write, as the extensions that name them.
pub const ENCODE_EXTENSIONS: &str = "wav, aif, aiff, flac, opus";

/// The format [`encode`] writes for a file extension or format name (`wav`, `aiff`, `flac`, `opus`, case-insensitive), or `None` when it cannot write it.
pub fn encode_format_for(name: &str) -> Option<FileFormat> {
    match name.trim_start_matches('.').to_ascii_lowercase().as_str() {
        "wav" | "wave" | "bwf" => Some(FileFormat::Wav),
        "aif" | "aiff" => Some(FileFormat::Aiff),
        "flac" => Some(FileFormat::Flac),
        "opus" => Some(FileFormat::Opus),
        _ => None,
    }
}

/// The extension a file [`encode`] writes in `format` is named with: `wav`, `aif`, `flac` or `opus`
/// (`wav` for a format it cannot write).
pub fn encode_extension(format: FileFormat) -> &'static str {
    match format {
        FileFormat::Aiff => "aif",
        FileFormat::Flac => "flac",
        FileFormat::Opus => "opus",
        _ => "wav",
    }
}

/// Encode a WAV file in the RF64 layout regardless of size (normally used only above 4 GiB).
pub fn encode_wav_rf64(buf: &AudioBuffer, opts: &EncodeOptions) -> Result<Vec<u8>> {
    wav::encode(buf, opts.bit_depth, opts.dither, opts.bwf.as_ref(), true, None)
}

/// Like [`encode`], with an explicit WAV speaker mask (`dwChannelMask`, e.g. 0x60F) for layouts
/// a channel count alone cannot identify (7.0 vs 6.1, 5.1.4 vs 7.1.2, Ambisonics = 0). AIFF and
/// FLAC have fixed channel orders and ignore it.
pub fn encode_with_channel_mask(buf: &AudioBuffer, opts: &EncodeOptions, mask: u32) -> Result<Vec<u8>> {
    match opts.format {
        FileFormat::Wav => wav::encode(buf, opts.bit_depth, opts.dither, opts.bwf.as_ref(), false, Some(mask)),
        _ => encode(buf, opts),
    }
}

/// Writes WAV/BWF (RF64 above 4 GiB), AIFF / AIFF-C `fl32`, FLAC or Ogg Opus block by block,
/// producing the same bytes [`encode_with_channel_mask`] would for the whole buffer.
pub struct FileEncoder<W: Write + Seek>(Writer<W>);

enum Writer<W: Write + Seek> {
    Wav(wav::Writer<W>),
    Aiff(aiff::Writer<W>),
    Flac(flac::Writer<W>),
    Opus(Box<opus::Writer<W>>),
}

impl<W: Write + Seek> FileEncoder<W> {
    /// Starts a file at the current position of `out`. `mask` overrides the WAV speaker mask
    /// derived from the channel count.
    pub fn new(out: W, opts: &EncodeOptions, channels: usize, sample_rate: u32, mask: Option<u32>) -> Result<Self> {
        let (depth, dither) = (opts.bit_depth, opts.dither);
        Ok(FileEncoder(match opts.format {
            FileFormat::Wav => Writer::Wav(wav::Writer::new(out, channels, sample_rate, depth, dither, opts.bwf.as_ref(), mask, false)?),
            FileFormat::Aiff => Writer::Aiff(aiff::Writer::new(out, channels, sample_rate, depth, dither)?),
            FileFormat::Flac => Writer::Flac(flac::Writer::new(out, channels, sample_rate, depth, dither)?),
            FileFormat::Opus => Writer::Opus(Box::new(opus::Writer::new(out, channels, sample_rate, opts.bitrate_kbps, opts.title.as_deref())?)),
            other => return Err(AudioError::Unsupported(format!("encoding {other:?} is not supported"))),
        }))
    }

    /// Fails, without writing anything, when `frames` more frames would not fit the format (an
    /// AIFF holds 4 GiB, a FLAC 2^36 frames).
    pub fn check_room(&self, frames: u64) -> Result<()> {
        match &self.0 {
            Writer::Wav(w) => w.check_room(frames),
            Writer::Aiff(w) => w.check_room(frames),
            Writer::Flac(w) => w.check_room(frames),
            Writer::Opus(w) => w.check_room(frames),
        }
        .map(drop)
    }

    /// Appends the first `frames` frames of `block`, one `Vec` per channel (missing samples are
    /// silence), unless they don't fit (see [`FileEncoder::check_room`]).
    pub fn write(&mut self, block: &[Vec<f32>], frames: usize) -> Result<()> {
        match &mut self.0 {
            Writer::Wav(w) => w.write(block, frames),
            Writer::Aiff(w) => w.write(block, frames),
            Writer::Flac(w) => w.write(block, frames),
            Writer::Opus(w) => w.write(block, frames),
        }
    }

    /// Completes the headers and hands back `out`, positioned at the end of the file.
    pub fn finish(self) -> Result<W> {
        match self.0 {
            Writer::Wav(w) => w.finish(),
            Writer::Aiff(w) => w.finish(),
            Writer::Flac(w) => w.finish(),
            Writer::Opus(w) => w.finish(),
        }
    }
}

/// The WAVE_FORMAT_EXTENSIBLE speaker mask of a WAV file, if it has one.
pub fn wav_channel_mask(bytes: &[u8]) -> Option<u32> {
    wav::read_channel_mask(bytes)
}

/// The header of a 32-bit float WAV holding `frames` frames (little-endian samples follow it). Its
/// length doesn't depend on `frames`, so a recorder can rewrite it in place as the file grows; it
/// switches to RF64 above 4 GiB.
pub fn wav_float_header(channels: usize, sample_rate: u32, frames: u64) -> Result<Vec<u8>> {
    if channels == 0 || sample_rate == 0 {
        return Err(AudioError::Encode("a WAV needs channels and a sample rate".into()));
    }
    wav::header(channels, sample_rate, (32, true), None, None, frames, false)
}
