//! DAWproject export as a stepped job (ADR 0018, amendment 2026-12-09, E.2 and G.2): the stems
//! render a slice per step through the plug-in main thread, so the studio's window stays usable and
//! Cancel works; the archive is written and renamed into place only after every stem completed, so
//! a cancelled or stopped export leaves no file (D.4: one archive). [`export_dawproject`] (the
//! command form) runs the job to completion on its own thread.

use super::*;

/// One track's stem still to render: its place in the session, the track and how it renders.
struct Planned {
    index: usize,
    track: TrackId,
    mono: bool,
    collapse: bool,
    /// The tracks that take this track's instrument outputs: muted in its stem (ADR 0068 5.5 (c)).
    receivers: Vec<TrackId>,
}

/// A DAWproject export a slice at a time.
pub struct DawprojectJob {
    session: Arc<Session>,
    path: PathBuf,
    part: PathBuf,
    stage: Stage,
    range: Range,
    opts: EncodeOptions,
    left_out: Vec<String>,
    planned: Vec<Planned>,
    next: usize,
    /// The stem being rendered, and whether it is the mono track's second, panned render.
    current: Option<(Bounce, bool)>,
    stems: Vec<Stem>,
    wide_mono: Vec<String>,
    widths: Vec<String>,
    issues: Vec<String>,
    solo: Arc<Session>,
}

impl DawprojectJob {
    /// Checks the destination, plans one stem per audible audio or instrument track and starts the
    /// first (its creation jobs are submitted now, as an export's are); nothing renders until the
    /// first step.
    pub fn new(e: &Engine, path: &str) -> Result<DawprojectJob> {
        let path = dawproject_file(path);
        let name = path.file_name().map_or_else(|| "export.dawproject".into(), |n| n.to_string_lossy().into_owned());
        let part = path.with_file_name(format!("{name}.part"));
        crate::file_access::check_write(&path).map_err(EngineError::Io)?;
        crate::file_access::check_write(&part).map_err(EngineError::Io)?;
        refuse_existing_part(&part)?;
        let stage = Stage::create(&path)?;
        let session = e.session_arc();
        let s = &*session;
        let range = dawproject_range(s);
        check_bounce_range(s, range, CMD)?;
        let opts = EncodeOptions {
            format: FileFormat::Wav,
            bit_depth: transit_audio_io::BitDepth::Float32,
            dither: false,
            bwf: None,
            bitrate_kbps: None,
            title: None,
        };
        let left_out = crate::cmd::external_in_render(s);
        let channels = bounce_layout(s, None, false).1.max(1);
        let planned = s
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| {
                let external = track.external_instrument().is_some() && track.freeze.is_none();
                // A receiving track exported with its source gets a stem though it has no clips (ADR
                // 0068 decision 5.5), by its own mute and active state.
                let receiver = exported_receiver(s, track);
                (matches!(track.kind, TrackKind::Audio | TrackKind::Instrument) || receiver)
                    && !track.inactive
                    && !track.mixer.mute
                    && (!track.clips().is_empty() || receiver)
                    && !external
            })
            .map(|(index, track)| {
                let mono = track.channels() == 1;
                Planned {
                    index,
                    track: track.id,
                    mono,
                    collapse: mono && straight_to_main(s, track, channels),
                    receivers: transit_model::audio_from::receivers(s, track.id).map(|t| t.id).collect(),
                }
            })
            .collect();
        let solo = Arc::new(s.clone());
        let mut job = DawprojectJob {
            session,
            path,
            part,
            stage,
            range,
            opts,
            left_out,
            planned,
            next: 0,
            current: None,
            stems: Vec::new(),
            wide_mono: Vec::new(),
            widths: Vec::new(),
            issues: Vec::new(),
            solo,
        };
        job.begin()?;
        Ok(job)
    }

    /// Starts the next planned stem's bounce when none is in progress and one is left.
    fn begin(&mut self) -> Result<()> {
        if self.current.is_some() {
            return Ok(());
        }
        let Some(p) = self.planned.get(self.next) else { return Ok(()) };
        let (index, collapse) = (p.index, p.collapse);
        let solo = self.solo_for(self.next, collapse);
        self.current = Some((Bounce::with_options(solo, &self.disk(index), self.range, &self.opts, BounceOptions::default())?, false));
        Ok(())
    }

    /// How far along the export is, from 0 to 1 (stems done plus the current one's progress).
    pub fn progress(&self) -> f32 {
        let current = self.current.as_ref().map_or(0.0, |(b, _)| b.progress());
        ((self.next as f32 + current) / self.planned.len().max(1) as f32).min(1.0)
    }

    /// What the current stem waits for ("Waiting for <plug-in>: …").
    pub fn waiting_for(&self) -> Option<String> {
        self.current.as_ref().and_then(|(b, _)| b.waiting_for())
    }

    /// Blocks at most `max` (at most 50 ms) while the current stem waits for the plug-in main thread.
    pub fn settle(&self, max: std::time::Duration) {
        if let Some((b, _)) = &self.current {
            b.settle(max);
        }
    }

    /// The archive this export writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The session solo'd for `p`'s stem: the track and what it feeds, its static controls neutral
    /// (the archive carries them), a mono track hard left when `hard_left`.
    fn solo_for(&mut self, i: usize, hard_left: bool) -> Arc<Session> {
        let Some(p) = self.planned.get(i) else { return Arc::clone(&self.solo) };
        let (track, receivers) = (p.track, p.receivers.clone());
        for (t, orig) in Arc::make_mut(&mut self.solo).tracks.iter_mut().zip(&self.session.tracks) {
            // Only the stem's track: implied solo hears its downstream path (ADR 0058 decision 6,
            // #658), and a folder soloed on that path would play its other members too (#818).
            t.mixer.solo = t.id == track;
            t.mixer.solo_safe = false;
            // From the session's own mute for every stem: the render copy serves every stem, so a
            // receiver muted for its source's stem plays again in its own. A source's stem is its
            // main output alone: its receiving tracks are muted (decision 5.5 (c)).
            t.mixer.mute = orig.mixer.mute || receivers.contains(&t.id);
            if t.id == track || t.kind == TrackKind::Master {
                // The archive carries these static controls; printing them into the stem too would
                // apply them twice. Their lanes are omitted with the other mixer automation. Clip
                // processing, inserts, trim and sends still render into the stem. A mono track
                // renders hard left, where every pan law is exactly unity on the left and silent on
                // the right, so its left channel is the strip's output with no pan law in it (the
                // pre-fader print's technique).
                t.mixer.volume_db = 0.0;
                t.mixer.pan = if hard_left && t.id == track { vec![-1.0] } else { transit_model::Mixer::new(t.format).pan };
                t.automation.retain(|lane| !matches!(lane.param, transit_model::AutoParam::Volume | transit_model::AutoParam::Pan(_)));
            }
        }
        Arc::clone(&self.solo)
    }

    fn disk(&self, index: usize) -> PathBuf {
        self.stage.path.join(format!("track-{index}.wav"))
    }

    /// Renders until `more` says stop (at least one block, unless a stem waits for the plug-in main
    /// thread). Returns the report once the archive is in place.
    pub fn step(&mut self, mut more: impl FnMut() -> bool) -> Result<Option<DawprojectReport>> {
        loop {
            if self.current.is_none() && self.next >= self.planned.len() {
                return self.finish().map(Some);
            }
            self.begin()?;
            let Some((bounce, second)) = &mut self.current else { continue };
            let second = *second;
            match bounce.step(&mut more)? {
                None => return Ok(None),
                Some(_) => {
                    for x in bounce.plugin_issues() {
                        let entry = super::offline_render::issue_entry(&self.session, &x);
                        if !self.issues.contains(&entry) {
                            self.issues.push(entry);
                        }
                    }
                    self.current = None;
                    self.stem_done(second)?;
                }
            }
            if !more() {
                return Ok(None);
            }
        }
    }

    /// After a stem's render: its width (a mono track whose collapsed render stayed mono, or a second
    /// render at the main output's width), then the next track.
    fn stem_done(&mut self, second: bool) -> Result<()> {
        let Some(p) = self.planned.get(self.next) else { return Ok(()) };
        let (index, track, mono, collapse) = (p.index, p.track, p.mono, p.collapse);
        let disk = self.disk(index);
        let channels = bounce_layout(&self.session, None, false).1.max(1);
        let mut stem = Stem { track, path: format!("audio/track-{index}.wav"), disk, channels, declared: 0 };
        let name = self.session.track(track).map(|t| t.name.clone()).unwrap_or_default();
        let declared_own = self.session.track(track).map_or(channels, transit_model::Track::channels);
        if mono && !second {
            if collapse && mono_stem(&stem.disk, &self.opts) {
                stem.channels = 1;
            } else if collapse {
                // Anything between the panner and the main output, or a right side that sounds
                // anyway: the stem is rendered again at the main mix's width at the track's own
                // default pan.
                let solo = self.solo_for(self.next, false);
                self.current = Some((Bounce::with_options(solo, &stem.disk, self.range, &self.opts, BounceOptions::default())?, true));
                return Ok(());
            } else {
                self.wide_mono.push(name.clone());
            }
        } else if second {
            self.wide_mono.push(name.clone());
        }
        // The track declares the stem's final width, so the pair opens consistently.
        stem.declared = stem.channels;
        if stem.declared != declared_own {
            self.widths.push(format!("{name} ({declared_own} to {} channels)", stem.declared));
        }
        self.stems.push(stem);
        self.next += 1;
        Ok(())
    }

    fn finish(&mut self) -> Result<DawprojectReport> {
        let s = &*self.session;
        let xml = project_xml(s, &self.stems);
        write_archive(&self.part, &xml, &self.stems)?;
        replace_with(&self.part, &self.path, Ok(()))?;
        let tracks = s.tracks.iter().filter(|t| exported(s, t)).count();
        let clips =
            s.tracks.iter().filter(|t| exported(s, t)).flat_map(|t| t.clips()).filter(|c| matches!(&c.content, ClipContent::Midi { .. })).count();
        let mut notes = export_notes(s, self.stems.len(), &self.left_out);
        if !self.wide_mono.is_empty() {
            notes.push(format!(
                "Mono tracks exported with stereo stems (not routed straight to a plain main output, so their panned level may not come back the same): {}.",
                self.wide_mono.join(", ")
            ));
        }
        if !self.widths.is_empty() {
            notes.push(format!("Tracks exported at their stem's channel count rather than their own: {}.", self.widths.join(", ")));
        }
        // ADR 0018 E.4: the hosted inserts and instruments that rendered silent or partly.
        notes.extend(self.issues.iter().cloned());
        log::info!(
            "DAWproject exported: path={:?} tracks={tracks} clips={clips} stems={} left_out=[{}]",
            self.path,
            self.stems.len(),
            self.left_out.join(", ")
        );
        let notice = super::midi::export_marker_notice(s, true);
        let silent_stems = crate::silent_stem_notice::silent_stems(s, self.stems.iter().map(|stem| stem.track), self.range);
        Ok(DawprojectReport {
            path: self.path.clone(),
            tracks,
            clips,
            stems: self.stems.len(),
            notes,
            left_out: self.left_out.clone(),
            notice,
            silent_stems,
        })
    }

    /// The export run to completion on this thread (the command form), waiting for the plug-in main
    /// thread in waits of at most 50 ms (ADR 0018 E.2).
    pub fn run(mut self) -> Result<DawprojectReport> {
        loop {
            if let Some(done) = self.step(|| true)? {
                return Ok(done);
            }
            self.settle(super::offline_render::WAIT);
        }
    }
}

/// Export `e`'s session to `path`, adding `.dawproject` when it has no extension. The output is
/// renamed into place only after every stem and the ZIP have completed. The command layer controls
/// whether an existing output may be replaced.
pub fn export_dawproject(e: &Engine, path: &str) -> Result<DawprojectReport> {
    DawprojectJob::new(e, path)?.run()
}
