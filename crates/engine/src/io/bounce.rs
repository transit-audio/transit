//! Incremental mix and track-stem bounces.

use super::offline_render::{Next, OfflineRender};
use super::*;

/// A bounce of the main mix, or of one bus, over a range, written to its file block by block so no
/// bounce has to fit in memory, and rendered a slice at a time ([`Bounce::step`]) so a UI can show
/// progress. The file appears at its path only once complete; a bounce that fails, or is dropped
/// unfinished, leaves any older file there alone.
pub struct Bounce {
    session: Arc<Session>,
    path: PathBuf,
    part: PathBuf,
    range: Range,
    bus: Option<BusId>,
    fold: Option<ChannelFormat>,
    normalize: bool,
    /// Measuring the peak to normalize to, the first of two passes.
    measuring: bool,
    /// Through the plug-in main thread (ADR 0018 E): preparing, then a block at a time with the
    /// servicing check between blocks.
    render: OfflineRender,
    block: Vec<Vec<f32>>,
    done: usize,
    gain: f32,
    peak: f32,
    meter: transit_dsp::meter::LoudnessMeter,
    enc: Option<transit_audio_io::FileEncoder<Out>>,
    /// The streamed takes checked before the render, checked again before the file is kept.
    disk: DiskReads,
}

/// A finished bounce: the size of its file and its levels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounced {
    pub bytes: u64,
    pub peak_db: f32,
    pub lufs: f32,
    pub true_peak_db: f32,
}

/// Rendering choices for a mix or bus bounce, independent of file encoding.
#[derive(Debug, Clone, Copy, Default)]
pub struct BounceOptions {
    pub bus: Option<BusId>,
    pub normalize: bool,
    pub fold_stereo: bool,
}

impl Bounce {
    /// Starts a bounce of `s`'s main mix, or of `bus`, over `r` to `path`: every channel (SMPTE/WAV
    /// order, with the WAV speaker mask of its format), or an ITU stereo fold-down when
    /// `fold_stereo`, peak-normalized to -0.1 dBFS when `normalize` (which renders twice).
    pub fn new(
        s: Arc<Session>,
        path: &Path,
        r: Range,
        opts: &EncodeOptions,
        bus: Option<BusId>,
        normalize: bool,
        fold_stereo: bool,
    ) -> Result<Bounce> {
        Self::with_options(s, path, r, opts, BounceOptions { bus, normalize, fold_stereo })
    }

    /// Starts a bounce with named rendering choices. See [`Self::new`] for output semantics.
    pub fn with_options(s: Arc<Session>, path: &Path, r: Range, opts: &EncodeOptions, options: BounceOptions) -> Result<Bounce> {
        let BounceOptions { bus, normalize, fold_stereo } = options;
        check_bounce_range(&s, r, "file.bounce_mix")?;
        let disk = DiskReads::refuse(&s, "file.bounce_mix", None, r)?;
        let (fmt, channels, fold) = bounce_layout(&s, bus, fold_stereo);
        let name = path.file_name().map_or_else(|| "bounce".into(), |n| n.to_string_lossy().into_owned());
        let part = path.with_file_name(format!("{name}.part"));
        crate::file_access::check_write(path).map_err(EngineError::Io)?;
        crate::file_access::check_write(&part).map_err(EngineError::Io)?;
        let enc = (|| -> std::result::Result<_, transit_audio_io::AudioError> {
            let enc = transit_audio_io::FileEncoder::new(Out::create(&part)?, opts, channels, s.sample_rate.hz(), Some(fmt.channel_mask()))?;
            enc.check_room(u64::try_from(r.len()).unwrap_or(0))?;
            Ok(enc)
        })()
        .map_err(|err| {
            let _ = std::fs::remove_file(&part);
            EngineError::Io(format!("{}: {err}", path.display()))
        })?;
        // Hosted plug-ins are made on the plug-in main thread, in offline mode there (ADR 0018 E.1, E.7).
        let render = OfflineRender::start(transit_mix::RangeRender::prepare(&s, bus, r, 1024), "Export");
        let meter = transit_dsp::meter::LoudnessMeter::new(s.sample_rate.as_f64() as f32, channels);
        Ok(Bounce {
            session: s,
            path: path.to_path_buf(),
            part,
            range: r,
            bus,
            fold,
            normalize,
            measuring: normalize,
            render,
            block: Vec::new(),
            done: 0,
            gain: 1.0,
            peak: 0.0,
            meter,
            enc: Some(enc),
            disk,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn range(&self) -> Range {
        self.range
    }

    /// The hosted MIDI effect stages silent for part of the render so far (ADR 0064, 7.5; see
    /// [`transit_mix::RangeRender::silent_midi_effects`]): read after the bounce finished.
    pub fn silent_midi_effects(&self) -> Vec<transit_mix::SilentStage> {
        self.render.render().map(transit_mix::RangeRender::silent_midi_effects).unwrap_or_default()
    }

    /// What the hosted inserts and instruments reported (ADR 0018 E.4, first class): read after
    /// the bounce finished (the last pass's render, the one written).
    pub fn plugin_issues(&self) -> Vec<PluginIssue> {
        self.render.issues()
    }

    /// What the bounce waits for ("Waiting for <plug-in>: …"), while it prepares or its instances
    /// are serviced.
    pub fn waiting_for(&self) -> Option<String> {
        self.render.waiting_for()
    }

    /// Blocks at most `max` (at most 50 ms) while the bounce waits for the plug-in main thread; at
    /// once otherwise. For a bounce stepped off the UI thread (ADR 0018 E.2).
    pub fn settle(&self, max: std::time::Duration) {
        self.render.settle(max);
    }

    /// How far along the bounce is, from 0 to 1.
    pub fn progress(&self) -> f32 {
        let pass = (self.done as f64 / self.range.len().max(1) as f64).min(1.0) as f32;
        match (self.normalize, self.measuring) {
            (false, _) => pass,
            (true, true) => pass / 2.0,
            (true, false) => 0.5 + pass / 2.0,
        }
    }

    /// Renders blocks until `more` returns false (at least one per call, unless the render waits
    /// for the plug-in main thread: then it returns at once, see [`Bounce::waiting_for`]). Returns
    /// the finished bounce once its file is complete.
    pub fn step(&mut self, mut more: impl FnMut() -> bool) -> Result<Option<Bounced>> {
        loop {
            let context = self.path.display().to_string();
            match self.render.next_step().map_err(|e| e.into_engine(&context))? {
                Next::Waiting => return Ok(None),
                Next::RunIn => {}
                Next::Block(chunk, n) => {
                    fill(&mut self.block, chunk, n, self.fold, self.gain);
                    self.done += n;
                    self.peak = self.peak.max(transit_dsp::offline::peak(&self.block));
                    if !self.measuring {
                        self.meter.process(&self.block, n);
                        if let Some(enc) = &mut self.enc {
                            enc.write(&self.block, n).map_err(|err| EngineError::Io(format!("{}: {err}", self.path.display())))?;
                        }
                    }
                }
                Next::Done if self.measuring => {
                    self.gain = if self.peak > 0.0 { transit_dsp::db_to_gain(-0.1) / self.peak } else { 1.0 };
                    self.peak = 0.0;
                    self.done = 0;
                    self.measuring = false;
                    // A second render with its own instances (one render id per render).
                    self.render = OfflineRender::start(transit_mix::RangeRender::prepare(&self.session, self.bus, self.range, 1024), "Export");
                }
                Next::Done => return self.finish().map(Some),
            }
            if !more() {
                return Ok(None);
            }
        }
    }

    /// Renders the whole bounce on this thread (see [`Bounce::step`]), waiting for the plug-in main
    /// thread in waits of at most 50 ms (ADR 0018 E.2). Not for the studio's UI thread.
    pub fn run(mut self) -> Result<Bounced> {
        self.run_until(&|| false).map(|(done, _)| done)
    }

    /// [`Bounce::run`] that stops with "Export cancelled" once `cancelled` says so (checked between
    /// waits and blocks); also returns the plug-in report.
    pub fn run_until(&mut self, cancelled: &dyn Fn() -> bool) -> Result<(Bounced, Vec<PluginIssue>)> {
        loop {
            if cancelled() {
                return Err(EngineError::Io("Export cancelled".into()));
            }
            if let Some(done) = self.step(|| !cancelled())? {
                return Ok((done, self.plugin_issues()));
            }
            self.settle(super::offline_render::WAIT);
        }
    }

    fn finish(&mut self) -> Result<Bounced> {
        // A take that failed mid-render printed silence: the part file is dropped, never kept.
        self.disk.verify("file.bounce_mix")?;
        let bytes = match self.enc.take() {
            Some(enc) => enc.finish().map_err(|err| EngineError::Io(format!("{}: {err}", self.path.display())))?.complete(&self.part, &self.path)?,
            None => 0,
        };
        Ok(Bounced {
            bytes,
            peak_db: transit_dsp::gain_to_db(self.peak),
            lufs: self.meter.integrated_lufs(),
            true_peak_db: self.meter.true_peak_db(),
        })
    }
}

impl Drop for Bounce {
    /// Removes the part file unless the bounce completed (which renamed it).
    fn drop(&mut self) {
        drop(self.enc.take());
        let _ = std::fs::remove_file(&self.part);
    }
}

const MAX_BOUNCE_SECS: f64 = 4.0 * 3600.0;

pub(crate) fn check_bounce_range(s: &Session, range: Range, command: &str) -> Result<()> {
    if range.len() > s.sample_rate.samples(MAX_BOUNCE_SECS) {
        return Err(crate::cmd::bad(command, "exports are limited to 4 hours"));
    }
    Ok(())
}

/// The format, channel count and fold-down source of a bounce of the main mix or `bus`: every
/// channel (a mono or stereo main mix as stereo), or an ITU stereo fold-down of a surround source
/// when `fold_stereo`.
pub(crate) fn bounce_layout(s: &Session, bus: Option<BusId>, fold_stereo: bool) -> (ChannelFormat, usize, Option<ChannelFormat>) {
    let nch = transit_mix::source_channels(s, bus);
    let fmt = match bus {
        Some(id) => s.bus(id).map_or(ChannelFormat::Stereo, |b| b.format),
        None if nch <= 2 => ChannelFormat::Stereo,
        None => s.main_format(),
    };
    if fold_stereo && nch > 2 { (ChannelFormat::Stereo, 2, Some(fmt)) } else { (fmt, nch, None) }
}

/// The first `n` frames of `chunk`, folded down from `fold` when set and scaled by `gain`.
fn fill(block: &mut Vec<Vec<f32>>, chunk: &[Vec<f32>], n: usize, fold: Option<ChannelFormat>, gain: f32) {
    let folded = fold.map(|from| transit_mix::fold_down_stereo(from, chunk));
    let src = folded.as_deref().unwrap_or(chunk);
    block.resize_with(src.len(), Vec::new);
    for (d, c) in block.iter_mut().zip(src) {
        d.clear();
        d.extend(c.iter().take(n).map(|v| v * gain));
    }
}

/// Bounce one file per audio/instrument track (each soloed, so its sends and auxes are included)
/// into `dir`. Returns the written paths.
pub fn bounce_stems(e: &Engine, dir: &str, r: Range, opts: &EncodeOptions) -> Result<Vec<String>> {
    bounce_stems_with(e, dir, r, opts, false)
}

/// [`bounce_stems`] in the main format, or folded down to stereo when `fold_stereo`.
pub fn bounce_stems_with(e: &Engine, dir: &str, r: Range, opts: &EncodeOptions, fold_stereo: bool) -> Result<Vec<String>> {
    bounce_stems_reporting(e, dir, r, opts, fold_stereo).map(|(files, _)| files)
}

/// [`bounce_stems_with`], and the plug-in report's entries of every stem (ADR 0018 E.4, each once).
/// A stem that stops keeps the stems already written (ADR 0018 D.4): the error names them and the
/// ones not written.
pub fn bounce_stems_reporting(e: &Engine, dir: &str, r: Range, opts: &EncodeOptions, fold_stereo: bool) -> Result<(Vec<String>, Vec<String>)> {
    let s = e.session();
    check_bounce_range(s, r, "file.bounce_stems")?;
    let stems: Vec<(TrackId, String)> = s
        .tracks
        .iter()
        .filter(|t| matches!(t.kind, TrackKind::Audio | TrackKind::Instrument | TrackKind::Midi) && !t.inactive && !t.mixer.mute)
        .map(|t| (t.id, t.name.clone()))
        .collect();
    // Refused before the first stem is written; each stem's bounce checks its own render again.
    let ids: Vec<TrackId> = stems.iter().map(|x| x.0).collect();
    DiskReads::refuse(s, "file.bounce_stems", Some(&ids), r)?;
    make_dir(dir)?;
    let ext = transit_audio_io::encode_extension(opts.format);
    let mut out = Vec::new();
    let mut report: Vec<String> = Vec::new();
    let mut solo = Arc::new(s.clone());
    let paths: Vec<PathBuf> =
        stems.iter().map(|(_, name)| Path::new(dir).join(format!("{} - {}.{ext}", sanitize_name(&s.name), sanitize_name(name)))).collect();
    for (i, ((id, _), path)) in stems.iter().zip(&paths).enumerate() {
        for t in &mut Arc::make_mut(&mut solo).tracks {
            t.mixer.solo = t.id == *id;
        }
        let done = Bounce::with_options(Arc::clone(&solo), path, r, opts, BounceOptions { fold_stereo, ..BounceOptions::default() })
            .and_then(|mut b| b.run_until(&|| false));
        match done {
            Ok((_, issues)) => {
                for x in issues {
                    let entry = super::offline_render::issue_entry(s, &x);
                    if !report.contains(&entry) {
                        report.push(entry);
                    }
                }
                out.push(path.to_string_lossy().into_owned());
            }
            Err(err) => return Err(EngineError::Io(stems_stopped(&err.to_string(), &out, paths.get(i..).unwrap_or_default()))),
        }
    }
    Ok((out, report))
}

/// ADR 0018 D.4: the reason, the stems already written (they stay) and the ones not written.
pub(crate) fn stems_stopped(reason: &str, written: &[String], not_written: &[PathBuf]) -> String {
    let mut text = reason.to_string();
    if !written.is_empty() {
        text.push_str(&format!("; completed files: {}", written.join(", ")));
    }
    if !not_written.is_empty() {
        let names: Vec<String> = not_written.iter().map(|p| p.display().to_string()).collect();
        text.push_str(&format!("; not written: {}", names.join(", ")));
    }
    text
}
