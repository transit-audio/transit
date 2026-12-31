//! Export Stems (`file.bounce_stems`) as a stepped job (ADR 0018, amendment 2026-12-09, E.2, D.4
//! and G.2): one file per audible audio, instrument or MIDI track, each soloed so its sends and
//! auxes are included, rendered a slice per step through the plug-in main thread. A stem that stops
//! (or a Cancel) keeps the stems already written and leaves no part file of the one it was on.

use super::*;
use crate::silent_stem_notice::{SilentStem, silent_stems};

/// Export Stems a slice at a time.
pub struct StemsJob {
    session: Arc<Session>,
    solo: Arc<Session>,
    range: Range,
    opts: EncodeOptions,
    fold_stereo: bool,
    stems: Vec<(TrackId, PathBuf)>,
    next: usize,
    current: Option<Bounce>,
    written: Vec<String>,
    report: Vec<String>,
    silent: Vec<SilentStem>,
}

impl StemsJob {
    /// Checks the range and the streamed takes, makes the folder and starts the first stem (its
    /// creation jobs are submitted now, as an export's are); nothing renders until the first step.
    pub fn new(e: &Engine, dir: &str, r: Range, opts: &EncodeOptions, fold_stereo: bool) -> Result<StemsJob> {
        let session = e.session_arc();
        let s = &*session;
        check_bounce_range(s, r, "file.bounce_stems")?;
        let tracks: Vec<(TrackId, String)> =
            s.tracks.iter().filter(|t| super::bounce::stem_track(t) && !t.inactive && !t.mixer.mute).map(|t| (t.id, t.name.clone())).collect();
        // Refused before the first stem is written; each stem's bounce checks its own render again.
        let ids: Vec<TrackId> = tracks.iter().map(|x| x.0).collect();
        DiskReads::refuse(s, "file.bounce_stems", Some(&ids), r)?;
        make_dir(dir)?;
        let silent = silent_stems(s, ids, r);
        let ext = transit_audio_io::encode_extension(opts.format);
        let stems = tracks
            .into_iter()
            .map(|(id, name)| (id, Path::new(dir).join(format!("{} - {}.{ext}", sanitize_name(&s.name), sanitize_name(&name)))))
            .collect();
        let solo = Arc::new(s.clone());
        let mut job = StemsJob {
            session,
            solo,
            range: r,
            opts: opts.clone(),
            fold_stereo,
            stems,
            next: 0,
            current: None,
            written: Vec::new(),
            report: Vec::new(),
            silent,
        };
        job.begin()?;
        Ok(job)
    }

    /// Starts the next stem's bounce, soloed, when none is in progress and one is left.
    fn begin(&mut self) -> Result<()> {
        if self.current.is_some() {
            return Ok(());
        }
        let Some((id, path)) = self.stems.get(self.next).cloned() else { return Ok(()) };
        super::bounce::isolate_stem(&self.session, Arc::make_mut(&mut self.solo), id);
        let options = BounceOptions { fold_stereo: self.fold_stereo, ..BounceOptions::default() };
        match Bounce::with_options(Arc::clone(&self.solo), &path, self.range, &self.opts, options) {
            Ok(b) => self.current = Some(b),
            Err(err) => return Err(self.stopped(&err)),
        }
        Ok(())
    }

    /// Every file the job writes, in order.
    pub fn files(&self) -> Vec<PathBuf> {
        self.stems.iter().map(|(_, p)| p.clone()).collect()
    }

    /// The stems of [`Self::files`] that a muted group, VCA or aux leaves silent (#942).
    pub fn silent_stems(&self) -> &[SilentStem] {
        &self.silent
    }

    /// How far along the export is, from 0 to 1.
    pub fn progress(&self) -> f32 {
        let current = self.current.as_ref().map_or(0.0, Bounce::progress);
        ((self.next as f32 + current) / self.stems.len().max(1) as f32).min(1.0)
    }

    /// What the current stem waits for ("Waiting for <plug-in>: …").
    pub fn waiting_for(&self) -> Option<String> {
        self.current.as_ref().and_then(Bounce::waiting_for)
    }

    /// Blocks at most `max` (at most 50 ms) while the current stem waits for the plug-in main thread.
    pub fn settle(&self, max: std::time::Duration) {
        if let Some(b) = &self.current {
            b.settle(max);
        }
    }

    /// The stems written so far (they stay when the job stops or is cancelled, D.4).
    pub fn written(&self) -> &[String] {
        &self.written
    }

    /// Renders until `more` says stop (at least one block, unless a stem waits for the plug-in main
    /// thread). Returns the written files and the plug-in report's entries once every stem is done.
    pub fn step(&mut self, mut more: impl FnMut() -> bool) -> Result<Option<(Vec<String>, Vec<String>)>> {
        loop {
            let Some((_, path)) = self.stems.get(self.next).cloned() else {
                return Ok(Some((self.written.clone(), self.report.clone())));
            };
            self.begin()?;
            let Some(b) = &mut self.current else { continue };
            match b.step(&mut more) {
                Ok(None) => return Ok(None),
                Ok(Some(_)) => {
                    for x in b.plugin_issues() {
                        let entry = super::offline_render::issue_entry(&self.session, &x);
                        if !self.report.contains(&entry) {
                            self.report.push(entry);
                        }
                    }
                    self.current = None;
                    self.written.push(path.to_string_lossy().into_owned());
                    self.next += 1;
                }
                Err(err) => {
                    self.current = None;
                    return Err(self.stopped(&err));
                }
            }
            if !more() {
                return Ok(None);
            }
        }
    }

    /// ADR 0018 D.4: the reason, the stems already written (they stay) and the ones not written.
    /// A stop before any stem was written reads as it always did.
    fn stopped(&self, err: &EngineError) -> EngineError {
        let mut text = err.to_string();
        if !self.written.is_empty() {
            text.push_str(&format!("; completed files: {}", self.written.join(", ")));
            let left: Vec<String> = self.stems.iter().skip(self.next).map(|(_, p)| p.display().to_string()).collect();
            if !left.is_empty() {
                text.push_str(&format!("; not written: {}", left.join(", ")));
            }
        }
        EngineError::Io(text)
    }

    /// The job run to completion on this thread (the command form), waiting for the plug-in main
    /// thread in waits of at most 50 ms (ADR 0018 E.2).
    pub fn run(mut self) -> Result<(Vec<String>, Vec<String>)> {
        loop {
            if let Some(done) = self.step(|| true)? {
                return Ok(done);
            }
            self.settle(super::offline_render::WAIT);
        }
    }
}
