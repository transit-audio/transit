//! The header's file line (ADR 0056 decision 2.9, ADR 0067 decision 4.2): `file name · format ·
//! length`, with `· disk` for a disk-backed source. The format is the file's own, read from its
//! header off the UI thread (`transit_audio_io::FormatProbes`, step 3a0): `44.1 kHz · 24 bit ·
//! stereo, played at 48 kHz`; `48 kHz · 24 bit · mono`; `Opus · 48 kHz · stereo`. While the read is
//! on its way, when it cannot answer and when the file is missing, only the stored record's
//! channels show (the length is always there); a recording not yet written shows the stored rate
//! and channels and `not saved yet`. A bit depth the header does not declare is left out, never
//! inferred.

use transit_audio_io::{AudioInfo, Codec};

/// What the editor knows of the file's own format.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Known<'a> {
    /// The read is on its way.
    Pending,
    /// The header's answer.
    Format(&'a AudioInfo),
    /// The file could not be read or its header is of no format read here.
    Unknown,
    /// The source's audio is missing from the session.
    Missing,
    /// A recording not yet written to disk (at the session rate by construction).
    Unsaved,
}

/// A rate in kHz with no trailing zeros: `44.1 kHz`, `48 kHz`, `22.05 kHz`.
pub fn rate_text(hz: u32) -> String {
    let whole = hz / 1000;
    let frac = hz % 1000;
    if frac == 0 {
        return format!("{whole} kHz");
    }
    let digits = format!("{frac:03}");
    format!("{whole}.{} kHz", digits.trim_end_matches('0'))
}

/// `mono`, `stereo`, else `N ch`.
pub fn channels_text(n: u16) -> String {
    match n {
        1 => "mono".into(),
        2 => "stereo".into(),
        n => format!("{n} ch"),
    }
}

/// A length in Min:Secs with milliseconds: `0:08.000`, `12:03.250`.
pub fn length_text(frames: u64, rate: u32) -> String {
    if rate == 0 {
        return "0:00.000".into();
    }
    let ms = (u128::from(frames) * 1000 + u128::from(rate) / 2) / u128::from(rate);
    let (m, rest) = (ms / 60_000, ms % 60_000);
    format!("{m}:{:02}.{:03}", rest / 1000, rest % 1000)
}

/// A lossy codec's name, shown in place of a bit depth.
pub fn codec_name(c: Codec) -> &'static str {
    match c {
        Codec::Opus => "Opus",
        Codec::Vorbis => "Vorbis",
        Codec::Mp1 => "MP1",
        Codec::Mp2 => "MP2",
        Codec::Mp3 => "MP3",
        Codec::Aac => "AAC",
        Codec::ALaw => "A-law",
        Codec::MuLaw => "µ-law",
        Codec::Adpcm => "ADPCM",
        Codec::Pcm => "PCM",
        Codec::Float => "float",
        Codec::Flac => "FLAC",
        Codec::Alac => "ALAC",
        Codec::Other => "other",
    }
}

/// The format part of the file line. `channels` and `stored_rate` are the stored source record's;
/// `session_rate` is the session's.
pub fn format_text(known: Known<'_>, channels: u16, stored_rate: u32, session_rate: u32) -> String {
    match known {
        Known::Pending | Known::Unknown | Known::Missing => channels_text(channels),
        Known::Unsaved => format!("{} · {} · not saved yet", rate_text(stored_rate), channels_text(channels)),
        Known::Format(info) => {
            let rate = rate_text(info.sample_rate);
            let ch = channels_text(info.channels);
            let mut s = if info.codec.is_lossy() {
                format!("{} · {rate} · {ch}", codec_name(info.codec))
            } else {
                match info.bits {
                    Some(b) => format!("{rate} · {b} bit · {ch}"),
                    None => format!("{rate} · {ch}"),
                }
            };
            if info.sample_rate != session_rate {
                s.push_str(&format!(", played at {}", rate_text(session_rate)));
            }
            s
        }
    }
}

/// The rest of the file line after the file name: the format, the length, `disk`.
pub fn rest_text(format: &str, length: &str, disk: bool) -> String {
    if disk { format!("{format} · {length} · disk") } else { format!("{format} · {length}") }
}
