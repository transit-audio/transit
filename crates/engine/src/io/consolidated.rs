//! Consolidated per-track stems from session start, with editable MIDI beside them (#261 slice 3).

use super::{Bounce, BounceOptions, EncodeOptions, EngineError, Path, PathBuf, Range, Result, Session, TrackId};
use std::sync::Arc;

const CMD: &str = "file.bounce_consolidated";

/// A finished consolidated export: full-length stems, per-track SMFs and a conductor-only SMF.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConsolidatedBounced {
    pub files: Vec<PathBuf>,
    pub midi_files: Vec<PathBuf>,
    pub tempo_file: PathBuf,
    pub notice: Option<String>,
    /// What the stems' hosted inserts and instruments reported, one entry each (ADR 0018 E.4).
    pub plugin_issues: Vec<String>,
}

struct TrackExport {
    id: TrackId,
    stem: Option<PathBuf>,
    midi: Option<PathBuf>,
}

/// An incremental consolidated export. Each track uses the ordinary stem renderer; each SMF uses
/// the ordinary arrangement-accurate MIDI exporter, including tempo, meter and markers.
pub struct ConsolidatedBounce {
    session: Arc<Session>,
    dir: PathBuf,
    range: Range,
    opts: EncodeOptions,
    fold_stereo: bool,
    tracks: Vec<TrackExport>,
    tempo: PathBuf,
    next: usize,
    current: Option<Bounce>,
    done: ConsolidatedBounced,
}

/// The range a consolidated export renders: from the first sample of the bar holding the session
/// start (bar 1, sample 0, without a pre-count zone) to the content end after real-time delays and
/// track offsets. The MIDI files start at that bar too (ADR 0052 decision 10), so every stem, MIDI
/// file and the tempo file of one export share the same start and line up when imported at one
/// position.
pub fn consolidated_range(s: &Session) -> Range {
    let start = super::midi::origin_sample(s, super::midi::export_origin(s));
    Range::new(start, transit_mix::playback_content_end(s))
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

fn same_output(a: &Option<PathBuf>, b: &Option<PathBuf>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => same_path(a, b),
        _ => false,
    }
}

impl ConsolidatedBounce {
    /// Prepare one stem per audio, instrument and MIDI track over [`consolidated_range`] (from the
    /// bar holding the session start to the content end), one SMF per MIDI track, and a tempo-only
    /// SMF, all starting at the same bar. External Instrument audio is skipped, while its MIDI
    /// remains. Muted and inactive tracks are rendered in isolation so their material is not lost
    /// from the interchange package.
    pub fn new(s: Arc<Session>, dir: &Path, opts: &EncodeOptions, fold_stereo: bool) -> Result<Self> {
        let range = consolidated_range(&s);
        super::check_bounce_range(&s, range, CMD)?;
        super::make_dir(dir)?;
        let ext = transit_audio_io::encode_extension(opts.format);
        let tempo = dir.join(format!("{} - tempo.mid", super::sanitize_name(&s.name)));
        let mut tracks = Vec::new();
        for track in &s.tracks {
            let external = track.external_instrument().is_some() && track.freeze.is_none();
            // A receiving track gets a stem of its own (ADR 0068 decision 5.5 (a)).
            let audible = super::bounce::stem_track(track) && !external;
            let has_midi = track.kind.is_midi();
            if !audible && !has_midi {
                continue;
            }
            let mut number = 1;
            let (stem, midi) = loop {
                let suffix = if number == 1 { String::new() } else { format!(" {number}") };
                let base = format!("{} - {}{suffix}", super::sanitize_name(&s.name), super::sanitize_name(&track.name));
                let stem = audible.then(|| dir.join(format!("{base}.{ext}")));
                let midi = has_midi.then(|| dir.join(format!("{base}.mid")));
                let collision = tracks.iter().any(|t: &TrackExport| same_output(&t.stem, &stem) || same_output(&t.midi, &midi))
                    || midi.as_ref().is_some_and(|path| same_path(path, &tempo));
                if !collision {
                    break (stem, midi);
                }
                number += 1;
            };
            tracks.push(TrackExport { id: track.id, stem, midi });
        }
        if tracks.is_empty() {
            return Err(EngineError::BadParams(CMD.into(), "no audio, instrument or MIDI tracks to export".into()));
        }
        for path in tracks.iter().flat_map(|t| [t.stem.as_ref(), t.midi.as_ref()].into_iter().flatten()).chain(std::iter::once(&tempo)) {
            crate::file_access::check_write(path).map_err(EngineError::Io)?;
            let name = path.file_name().map_or_else(|| "export".into(), |n| n.to_string_lossy().into_owned());
            crate::file_access::check_write(path.with_file_name(format!("{name}.part"))).map_err(EngineError::Io)?;
        }
        let notice = super::midi::export_marker_notice(&s, false);
        Ok(Self {
            session: s,
            dir: dir.to_path_buf(),
            range,
            opts: opts.clone(),
            fold_stereo,
            tracks,
            tempo,
            next: 0,
            current: None,
            done: ConsolidatedBounced { notice, ..ConsolidatedBounced::default() },
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn range(&self) -> Range {
        self.range
    }

    /// Every destination, including MIDI, for replacement confirmation before rendering starts.
    pub fn files(&self) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = self.tracks.iter().filter_map(|t| t.stem.clone()).collect();
        files.extend(self.tracks.iter().filter_map(|t| t.midi.clone()));
        files.push(self.tempo.clone());
        files
    }

    /// Files completed so far, including MIDI and the tempo map.
    pub fn written(&self) -> Vec<PathBuf> {
        let mut files = self.done.files.clone();
        files.extend(self.done.midi_files.clone());
        if !self.done.tempo_file.as_os_str().is_empty() {
            files.push(self.done.tempo_file.clone());
        }
        files
    }

    /// A stop/error report that names every file already completed.
    pub fn report_stopped(&self, reason: &str) -> String {
        let written = self.written();
        let mut text = if written.is_empty() {
            reason.to_string()
        } else {
            format!("{reason}; completed files: {}", written.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "))
        };
        // ADR 0018 D.4: and the stems not written. Only once a stem was written, so a stop before
        // any file reads as it always did.
        let left: Vec<String> = self.tracks.iter().skip(self.next).filter_map(|t| t.stem.as_ref()).map(|p| p.display().to_string()).collect();
        if !written.is_empty() && !left.is_empty() {
            text.push_str(&format!("; not written: {}", left.join(", ")));
        }
        text
    }

    /// What the current stem waits for ("Waiting for <plug-in>: …", ADR 0018 E.2).
    pub fn waiting_for(&self) -> Option<String> {
        self.current.as_ref().and_then(Bounce::waiting_for)
    }

    /// Blocks at most `max` (at most 50 ms) while the current stem waits for the plug-in main
    /// thread; at once otherwise (the worker's wait between steps, ADR 0018 E.2).
    pub fn settle(&self, max: std::time::Duration) {
        if let Some(b) = &self.current {
            b.settle(max);
        }
    }

    pub fn progress(&self) -> f32 {
        if self.next == self.tracks.len() {
            return 1.0;
        }
        let current = self.current.as_ref().map_or(0.0, Bounce::progress);
        (self.next as f32 + current) / self.tracks.len().max(1) as f32
    }

    /// Render until `more` returns false, at least one block per call. MIDI for a track is written
    /// after that track's stem; the conductor-only SMF is written after every track completes.
    pub fn step(&mut self, mut more: impl FnMut() -> bool) -> Result<Option<ConsolidatedBounced>> {
        loop {
            if self.next == self.tracks.len() {
                let bytes = super::midi::export_tempo_map(&self.session)?;
                let name = self.tempo.file_name().map_or_else(|| "tempo.mid".into(), |n| n.to_string_lossy().into_owned());
                super::session::replace_file(&self.tempo.with_file_name(format!("{name}.part")), &self.tempo, &bytes)?;
                self.done.tempo_file = self.tempo.clone();
                return Ok(Some(std::mem::take(&mut self.done)));
            }
            if self.current.is_none()
                && let Some(path) = self.tracks[self.next].stem.clone()
            {
                let id = self.tracks[self.next].id;
                let mut copy = (*self.session).clone();
                // A deactivated group passes no Mute on to its members (ADR 0058 decision 6, amended
                // 2026-12-22): it is activated below to carry their audio, and its Mutes stay released,
                // its lanes and its VCA's too.
                let released: Vec<TrackId> = copy.tracks.iter().filter(|t| t.inactive && t.is_folder()).map(|t| t.id).collect();
                copy.release_group_mutes(&released);
                let mut solo = Arc::new(copy);
                // Only the stem's track is soloed: implied solo hears every aux and folder on its
                // downstream path (ADR 0058 decision 6, #658), and soloing a folder on that path would
                // play the folder's other members too (#818). A source's stem is its main output
                // alone (ADR 0068 decision 5.5 (c)): its receiving tracks are muted after every other
                // mute is cleared. Inactive tracks are activated so their material is kept; a VCA has
                // none, and an inactive VCA controls nothing (ADR 0058 decision 6, amended
                // 2026-12-14), so it stays as it is and the stem carries its level only when it is
                // active, as playback does.
                let receivers: Vec<TrackId> = transit_model::audio_from::receivers(&self.session, id).map(|t| t.id).collect();
                for track in &mut Arc::make_mut(&mut solo).tracks {
                    track.mixer.solo = track.id == id;
                    track.mixer.solo_safe = false;
                    track.mixer.mute = receivers.contains(&track.id);
                    if track.kind != transit_model::TrackKind::Vca {
                        track.inactive = false;
                    }
                }
                self.current = Some(Bounce::with_options(
                    solo,
                    &path,
                    self.range,
                    &self.opts,
                    BounceOptions { fold_stereo: self.fold_stereo, ..BounceOptions::default() },
                )?);
            }
            let mut finished_stem = false;
            if let Some(job) = &mut self.current {
                match job.step(&mut more)? {
                    Some(_) => {
                        self.done.files.push(self.tracks[self.next].stem.clone().unwrap_or_default());
                        super::offline_render::add_entries(&self.session, &job.plugin_issues(), &mut self.done.plugin_issues);
                        self.current = None;
                        finished_stem = true;
                    }
                    None => return Ok(None),
                }
            }
            if self.current.is_none() && (finished_stem || self.tracks[self.next].stem.is_none()) {
                if let Some(path) = self.tracks[self.next].midi.clone() {
                    let bytes = super::midi::export_consolidated_midi_track(&self.session, self.tracks[self.next].id)?;
                    let name = path.file_name().map_or_else(|| "export.mid".into(), |n| n.to_string_lossy().into_owned());
                    super::session::replace_file(&path.with_file_name(format!("{name}.part")), &path, &bytes)?;
                    self.done.midi_files.push(path);
                }
                self.next += 1;
            }
            if !more() {
                return Ok(None);
            }
        }
    }

    /// Render the complete export (see [`Self::step`]).
    pub fn run(mut self) -> Result<ConsolidatedBounced> {
        loop {
            match self.step(|| true) {
                Ok(Some(done)) => return Ok(done),
                Ok(None) => self.settle(super::offline_render::WAIT),
                Err(e) => return Err(EngineError::Io(self.report_stopped(&e.to_string()))),
            }
        }
    }
}

/// Render a consolidated export to completion.
pub fn bounce_consolidated(s: Arc<Session>, dir: &Path, opts: &EncodeOptions, fold_stereo: bool) -> Result<ConsolidatedBounced> {
    ConsolidatedBounce::new(s, dir, opts, fold_stereo)?.run()
}
