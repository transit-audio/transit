//! Import, export, save/load, rendering helpers (bounce, consolidate, commit) and analysis.

use crate::{Engine, EngineError, Result};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use transit_audio_io::{AudioBuffer, EncodeOptions, FileFormat};
use transit_model::{BusId, ChannelFormat, Clip, ClipContent, Session, Source, SourceAudio, SourceId, TrackId, TrackKind};
use transit_time::{Range, Samples};

pub(crate) mod frozen_recording;
pub(crate) mod sampler_kit;

/// Largest import we accept (samples per channel × channels), ~4 GiB of f32.
pub(crate) const MAX_IMPORT_SAMPLES: usize = 1 << 30;

/// `buf` converted to `rate`, unless it would then hold more than `limit` samples: a file with a
/// tiny sample rate grows by orders of magnitude.
pub(crate) fn at_rate(mut buf: AudioBuffer, rate: u32, limit: usize) -> Option<AudioBuffer> {
    let from = buf.sample_rate.max(1);
    if buf.frames() as f64 * buf.num_channels() as f64 * f64::from(rate) / f64::from(from) > limit as f64 {
        return None;
    }
    if from != rate {
        buf.channels = transit_dsp::offline::resample(&buf.channels, from, rate);
        buf.sample_rate = rate;
    }
    Some(buf)
}

// ─── Checked file access ──────────────────────────────────────────────────────────────────────
//
// Every file a command names by path is read and written through the helpers below, so the
// automation roots (`crate::file_access`, `transit-cli mcp --automation-read-root` and
// `--automation-write-root`) are checked in one place. A test in `file_access` keeps the rest of
// the engine from calling `std::fs` itself. Audio is decoded into the session's pool the moment it
// enters it (import, open, sampler load), so playback and bounce read nothing from disk and
// need no check of their own; a disk-backed source (ADR 0035) is checked once, when it is opened
// (`io/disk.rs`), and then read by its own streamer.

/// The bytes of the file at `path`, which must be inside the automation read root when there is
/// one. Only a regular file qualifies: a device or a pipe named by a session or a command would
/// never end or never answer. Errors name the file.
pub fn read_file(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    let path = path.as_ref();
    #[cfg(test)]
    WHOLE_READS.with(|n| n.set(n.get() + 1));
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    let err = |err: std::io::Error| EngineError::Io(format!("{}: {err}", path.display()));
    if !std::fs::metadata(path).map_err(err)?.is_file() {
        return Err(EngineError::Io(format!("{}: not a regular file", path.display())));
    }
    std::fs::read(path).map_err(err)
}

/// The file at `path`, opened to be read in pieces, after [`read_file`]'s checks: inside the
/// automation read root when there is one, and a regular file.
pub fn open_file(path: impl AsRef<Path>) -> Result<std::fs::File> {
    let path = path.as_ref();
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    let err = |err: std::io::Error| EngineError::Io(format!("{}: {err}", path.display()));
    if !std::fs::metadata(path).map_err(err)?.is_file() {
        return Err(EngineError::Io(format!("{}: not a regular file", path.display())));
    }
    std::fs::File::open(path).map_err(err)
}

#[cfg(test)]
thread_local! {
    /// Whole-file reads on this thread ([`read_file`]): a test shows a file was refused from its
    /// header without its body being read.
    pub(crate) static WHOLE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// What the header of the audio file at `path` says, read without its body (at most 64 KiB, through
/// the checked file access). `None` for a file its header does not size (only WAV/RF64 is).
pub(crate) fn probe_header(path: &Path) -> Option<transit_audio_io::AudioInfo> {
    disk::probe(path).map(|(info, _)| info)
}

/// [`read_file`] in 1 MB pieces, calling `progress(read, total)` after each; when it returns
/// `false` the read stops with an error (a canceled import).
pub fn read_file_with_progress(path: impl AsRef<Path>, progress: &mut dyn FnMut(u64, u64) -> bool) -> Result<Vec<u8>> {
    use std::io::Read;
    let path = path.as_ref();
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    let err = |err: std::io::Error| EngineError::Io(format!("{}: {err}", path.display()));
    let meta = std::fs::metadata(path).map_err(err)?;
    if !meta.is_file() {
        return Err(EngineError::Io(format!("{}: not a regular file", path.display())));
    }
    let total = meta.len();
    let mut file = std::fs::File::open(path).map_err(err)?;
    let mut out = Vec::with_capacity(usize::try_from(total).unwrap_or(0).min(MAX_IMPORT_SAMPLES));
    let mut chunk = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut chunk).map_err(err)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n]);
        if !progress(out.len() as u64, total) {
            return Err(EngineError::Io(format!("{}: canceled", path.display())));
        }
    }
    Ok(out)
}

/// [`read_file`] as UTF-8 text.
pub fn read_text(path: impl AsRef<Path>) -> Result<String> {
    let path = path.as_ref();
    String::from_utf8(read_file(path)?).map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))
}

/// The file a path stored in the session file `session` refers to, or why it is not opened.
///
/// Every path a session names (audio sources) goes through here before it reaches the
/// file system. A relative path is taken from the session's folder, and only files on this
/// computer or on the network share the session itself is on are opened (`craft_docpath`).
/// What a folder entry is, its link not followed ([`list_dir`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    File,
    Folder,
    Other,
}

/// The entries of the folder `dir` (inside the automation read root when there is one), at most
/// `most` of them, each with its kind (links not followed), and whether the folder holds more.
pub(crate) fn list_dir(dir: &Path, most: usize) -> Result<(Vec<(PathBuf, EntryKind)>, bool)> {
    crate::file_access::check_read(dir).map_err(EngineError::Io)?;
    let err = |err: std::io::Error| EngineError::Io(format!("{}: {err}", dir.display()));
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(err)? {
        if out.len() >= most {
            return Ok((out, true));
        }
        let Ok(entry) = entry else { continue };
        if let Ok(t) = entry.file_type() {
            let kind = if t.is_file() {
                EntryKind::File
            } else if t.is_dir() {
                EntryKind::Folder
            } else {
                EntryKind::Other
            };
            out.push((entry.path(), kind));
        }
    }
    Ok((out, false))
}

/// The canonical form of `path` (inside the automation read root when there is one).
pub(crate) fn canonical(path: &Path) -> Result<PathBuf> {
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    std::fs::canonicalize(path).map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))
}

/// Paths the person picks in this session (imports) are not stored paths and skip this.
pub fn stored_path(stored: &str, session: &Path) -> std::result::Result<PathBuf, String> {
    let session = std::path::absolute(session).unwrap_or_else(|_| session.to_path_buf());
    let path = craft_docpath::resolve(stored, Some(&session)).map_err(|why| format!("not opened: {why}"))?;
    // A path that is still relative would be taken from the working directory, which the session
    // does not choose.
    if path.is_relative() {
        return Err("not opened: the path is not absolute".into());
    }
    Ok(path)
}

/// Create `dir` and its parents, inside the automation write root when there is one.
pub(crate) fn make_dir(dir: impl AsRef<Path>) -> Result<()> {
    let dir = dir.as_ref();
    crate::file_access::check_write(dir).map_err(EngineError::Io)?;
    std::fs::create_dir_all(dir).map_err(|err| EngineError::Io(format!("{}: {err}", dir.display())))
}

/// Write `bytes` to the file at `path`, inside the automation write root when there is one.
pub(crate) fn write_path(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> Result<()> {
    let path = path.as_ref();
    crate::file_access::check_write(path).map_err(EngineError::Io)?;
    std::fs::write(path, bytes).map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))
}

/// A relative `Audio Files/` path no other source in `s` already uses.
fn unique_audio_rel(s: &Session, stem: &str) -> String {
    let stem = sanitize_name(stem);
    let (plain, prefix) = (format!("Audio Files/{stem}.wav"), format!("Audio Files/{stem}-"));
    let used: std::collections::HashSet<u64> = s
        .sources
        .iter()
        .filter_map(|src| {
            if src.path == plain {
                return Some(1);
            }
            let n = src.path.strip_prefix(&prefix)?.strip_suffix(".wav")?;
            n.parse().ok().filter(|i: &u64| *i > 1 && i.to_string() == n)
        })
        .collect();
    match (1..).find(|i| !used.contains(i)) {
        Some(n) if n > 1 => format!("{prefix}{n}.wav"),
        _ => plain,
    }
}

/// Register decoded audio as a new source. Resamples to the session rate if needed.
pub fn add_source(s: &mut Session, name: &str, mut buf: AudioBuffer, path: Option<&str>, format: FileFormat) -> SourceId {
    to_rate(&mut buf, s.sample_rate.hz());
    add_source_audio(s, name, Arc::new(SourceAudio::new(buf)), path, format)
}

/// Resample `buf` to `rate` if it is at another (known) rate, as [`add_source`] does.
pub(crate) fn to_rate(buf: &mut AudioBuffer, rate: u32) {
    if buf.sample_rate != rate && buf.sample_rate > 0 {
        buf.channels = transit_dsp::offline::resample(&buf.channels, buf.sample_rate, rate);
        buf.sample_rate = rate;
    }
}

/// Register prepared audio at its admitted rate, with its peaks built.
pub fn add_source_audio(s: &mut Session, name: &str, audio: Arc<SourceAudio>, path: Option<&str>, format: FileFormat) -> SourceId {
    let buf = &audio.buffer;
    let id = SourceId(s.alloc());
    let stem = Path::new(name).file_stem().and_then(|x| x.to_str()).unwrap_or(name).to_string();
    let stored = match path {
        Some(p) => p.to_string(),
        None => unique_audio_rel(s, &stem),
    };
    s.sources.push(Source {
        id,
        name: stem.clone(),
        path: stored,
        channels: u16::try_from(buf.num_channels()).unwrap_or(u16::MAX),
        frames: buf.frames() as u64,
        sample_rate: buf.sample_rate,
        format,
        time_reference: 0,
        unsaved: true,
        disk: false,
    });
    s.pool.insert(id, audio);
    id
}

/// A BWF time stamp (samples at the file's rate) at the session's rate, as the audio is resampled.
fn stamp_at_rate(stamp: u64, file_rate: u32, session_rate: u32) -> u64 {
    if file_rate == 0 || file_rate == session_rate {
        return stamp;
    }
    let (from, to) = (u128::from(file_rate), u128::from(session_rate));
    u64::try_from((u128::from(stamp) * to + from / 2) / from).unwrap_or(u64::MAX)
}

/// An audio file decoded at the requested rate policy with its peaks built, ready to place:
/// the slow part of an import, done by [`prepare_audio_bytes`] on any thread.
pub struct PreparedAudio {
    /// The file name, `Kick 01.wav`.
    pub name: String,
    pub path: Option<String>,
    pub audio: Arc<SourceAudio>,
    pub format: FileFormat,
    /// The file's own rate, and its BWF time stamp at that rate.
    pub file_rate: u32,
    pub time_reference: Option<u64>,
}

impl PreparedAudio {
    pub fn frames(&self) -> usize {
        self.audio.frames()
    }
    pub fn channels(&self) -> usize {
        self.audio.buffer.num_channels()
    }
    pub fn rate(&self) -> u32 {
        self.audio.buffer.sample_rate
    }
}

/// The rate policy of the shared import preparation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportRate {
    /// Timeline audio retains its conversion policy.
    Session(u32),
    /// Sampler audio retains its decoded PCM and source-frame positions.
    Native,
}

/// Decode `bytes` with `policy`, building the waveform peaks: everything an import
/// does but touch the session. `progress(fraction)` (0 to 1 for this step) runs between stages
/// and after each resampled channel; when it returns `false` the work stops with an error.
pub fn prepare_audio_bytes(
    name: &str,
    bytes: &[u8],
    path: Option<&str>,
    policy: ImportRate,
    progress: &mut dyn FnMut(f32) -> bool,
) -> Result<PreparedAudio> {
    let ext = Path::new(name).extension().and_then(|x| x.to_str()).map(str::to_ascii_lowercase);
    let (info, buf) = transit_audio_io::decode(bytes, ext.as_deref()).map_err(|err| EngineError::Io(format!("{name}: {err}")))?;
    prepare_decoded(name, info, buf, path, policy, progress)
}

/// The rest of [`prepare_audio_bytes`] once the file is decoded: the rate policy and the peaks.
pub(crate) fn prepare_decoded(
    name: &str,
    info: transit_audio_io::AudioInfo,
    mut buf: AudioBuffer,
    path: Option<&str>,
    policy: ImportRate,
    progress: &mut dyn FnMut(f32) -> bool,
) -> Result<PreparedAudio> {
    let canceled = || EngineError::Io(format!("{name}: canceled"));
    let too_large = || crate::cmd::bad("file.import_audio", format!("{name}: file is too large to import"));
    if !progress(0.4) {
        return Err(canceled());
    }
    let from = buf.sample_rate.max(1);
    let rate = match policy {
        ImportRate::Session(rate) => rate,
        ImportRate::Native => from,
    };
    let n = buf.num_channels();
    // The same limit as `at_rate`: a file with a tiny sample rate grows by orders of magnitude.
    if buf.frames() as f64 * n as f64 * f64::from(rate) / f64::from(from) > MAX_IMPORT_SAMPLES as f64 {
        return Err(too_large());
    }
    if from != rate {
        // One channel at a time (as `at_rate` does), so the work can report and stop in between.
        let mut out = Vec::with_capacity(n);
        for (i, ch) in std::mem::take(&mut buf.channels).into_iter().enumerate() {
            out.extend(transit_dsp::offline::resample(&[ch], from, rate));
            if !progress(0.4 + 0.45 * (i + 1) as f32 / n as f32) {
                return Err(canceled());
            }
        }
        buf.channels = out;
        buf.sample_rate = rate;
    }
    if buf.frames() == 0 {
        return Err(crate::cmd::bad("file.import_audio", format!("{name}: no audio")));
    }
    let audio = Arc::new(SourceAudio::new(buf));
    if !progress(1.0) {
        return Err(canceled());
    }
    Ok(PreparedAudio {
        name: name.to_string(),
        path: path.map(str::to_string),
        audio,
        format: info.format,
        file_rate: info.sample_rate,
        time_reference: info.bwf.as_ref().map(|b| b.time_reference),
    })
}

/// Place prepared audio: a new source, and a clip at `at` on `target` (or on a new track of
/// matching width). `name` replaces the file name as the source, clip and new track name. Audio
/// prepared at another rate than the session's is resampled here.
pub fn place_prepared(e: &mut Engine, prepared: PreparedAudio, target: Option<TrackId>, at: Samples, name: Option<&str>) -> Result<Value> {
    let label = name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&prepared.name).to_string();
    let channels = prepared.channels();
    let s = e.session_mut();
    let src = add_prepared(s, prepared, &label);
    let frames = s.source(src).map_or(0, |x| i64::try_from(x.frames).unwrap_or(0));
    let stem = s.source(src).map(|x| x.name.clone()).unwrap_or_default();
    let track = match target {
        Some(t) => t,
        None => s.add_track(TrackKind::Audio, ChannelFormat::for_channels(channels), Some(if stem.is_empty() { "Audio" } else { &stem })),
    };
    let cid = s.new_clip_id();
    crate::edit::try_place_clip(s, track, Clip::audio(cid, stem, src, 0, at, frames))?;
    Ok(json!({"track": track, "clip": cid, "source": src, "frames": frames, "channels": channels}))
}

/// Prepared audio as a new source of `s` named `label`: held in the session's pool and marked
/// unsaved, so the next save writes it into the session's `Audio Files` (or copies it from its
/// `path`). Audio prepared at another rate than the session's is resampled here.
pub(crate) fn add_prepared(s: &mut Session, prepared: PreparedAudio, label: &str) -> SourceId {
    let PreparedAudio { name: _, path, audio, format, file_rate, time_reference } = prepared;
    let session_rate = s.sample_rate.hz();
    let src = if audio.buffer.sample_rate == session_rate {
        add_source_audio(s, label, audio, path.as_deref(), format)
    } else {
        let buf = Arc::try_unwrap(audio).map_or_else(|a| a.buffer.clone(), |mut a| std::mem::take(&mut a.buffer));
        add_source(s, label, buf, path.as_deref(), format)
    };
    if let (Some(stamp), Some(sx)) = (time_reference, s.sources.last_mut()) {
        sx.time_reference = stamp_at_rate(stamp, file_rate, session_rate);
    }
    src
}

/// Decode and place an audio file. With no target track, a new track of matching width is made.
/// The synchronous import: [`prepare_audio_bytes`], then [`place_prepared`].
pub fn import_audio_bytes(e: &mut Engine, name: &str, bytes: &[u8], path: Option<&str>, target: Option<TrackId>, at: Samples) -> Result<Value> {
    let prepared = prepare_audio_bytes(name, bytes, path, ImportRate::Session(e.session().sample_rate.hz()), &mut |_| true)?;
    place_prepared(e, prepared, target, at, None)
}

mod midi;
pub(crate) use midi::export_marker_notice;
pub use midi::{export_midi, import_midi_bytes};
mod dawproject;
pub use dawproject::{is_dawproject, open_dawproject, read_dawproject};
mod dawproject_export;
pub use dawproject_export::{DawprojectJob, DawprojectReport, dawproject_file, export_dawproject};

/// Dropped bytes as a Sampler zone's source (ADR 0041), one undo step.
pub use crate::cmd::sampler_patch::load_zone_bytes;

mod session_data;
pub(crate) use session_data::import_session_data;

mod paths;
pub use paths::{PathBounce, PathBounced, PathNormalize, PathStem, bounce_paths, is_routed, routed_paths};

pub mod offline_render;
mod print_job;
pub use offline_render::{Issue as PluginIssueKind, PluginIssue, issue_entry};
pub use print_job::{PRINT_COMMANDS, Print, PrintJob};

mod bounce;
pub use bounce::{Bounce, BounceOptions, Bounced, bounce_stems, bounce_stems_reporting, bounce_stems_with};
mod stems;
pub use stems::StemsJob;
mod consolidated;
pub use consolidated::{ConsolidatedBounce, ConsolidatedBounced, bounce_consolidated, consolidated_range};

/// The Sampler's kit preset files (#467), through the checked file access.
pub mod kit_presets;
/// Hosted plug-ins' user preset files (issue #68), through the checked file access.
pub mod presets;
pub(crate) use bounce::{bounce_layout, check_bounce_range};

/// Where a bounce is written: its part file.
enum Out {
    File(std::io::BufWriter<std::fs::File>),
}

impl Out {
    fn create(part: &Path) -> std::io::Result<Out> {
        Ok(Out::File(std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(part)?)))
    }

    /// Puts the finished file at `path` and returns its size: the part file is synced and renamed
    /// over it.
    fn complete(self, part: &Path, path: &Path) -> Result<u64> {
        match self {
            Out::File(out) => {
                let mut len = 0;
                let synced = out.into_inner().map_err(std::io::IntoInnerError::into_error).and_then(|f| {
                    f.sync_all()?;
                    len = f.metadata()?.len();
                    Ok(())
                });
                replace_with(part, path, synced).map(|()| len)
            }
        }
    }
}

impl std::io::Write for Out {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Out::File(f) => f.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Out::File(f) => f.flush(),
        }
    }
}

impl std::io::Seek for Out {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        match self {
            Out::File(f) => f.seek(pos),
        }
    }
}

/// The range a bounce or render renders when none is given: from the session start, which is the
/// pre-count zone's start when there is one (ADR 0052 decision 10), to the content end.
pub fn default_render_range(s: &Session) -> Range {
    Range::new(s.start(), s.content_end().max(1))
}

/// Limit a range used for rendering to the track's material (plus a second), so a huge
/// selection never renders hours of silence. It starts no earlier than the session start.
pub fn bounded_to_track(s: &Session, t: TrackId, r: Range) -> Range {
    let Some(tr) = s.track(t) else { return Range::point(r.start) };
    let end = tr.clips().iter().map(Clip::end).max().unwrap_or(0).saturating_add(s.sample_rate.samples(1.0));
    let start = r.start.max(s.start()).min(end);
    Range::new(start, r.end.min(end).max(start))
}

/// Transient positions (absolute) in a track's clips within `r`.
/// Refused for `cmd` when a streamed take in the scan cannot be read.
pub fn transients_in(s: &Session, cmd: &str, t: TrackId, r: Range, sens: f32) -> Result<Vec<Samples>> {
    let r = if r.is_empty() { Range::new(0, s.content_end()) } else { r };
    let r = bounded_to_track(s, t, r);
    let reads = DiskReads::refuse(s, cmd, Some(&[t]), r)?;
    let _offline = offline();
    let audio = transit_mix::render_clips(s, t, r);
    reads.verify(cmd)?;
    Ok(transit_dsp::offline::detect_transients(&audio, s.sample_rate.as_f64() as f32, sens).into_iter().map(|i| r.start + i as i64).collect())
}

/// Strip Silence: keep only the non-silent ranges of clips inside `r`.
pub fn strip_silence(s: &mut Session, t: TrackId, r: Range, thr: f32, min_len: Samples, pre: Samples, post: Samples) -> Result<usize> {
    let r = bounded_to_track(s, t, r);
    // A range edit, refused over a locked clip before anything renders (#819).
    if let Some(refused) = crate::locks::range_refusal(s, &[t], r, &std::collections::HashSet::new()) {
        return Err(refused);
    }
    let keep = non_silent(s, t, r, SilenceOptions { threshold: thr, min_len, pre, post })?;
    let mut cut_points = vec![r.start];
    for (a, b) in &keep {
        cut_points.push(*a);
        cut_points.push(*b);
    }
    cut_points.push(r.end);
    for p in &cut_points {
        crate::edit::separate_at(s, t, *p);
    }
    // Remove pieces that fall in the gaps.
    let mut gaps = Vec::new();
    let mut prev = r.start;
    for (a, b) in &keep {
        if *a > prev {
            gaps.push(Range::new(prev, *a));
        }
        prev = *b;
    }
    if prev < r.end {
        gaps.push(Range::new(prev, r.end));
    }
    if let Some(pl) = s.track_mut(t).and_then(|x| x.playlist_mut()) {
        pl.clips.retain(|c| !gaps.iter().any(|g| c.start >= g.start && c.end() <= g.end));
    }
    Ok(keep.len())
}

/// Most samples (over all channels) Strip Silence renders at once.
const STRIP_WINDOW_SAMPLES: usize = 1 << 24;

struct SilenceOptions {
    threshold: f32,
    min_len: Samples,
    pre: Samples,
    post: Samples,
}

/// The non-silent ranges of `t`'s clips in `r`. The audio is rendered a window at a time where
/// audio clips play, so all of `r` is scanned however long it is (one render stops at
/// `MAX_RENDER_SAMPLES`); at most a day of clips, Pro Tools' longest session.
fn non_silent(s: &Session, t: TrackId, r: Range, options: SilenceOptions) -> Result<Vec<(Samples, Samples)>> {
    let SilenceOptions { threshold: thr, min_len, pre, post } = options;
    let Some(tr) = s.track(t) else { return Ok(Vec::new()) };
    let mut clips: Vec<Range> = tr.clips().iter().filter(|c| c.is_audio() && !c.muted).filter_map(|c| c.range().intersect(&r)).collect();
    clips.sort_by_key(|x| x.start);
    let mut spans: Vec<Range> = Vec::new();
    for x in clips {
        match spans.last_mut() {
            Some(last) if x.start <= last.end => last.end = last.end.max(x.end),
            _ => spans.push(x),
        }
    }
    if spans.iter().map(Range::len).fold(0, i64::saturating_add) > s.sample_rate.samples(86_400.0) {
        return Err(EngineError::BadParams("edit.strip_silence".into(), format!("`{}` has more than a day of clips to scan", tr.name)));
    }
    let reads = DiskReads::refuse(s, "edit.strip_silence", Some(&[t]), r)?;
    let window = i64::try_from(STRIP_WINDOW_SAMPLES / tr.channels().max(1)).unwrap_or(i64::MAX);
    let len = |n: Samples| u64::try_from(n).unwrap_or(0);
    let mut scan = transit_dsp::offline::SilenceScan::new(thr, len(min_len));
    let mut at = r.start;
    for x in spans {
        scan.skip(len(x.start - at));
        at = x.start;
        while at < x.end {
            let end = at.saturating_add(window).min(x.end);
            let _offline = offline();
            scan.push(&transit_mix::render_clips(s, t, Range::new(at, end)));
            at = end;
        }
    }
    scan.skip(len(r.end - at));
    reads.verify("edit.strip_silence")?;
    Ok(scan.finish(len(pre), len(post)).into_iter().map(|(a, b)| (r.start.saturating_add_unsigned(a), r.start.saturating_add_unsigned(b))).collect())
}

/// Consolidate `r` on a track into one new clip backed by a rendered source. The clip covers the
/// whole range, silence included; a range too long to render is refused rather than shortened.
pub fn consolidate(e: &mut Engine, cmd: &str, t: TrackId, r: Range) -> Result<bool> {
    let s = e.session();
    let Some(tr) = s.track(t).filter(|tr| tr.kind.has_playlist() && !tr.kind.is_midi()) else { return Ok(false) };
    let start = r.start.max(0);
    let len = r.end.saturating_sub(start);
    if len <= 0 {
        return Ok(false);
    }
    let max = transit_mix::MAX_RENDER_SAMPLES / tr.channels().max(1);
    if usize::try_from(len).map_or(true, |n| n > max) {
        let secs = max as f64 / s.sample_rate.as_f64();
        return Err(crate::cmd::bad(cmd, format!("selection is too long to consolidate on `{}` (at most {secs:.0} s)", tr.name)));
    }
    let r = Range::new(start, start + len);
    if let Some(why) = crate::edit::locked_destination(s, [(t, r)]) {
        return Err(why.into());
    }
    let reads = DiskReads::refuse(s, cmd, Some(&[t]), r)?;
    let _offline = offline();
    let audio = transit_mix::render_clips(s, t, r);
    reads.verify(cmd)?;
    if audio.iter().any(|ch| ch.len() as i64 != len) {
        return Err(EngineError::Internal(cmd.to_string(), "consolidate rendered the wrong length".into()));
    }
    let name = format!("{}_consolidated", tr.name);
    let buf = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: audio };
    let s = e.session_mut();
    let src = add_source(s, &name, buf, None, FileFormat::Wav);
    crate::edit::clear_range(s, t, r, false);
    let cid = s.new_clip_id();
    crate::edit::try_place_clip(s, t, Clip::audio(cid, name, src, 0, r.start, r.len()))?;
    Ok(true)
}

/// The most frames of `channels`-channel audio one offline render holds.
pub fn render_limit(channels: usize) -> usize {
    transit_mix::MAX_RENDER_SAMPLES / channels.max(1)
}

#[cfg(test)]
thread_local! {
    /// Offline renders (track prints, generated audio, process in place) started on this thread: tests check that a
    /// refusal comes before any render (#819).
    pub(crate) static PRINTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Refuses `len` frames of `name` past `max`, where a render would cut the audio short.
/// Offline mode for hosted plugins while the guard lives: every plugin made for an offline render
/// samples its parameter curves at creation (see `transit_vst3_host::offline_scope`).
pub(crate) fn offline() -> transit_vst3_host::OfflineScope {
    transit_vst3_host::offline_scope()
}

pub fn refuse_longer(s: &Session, cmd: &str, name: &str, verb: &str, len: Samples, max: usize) -> Result<()> {
    if len <= Samples::try_from(max).unwrap_or(Samples::MAX) {
        return Ok(());
    }
    let secs = max as f64 / s.sample_rate.as_f64();
    Err(crate::cmd::bad(cmd, format!("`{name}` is too long to {verb} (at most {secs:.0} s)")))
}

/// Render clip gain into a new source and reset the clip's gain.
pub fn render_clip_gain(e: &mut Engine, cmd: &str, id: transit_model::ClipId) -> Result<bool> {
    let s = e.session();
    let Some((t, c)) = s.find_clip(id).map(|(t, c)| (t, c.clone())) else { return Ok(false) };
    if !c.is_audio() {
        return Ok(false);
    }
    refuse_longer(s, cmd, &c.name, "render", c.length, render_limit(s.track(t).map_or(1, |x| x.channels())))?;
    let mut c2 = c.clone();
    c2.fade_in = Default::default();
    c2.fade_out = Default::default();
    let mut tmp = s.clone();
    if let Some(pl) = tmp.track_mut(t).and_then(|x| x.playlist_mut()) {
        pl.clips = vec![c2];
    }
    let reads = DiskReads::refuse(&tmp, cmd, Some(&[t]), c.range())?;
    let _offline = offline();
    let audio = transit_mix::render_clips(&tmp, t, c.range());
    reads.verify(cmd)?;
    let buf = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: audio };
    let s = e.session_mut();
    let src = add_source(s, &format!("{}_gain", c.name), buf, None, FileFormat::Wav);
    if let Some(cl) = s.find_clip_mut(id) {
        cl.content = ClipContent::Audio { source: src, offset: 0, anchor: 0 };
        // The rendered file holds every cycle (ADR 0019).
        cl.looping = None;
        cl.gain_db = 0.0;
        cl.gain_env.clear();
        // The new source is the clip as it already sounds, stretch included.
        // Keeping the old ratio would play that audio through the stretch again.
        cl.stretch = 1.0;
    }
    Ok(true)
}

/// Bounce a track to a new audio track, muting and deactivating its source.
pub fn commit_track(e: &mut Engine, t: TrackId) -> Result<Option<TrackId>> {
    bounce_track(e, t, None, BounceSource::MuteDeactivate)
}

/// What happens to the source after a successful bounce. Its playlists are always preserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BounceSource {
    Leave,
    /// Mutes the source only: it stays active, so its plug-ins keep running.
    Mute,
    /// Mutes and deactivates the source, which stops its plug-ins and instrument too.
    MuteDeactivate,
    Hide,
}

/// ADR 0068 decision 5.5: a source option that deactivates the source (`mute_deactivate`, `hide`)
/// stops its instrument and would silence the tracks that take its outputs without a word, so it is
/// refused for such a source, naming them, before anything renders. `mute` and `leave` stay allowed.
pub(crate) fn refuse_deactivating(s: &Session, cmd: &str, tracks: &[TrackId], source: BounceSource) -> Result<()> {
    if !matches!(source, BounceSource::MuteDeactivate | BounceSource::Hide) {
        return Ok(());
    }
    match tracks.iter().find_map(|t| transit_model::audio_from::deactivate_refusal(s, *t)) {
        Some(why) => Err(crate::cmd::bad(cmd, why)),
        None => Ok(()),
    }
}

/// The refusal for a source that is inactive: it would print silence without a word.
pub fn inactive_source_refusal(name: &str) -> String {
    format!("{name} is inactive: Track > Make Active first")
}

/// The notice a Bounce in Place returns when its source choice silences content before bar 1 (the
/// reply's `notice`), computed before anything prints so a dialog can say it before the user
/// confirms. `tracks` are the source tracks; `whole_track` is the track form (`track.bounce`),
/// otherwise the clip form (`clip.bounce`), whose notice also covers unselected clips on the
/// track (#713). `None` for Leave and for sources with nothing audible before bar 1. The commands'
/// own decision is `cmd::clip_bounce::has_unmuted_zone` on each source track; this reads the same.
pub fn zone_silenced_notice(s: &Session, tracks: &[TrackId], source: BounceSource, whole_track: bool) -> Option<&'static str> {
    let silenced =
        !matches!(source, BounceSource::Leave) && tracks.iter().any(|t| s.track(*t).is_some_and(crate::cmd::clip_bounce::has_unmuted_zone));
    match (silenced, whole_track) {
        (false, _) => None,
        (true, true) => Some(crate::cmd::clip_bounce::ZONE_LEFT_OUT_NOTICE),
        (true, false) => Some(crate::cmd::clip_bounce::ZONE_SILENCED_NOTICE),
    }
}

/// The refusal for a print whose span (tail included) ends at or before bar 1: an audio clip
/// cannot start before bar 1 yet (ADR 0052 decision 11), so nothing of it would sound.
pub(crate) fn zone_print_refusal(name: &str) -> String {
    format!("{name}: these clips end before bar 1, and a print starts at bar 1 for now")
}

/// Print through inserts, before the fader. Command callers validate every destination before
/// rendering the first source; direct callers get the same validation here.
pub fn bounce_track(e: &mut Engine, t: TrackId, destination: Option<TrackId>, source: BounceSource) -> Result<Option<TrackId>> {
    bounce_track_range(e, t, destination, source, None, &mut Vec::new())
}

/// `bounce_track` of `span` only (`None`: the whole track plus a two-second tail, from bar 1). The
/// printed clip sits at the span's start, or at bar 1 when the span starts before it; material of
/// the destination outside the span stays. What the print's plug-ins reported is added to
/// `issues` (ADR 0018 E.4).
pub fn bounce_track_range(
    e: &mut Engine,
    t: TrackId,
    destination: Option<TrackId>,
    source: BounceSource,
    span: Option<Range>,
    issues: &mut Vec<String>,
) -> Result<Option<TrackId>> {
    validate_bounce_destination(e.session(), &[t], destination)?;
    refuse_deactivating(e.session(), "track.bounce", &[t], source)?;
    let s = e.session();
    let Some(tr) = s.track(t) else { return Ok(None) };
    if !tr.kind.is_audio_path() || tr.kind == TrackKind::Master {
        return Ok(None);
    }
    if tr.inactive {
        return Err(crate::cmd::bad("track.bounce", inactive_source_refusal(&tr.name)));
    }
    let range = match span {
        Some(r) => r,
        None => {
            let end = tr.clips().iter().map(Clip::end).max().unwrap_or(0);
            if end <= 0 {
                return Ok(None);
            }
            Range::new(0, end.saturating_add(s.sample_rate.samples(crate::cmd::clip_bounce::BOUNCE_TAIL_SECONDS)))
        }
    };
    if range.is_empty() {
        return Ok(None);
    }
    if range.end <= 0 {
        return Err(crate::cmd::bad("track.bounce", zone_print_refusal(&tr.name)));
    }
    // The track renders through a main mix of at least two channels.
    refuse_longer(s, "track.commit", &tr.name, "commit", range.len(), render_limit(tr.channels().max(2)))?;
    // A locked clip on the destination refuses the print before anything renders (#819).
    if let Some(d) = destination
        && let Some(why) = crate::edit::locked_destination(s, [(d, Range::new(range.start.max(0), range.end))])
    {
        return Err(why.into());
    }
    let reads = DiskReads::refuse(s, "track.bounce", Some(&[t]), range)?;
    // Through the plug-in main thread (ADR 0018 E), on this command's thread.
    let Print { audio, issues: reported, .. } = offline_render::print_track(s, "track.bounce", t, range, "Bounce")?;
    reads.verify("track.bounce")?;
    offline_render::add_entries(s, &reported, issues);
    let name = format!("{} bounce", tr.name);
    let fmt = ChannelFormat::for_channels(audio.len().clamp(1, 2));
    let (mixer, folder) = (tr.mixer.clone(), tr.folder);
    let buf = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: audio };
    let s = e.session_mut();
    let src = add_source(s, &name, buf, None, FileFormat::Wav);
    let nt = destination.unwrap_or_else(|| s.add_track(TrackKind::Audio, fmt, Some(&name)));
    if destination.is_none()
        && let (Some(idx), Some(new_idx)) = (s.track_index(t), s.track_index(nt))
    {
        let tr = s.tracks.remove(new_idx);
        s.tracks.insert((idx + 1).min(s.tracks.len()), tr);
    }
    let cid = s.new_clip_id();
    if destination.is_none()
        && let Some(ntr) = s.track_mut(nt)
    {
        // It stays in the source's group or rack: the print leaves out the Mutes of the folders
        // around the source, which reach the new track as a member of the same folders, and their
        // Solo too (ADR 0058 decision 6, #818). The output below stays the source's, so the folder's
        // own processing applies once to a member routed through it and never to one routed around it.
        ntr.folder = folder;
        ntr.mixer.volume_db = mixer.volume_db;
        // The print is at unity, without the source's VCA: its level and Mute apply here, as the
        // fader's level does.
        ntr.mixer.vca = mixer.vca;
        ntr.mixer.output = mixer.output.clone();
        ntr.mixer.sends = mixer.sends.clone();
    }
    // An audio clip starts at bar 1 at the earliest until #442 decides where a print of pre-count
    // zone content lands (ADR 0052 decisions 10 and 11): a span that starts in the zone is rendered
    // whole, so what sounds from bar 1 on (a zone note's tail included) is exactly what the source
    // played, and the printed clip starts at bar 1 with the zone's audio hidden before its left
    // edge in the file. A span at or after bar 1 is placed at its start, as before.
    let (offset, at) = if range.start < 0 { (range.start.saturating_neg(), 0) } else { (0, range.start) };
    // The same overwrite operation as edit.paste in Slip mode: retain the material outside
    // the printed range. A bounce stays on the timeline regardless of the current edit mode.
    crate::edit::try_place_clip(s, nt, Clip::audio(cid, name, src, offset, at, range.end.saturating_sub(at)))?;
    if let Some(old) = s.track_mut(t) {
        match source {
            BounceSource::Leave => {}
            BounceSource::Mute => old.mixer.mute = true,
            BounceSource::MuteDeactivate => {
                old.mixer.mute = true;
                // Unlike mute or insert bypass alone, inactive stops the instrument too.
                old.inactive = true;
            }
            BounceSource::Hide => {
                old.inactive = true;
                old.hidden = true;
            }
        }
    }
    Ok(Some(nt))
}

/// Refuse unusable destinations before an offline render can allocate audio or add a source.
pub(crate) fn validate_bounce_destination(s: &Session, sources: &[TrackId], destination: Option<TrackId>) -> Result<()> {
    let Some(id) = destination else { return Ok(()) };
    let bad = |why| crate::cmd::bad("track.bounce", why);
    if sources.contains(&id) {
        return Err(bad("destination cannot be a source track"));
    }
    let tr = s.track(id).ok_or_else(|| bad("destination track does not exist"))?;
    if tr.kind != TrackKind::Audio {
        return Err(bad("destination must be an audio track"));
    }
    if tr.freeze.is_some() {
        return Err(bad("destination is frozen; unfreeze it first"));
    }
    if tr.hidden {
        return Err(bad("destination is hidden; show it first"));
    }
    if tr.playlist().is_none() {
        return Err(bad("destination has no active playlist"));
    }
    Ok(())
}

pub fn export_clips(e: &Engine, ids: &[transit_model::ClipId], dir: &str, opts: &EncodeOptions) -> Result<usize> {
    const CMD: &str = "file.export_clips";
    let s = e.session();
    // Every clip is checked before the first file is written.
    for id in ids {
        if let Some((t, c)) = s.find_clip(*id) {
            DiskReads::refuse(s, CMD, Some(&[t]), c.range())?;
        }
    }
    make_dir(dir)?;
    let ext = transit_audio_io::encode_extension(opts.format);
    let mut n = 0;
    for id in ids {
        let Some((t, c)) = s.find_clip(*id) else { continue };
        let reads = DiskReads::refuse(s, CMD, Some(&[t]), c.range())?;
        let _offline = offline();
        let audio = transit_mix::render_clips(s, t, c.range());
        reads.verify(CMD)?;
        let buf = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: audio };
        let opts = EncodeOptions { title: Some(c.name.clone()), ..opts.clone() };
        let bytes = transit_audio_io::encode(&buf, &opts).map_err(|err| EngineError::Io(err.to_string()))?;
        let stem = sanitize_name(&c.name);
        let mut path = Path::new(dir).join(format!("{stem}.{ext}"));
        let mut k = 2u32;
        while path.exists() {
            path = Path::new(dir).join(format!("{stem}-{k}.{ext}"));
            k = k.saturating_add(1);
            if k > 10_000 {
                return Err(EngineError::Io(format!("{dir}: too many files named {stem}")));
            }
        }
        write_path(&path, bytes)?;
        n += 1;
    }
    Ok(n)
}

pub fn sanitize_name(n: &str) -> String {
    let s: String = n.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ' | '.') { c } else { '_' }).collect();
    let s = s.trim().trim_start_matches('.').to_string();
    if s.is_empty() { "untitled".into() } else { s.chars().take(FILE_STEM_CHARS).collect() }
}

/// The most characters [`sanitize_name`] keeps: a name no longer than this keeps its ending in its
/// file name (it maps one character to one).
pub(crate) const FILE_STEM_CHARS: usize = 100;

mod session;
pub use session::{
    BUNDLE_EXTENSION, give_identity, new_session_id, open_session, open_session_bytes, replace_file, replaces, save_copy, save_session,
    save_session_as, save_session_copy, session_bundle, session_file, session_open_line, template_session, unknown_param_lines, write_file,
};
pub(crate) use session::{DecodedFiles, decode_file_streamed, file_key, open_session_reason, open_session_retained, same_session_file};
use session::{replace_with, write_synced};

pub(crate) mod disk;
pub(crate) mod split_files;
pub use disk::{add_disk_source, copy_path};
mod disk_reads;
pub use disk_reads::{DiskReads, unreadable_line};
mod followed_pass;
mod recording;
pub use followed_pass::{END_NOT_WRITTEN, FollowedPass, PLACED_AS_FAR_AS_SEEN, Reached, hold_before};
pub(crate) use followed_pass::{REACHED, is_left_out_copy, say_placed_as_far_as_seen};
mod refused_start;
pub use refused_start::{KeptFacts, describe_kept, kept_position, list_apart, list_kept, list_refused_start, refused_start_reason};
pub(crate) use refused_start::{describe_recovered, list_left_beside, list_left_earlier, list_left_refused, recovered_facts, start_refused};
mod save_media;
pub use recording::{
    KeptPass, MidiOutcome, MidiPass, PassPlaced, Recording, Take, UNREADABLE_KEPT, add_recording, add_recording_take, audio_end, frozen_refusal,
    inconsistent_listing, input_refusal, live_span, pass_end, place_parts, place_pass, place_pass_as, place_recording, place_recording_take,
    plan_takes, plan_takes_with, takes_end,
};
pub(crate) use recording::{KeptSource, keep_pass, place_kept_core, place_recovered_pass, unreadable_kept};

#[cfg(test)]
mod one_sample_tests;

#[cfg(test)]
mod stretch_note_tests;

#[cfg(test)]
mod rate_tests {
    use super::*;

    #[test]
    fn a_tiny_sample_rate_is_refused_before_it_is_converted() {
        let buf = |rate| AudioBuffer { sample_rate: rate, channels: vec![vec![0.5; 100]; 2] };
        assert!(at_rate(buf(1), 48_000, 1_000_000).is_none());
        let ok = at_rate(buf(8_000), 48_000, 1_000_000).unwrap();
        assert_eq!((ok.sample_rate, ok.frames()), (48_000, 600));
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;

    #[test]
    fn a_midi_track_name_is_cut_to_a_length_that_can_be_drawn() {
        let note = transit_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 };
        let sequence = transit_midi::Sequence { notes: vec![note].into(), ..Default::default() };
        let smf = transit_midi::Smf { tracks: vec![transit_midi::SmfTrack { name: "n".repeat(1_000_000), sequence }], ..Default::default() };
        let mut e = Engine::default();
        let ids = import_midi_bytes(&mut e, &transit_midi::write_smf(&smf).unwrap(), 0, false).unwrap();
        let track = e.session().track(ids[0]).unwrap();
        assert_eq!((track.name.len(), track.clips()[0].name.len()), (transit_model::MAX_NAME_CHARS, transit_model::MAX_NAME_CHARS));
    }

    #[test]
    fn midi_longer_than_a_day_is_refused() {
        let held = transit_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: (1 << 28) - 1 };
        let sequence = transit_midi::Sequence { notes: vec![held].into(), ..Default::default() };
        let smf = transit_midi::Smf { tracks: vec![transit_midi::SmfTrack { name: String::new(), sequence }], ..Default::default() };
        let err = import_midi_bytes(&mut Engine::default(), &transit_midi::write_smf(&smf).unwrap(), 0, false).unwrap_err();
        assert!(err.to_string().contains("longer than 24 hours"), "{err}");
    }

    #[test]
    fn midi_with_more_meter_changes_than_scores_have_is_refused() {
        let note = transit_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 };
        let sequence = transit_midi::Sequence { notes: vec![note].into(), ..Default::default() };
        let meters = (0..=midi::MAX_MIDI_METERS as i64).map(|bar| (bar * 3840, 4, 4)).collect();
        let smf = transit_midi::Smf { tracks: vec![transit_midi::SmfTrack { name: String::new(), sequence }], meters, ..Default::default() };
        let err = import_midi_bytes(&mut Engine::default(), &transit_midi::write_smf(&smf).unwrap(), 0, true).unwrap_err();
        assert!(err.to_string().contains("meter changes"), "{err}");
        assert!(matches!(&err, EngineError::BadParams(command, _) if command == "file.import_midi"));
    }

    #[test]
    fn new_sources_take_the_first_free_file_name() {
        let mut s = Session::default();
        let buf = || AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 4]] };
        add_source(&mut s, "k", buf(), Some("Audio Files/k-02.wav"), FileFormat::Wav);
        let mut path = || {
            let id = add_source(&mut s, "k", buf(), None, FileFormat::Wav);
            s.source(id).map(|x| x.path.clone()).unwrap_or_default()
        };
        assert_eq!([path(), path(), path()], ["Audio Files/k.wav", "Audio Files/k-2.wav", "Audio Files/k-3.wav"]);
    }
}

#[cfg(all(test, unix))]
mod pipe_tests {
    use super::*;

    #[test]
    fn a_pipe_named_as_media_is_refused_not_waited_on() {
        let dir = transit_test_support::TestDir::new("pipe");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("pipe.wav");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        let mut s = Session::default();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 10]] };
        add_source(&mut s, "pipe", audio, Some(&fifo.to_string_lossy()), FileFormat::Wav);
        let path = dir.join("Song.transit").to_string_lossy().into_owned();
        std::fs::write(&path, s.to_json().unwrap()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let pipe = fifo.to_string_lossy().into_owned();
        std::thread::spawn(move || {
            let mut e = Engine::default();
            let imported = e.execute("file.import_audio", &json!({"path": pipe})).is_ok();
            let _ = tx.send((imported, open_session(&mut e, &path).map_err(|err| err.to_string())));
        });
        let (imported, opened) = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(!imported);
        assert_eq!(opened.unwrap(), [fifo.display().to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod stem_tests {
    #[test]
    fn stems_one_file_per_track() {
        let mut e = crate::demo::demo_engine();
        let dir = transit_test_support::TestDir::new("stems");
        let r = e
            .execute("file.bounce_stems", &serde_json::json!({"dir": dir.to_string_lossy(), "start": {"seconds": 10.0}, "end": {"seconds": 11.0}}))
            .unwrap();
        let n = r["files"].as_array().map_or(0, Vec::len);
        assert_eq!(n, 7, "{r}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod strip_tests {
    use super::*;

    /// A stereo track with `length`-long clips at `starts`, each playing a second of steady tone.
    fn tones(starts: &[Samples], length: Samples) -> (Engine, TrackId) {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"format": "stereo"})).unwrap();
        let t = e.session().tracks[0].id;
        let s = e.session_mut();
        let tone = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]; 2] };
        let src = add_source(s, "tone", tone, None, FileFormat::Wav);
        for at in starts {
            let id = s.new_clip_id();
            assert!(crate::edit::place_clip(s, t, Clip::audio(id, "tone", src, 0, *at, length)));
        }
        (e, t)
    }

    #[test]
    fn clips_past_what_one_render_holds_are_kept() {
        // 100 minutes in: a stereo render stops at 2^28 frames, about 93 minutes.
        let far = 48_000 * 6000;
        let (mut e, t) = tones(&[0, far], 48_000);
        let r = e.execute("edit.strip_silence", &json!({"track": t.0, "start": 0, "end": far + 96_000})).unwrap();
        assert_eq!(r["clips"], 2);
        assert!(e.session().track(t).unwrap().clips().iter().any(|c| c.start >= far));
    }

    #[test]
    fn more_than_a_day_of_clips_is_refused() {
        let (mut e, t) = tones(&[0], 48_000 * 86_401);
        assert!(e.execute("edit.strip_silence", &json!({"track": t.0, "start": 0, "end": 48_000i64 * 86_402})).is_err());
        assert_eq!(e.session().track(t).unwrap().clips().len(), 1);
    }
}
