//! Reading a take file for placement: decoded, played from disk, or kept and refused loudly (moved
//! unchanged from `recording.rs` by concern, for the file-size budget).
use super::*;

/// A take's audio: decoded, played from its file, or the source a kept recording already has
/// (with its frames).
pub(super) enum Got {
    Memory(AudioBuffer),
    Disk(Arc<SourceAudio>),
    Kept(transit_model::SourceId, usize),
}

impl Got {
    pub(super) fn frames(&self) -> usize {
        match self {
            Got::Memory(buf) => buf.frames(),
            Got::Disk(audio) => audio.frames(),
            Got::Kept(_, frames) => *frames,
        }
    }
}

/// The audio of the take at `path`: played from the file when it is long (over the setting or the
/// decode limit, ADR 0035), else decoded. `Err(Some(entry))` for a take that can be neither (the
/// entry the session keeps for it, said loudly), `Err(None)` for an empty or missing file (said).
pub(super) fn take_audio(e: &mut Engine, path: &Path) -> std::result::Result<Got, Option<Box<transit_model::UnplacedTake>>> {
    let rate = e.session().sample_rate.hz();
    if let Some((info, len)) = super::super::disk::probe(path).filter(|(info, _)| super::super::disk::streams(e.session(), info)) {
        match super::super::disk::open_disk_audio(path, len, rate) {
            Ok(audio) => return Ok(Got::Disk(audio)),
            Err(why) if super::super::disk::over_decode_limit(&info) => {
                let held = Held::Sized { frames: info.frames, channels: info.channels, rate: info.sample_rate };
                return Err(Some(Box::new(refuse_take(e, path, &held, Some(&why)))));
            }
            // Short enough to hold: it is decoded instead.
            Err(why) => log::info!("{why}; the take is held in memory"),
        }
    }
    let bytes = read_file(path).map_err(|err| {
        e.message(err.to_string());
        unreadable_take(path).map(Box::new)
    })?;
    match transit_audio_io::decode(&bytes, None) {
        Ok((_, buf)) => Ok(Got::Memory(buf)),
        Err(err @ transit_audio_io::AudioError::TooLarge(_)) => Err(Some(Box::new(refuse_take(e, path, &Held::Unsized(err.to_string()), None)))),
        Err(err) => {
            e.message(format!("{}: {err}", path.display()));
            Err((!bytes.is_empty())
                .then(|| Box::new(transit_model::UnplacedTake::new(path.display().to_string(), "could not be decoded".into(), None, false))))
        }
    }
}

/// Keep a reference when reading failed unless the file is known to be missing or empty.
/// An access refusal does not authorize even a metadata lookup; uncertainty keeps the reference.
pub(super) fn unreadable_take(path: &Path) -> Option<transit_model::UnplacedTake> {
    if crate::file_access::check_read(path).is_ok() {
        match std::fs::metadata(path) {
            Ok(m) if !m.is_file() || m.len() == 0 => return None,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
            _ => {}
        }
    }
    Some(transit_model::UnplacedTake::new(path.display().to_string(), "could not be read".into(), None, false))
}

/// What a refused take holds: its length and layout (read from the header), or only the decoder's words.
pub(super) enum Held {
    Sized { frames: u64, channels: u16, rate: u32 },
    Unsized(String),
}

/// A rate in kHz: 48000 as "48", 44100 as "44.1".
pub(super) fn khz(rate: u32) -> String {
    let k = f64::from(rate) / 1000.0;
    if rate.is_multiple_of(1000) { format!("{k:.0}") } else { format!("{k:.1}") }
}

pub(super) fn layout(channels: u16) -> String {
    match channels {
        1 => "mono".into(),
        2 => "stereo".into(),
        n => format!("{n}-channel"),
    }
}

/// Hours of `channels`-channel audio at `rate` that fit the decode limit.
pub(super) fn limit_hours(channels: u16, rate: u32) -> f64 {
    transit_audio_io::MAX_DECODE_SAMPLES as f64 / f64::from(channels.max(1)) / f64::from(rate.max(1)) / 3600.0
}

/// Say, loudly, that the take at `path` was not placed and where the file is; returns the entry the
/// session keeps for it. `why` is why it could not be played from disk either.
pub(super) fn refuse_take(e: &mut Engine, path: &Path, held: &Held, why: Option<&str>) -> transit_model::UnplacedTake {
    let shown = path.display();
    let (what, said) = match held {
        Held::Sized { frames, channels, rate } => {
            let hours = *frames as f64 / f64::from((*rate).max(1)) / 3600.0;
            let what = format!("{hours:.2} h of {} at {} kHz", layout(*channels), khz(*rate));
            let said = format!("{what} ({frames} frames); the limit is {:.2} h", limit_hours(*channels, *rate));
            (what, said)
        }
        Held::Unsized(why) => (why.clone(), format!("refused by the decoder ({why})")),
    };
    let prefix = format!("{shown}: ");
    let disk = why.map_or_else(String::new, |w| format!(", and it cannot be played from disk ({})", w.strip_prefix(prefix.as_str()).unwrap_or(w)));
    e.warn(format!(
        "The take {shown} was not placed: it is {said}, more than a session can hold in memory{disk}. The file is kept at {shown}; import it in pieces or open it in another editor."
    ));
    transit_model::UnplacedTake::new(shown.to_string(), what, None, true)
}
