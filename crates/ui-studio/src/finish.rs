//! Slice 6, finishing a track: rename in place (tracks and clips), File > Bounce with progress and
//! cancel, Track > Bounce in Place, and the undo history window. Everything that changes the
//! document runs an engine command. Take lanes are in `crate::takes` and `arrange::take_lanes`
//! (#25); their drawn layout is kept here with the rest of the slice's.

use crate::arrange::R4;
use crate::mixer::MenuItem;
use crate::shortcuts::{Action as A, label, pressed};
use crate::theme::TOKENS;
use crate::{Dialog, StudioApp};
use egui::{FontId, Rect, pos2, vec2};
use serde_json::{Value, json};
use transit_model::{ClipId, TrackId};

mod consolidated;
pub use consolidated::ConsolidatedJob;
/// File > Bounce in real time through the live device (ADR 0027).
mod realtime;
pub mod render_jobs;
#[cfg(test)]
pub(crate) use realtime::FakeRender;
pub(crate) use realtime::REFUSED_TRANSPORT as REALTIME_REFUSED_TRANSPORT;
pub(crate) use realtime::render_stops as realtime_render_stops;
#[cfg(test)]
pub(crate) use realtime::{CANCELLED as REALTIME_CANCELLED, CANCELLED_SESSION as REALTIME_CANCELLED_SESSION};
pub use realtime::{Conditions as RealtimeConditions, RealtimeState, Rendering, device_blocker as realtime_device_blocker};

/// What a name being typed renames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum RenameTarget {
    Track(TrackId),
    Clip(ClipId),
    /// A Sampler pad (0-based) on the track's instrument (326-S).
    Pad(TrackId, u8),
}

/// A name being typed in place.
#[derive(Debug, Clone)]
pub struct Rename {
    pub target: RenameTarget,
    pub text: String,
    /// Where the field sits (the track's name, the strip's name or the clip's name strip).
    pub rect: R4,
    fresh: bool,
    /// A refused name keeps the field open: focus it again, keeping the typed text.
    refocus: bool,
    /// Escape or Enter this frame, taken before any other handler sees them ([`rename_keys`]).
    keys: (bool, bool),
}

/// The range the dialog's "Cycle range" / "Selection" choice bounces: the cycle range while looping
/// is on (the loop region, else the selection), otherwise the selection, read from the session
/// start (in a pre-count zone too; floored there once the zone has gone, ADR 0052 decision 7).
pub fn bounce_range(s: &transit_model::Session) -> transit_time::Range {
    let edit = &s.edit;
    transit_engine::zone_read::from_start(s, if edit.loop_playback { edit.cycle_range() } else { edit.selection })
}

/// File > Bounce: which part of the song.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum BounceRange {
    /// The selection, or the cycle range while looping is on ([`bounce_range`]).
    Selection,
    Whole,
}

/// The File > Bounce form.
#[derive(Debug, Clone, serde::Serialize)]
pub struct BounceForm {
    pub range: BounceRange,
    /// `main`, or the name of a bus (an FX channel or a group).
    pub source: String,
    pub format: String,
    /// The lossless formats' bit depth (`16`, `24`, `32f`); not offered for Opus.
    pub bit_depth: String,
    /// The Opus bitrate in kb/s; offered for Opus only (#238). Until the user picks one it follows
    /// the source: 160 for stereo (of 96 to 256), 96 for a mono bus (of 96 to 160).
    pub bitrate: String,
    /// The user picked the bitrate: it no longer follows the source's default.
    pub bitrate_picked: bool,
    pub normalize: bool,
    pub path: String,
    /// Stems by output path instead of one mix (ADR 0015 slice e).
    pub by_path: bool,
    /// Full-length per-track stems and their MIDI files (#261 slice 3).
    pub consolidated: bool,
    /// The machine's output paths, as listed when the form opened.
    pub paths: Vec<PathChoice>,
    /// With `normalize` in the by-path mode: one shared gain (relative levels hold) or one per file.
    pub joint: bool,
    /// The folder the stems go to.
    pub dir: String,
    /// The user chose "Render without it": the External Instruments are left out (ADR 0020
    /// decision 9). Never set without that choice.
    pub without_external: bool,
    /// The user chose "Render in real time" (ADR 0027): the mix plays through the live device.
    pub realtime: bool,
    /// With `realtime`: also write each External Instrument's return as its own stem file.
    pub realtime_stems: bool,
    /// With `realtime`: render an External Instrument that has no latency set, uncompensated.
    pub uncompensated: bool,
}

/// One output path in the by-path mode.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PathChoice {
    pub name: String,
    /// Something is routed to it (Main always is): shown checked; the others are dimmed.
    pub routed: bool,
    pub checked: bool,
}

/// One take lane as last drawn (#25): the lane of take `take`, `index` from the top.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct TakeRow {
    pub track: u64,
    pub index: usize,
    /// The take number ("Take n").
    pub take: u32,
    /// Some of this take plays.
    pub active: bool,
    pub clips: usize,
    /// The lane in the timeline.
    pub lane: R4,
    /// Its label in the track list (click: this take plays in every stack it is in).
    pub label: R4,
    /// The lane menu button at the label's right end (Flatten Takes, Delete Take).
    pub menu: R4,
    /// Delete Take is offered (the take plays nowhere).
    pub delete_enabled: bool,
}

/// A take's clip in its lane as last drawn (click: that take plays over the clip's range).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct TakeClip {
    pub track: u64,
    pub take: u32,
    pub clip: u64,
    /// The clip is on the playlist that plays (drawn highlighted).
    pub active: bool,
    pub rect: R4,
}

/// A clip's take disclosure chip ("2 takes"), as last drawn.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct TakeChip {
    pub track: u64,
    pub clip: u64,
    pub takes: usize,
    pub open: bool,
    pub rect: R4,
}

/// The bounce form as last drawn.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct BounceLayout {
    pub window: R4,
    pub ranges: Vec<MenuItem>,
    pub sources: Vec<MenuItem>,
    /// "Mix", "Consolidated tracks" and "Stems by output path".
    pub modes: Vec<MenuItem>,
    /// The output paths' checkboxes in the by-path mode (value: the path name).
    pub paths: Vec<MenuItem>,
    /// "Joint" and "Each file" (value `joint` or `each`).
    pub norm_modes: Vec<MenuItem>,
    pub dir: R4,
    pub formats: Vec<MenuItem>,
    /// The bit depths (empty for Opus, which has none).
    pub depths: Vec<MenuItem>,
    /// The Opus bitrates (empty for the lossless formats).
    pub bitrates: Vec<MenuItem>,
    pub normalize: R4,
    pub path: R4,
    pub choose: R4,
    pub ok: R4,
    pub cancel: R4,
}

/// One row of Edit > Undo History.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct HistoryRow {
    pub label: String,
    /// How many undo steps stay done after a click on this row.
    pub keep: usize,
    pub current: bool,
    pub rect: R4,
}

/// Slice 6 geometry and state for `ui.inspect`.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct FinishLayout {
    pub takes: Vec<TakeRow>,
    pub take_clips: Vec<TakeClip>,
    pub chips: Vec<TakeChip>,
    pub bounce: Option<BounceLayout>,
    pub history_open: bool,
    pub history: Vec<HistoryRow>,
    pub history_window: R4,
    /// The last finished bounce: path, seconds, bytes.
    pub last_bounce: Option<Value>,
}

#[derive(Default)]
pub struct FinishState {
    pub rename: Option<Rename>,
    pub bounce_form: Option<BounceForm>,
    /// The bounce being rendered, a slice per frame.
    pub job: Option<transit_engine::io::Bounce>,
    /// The stems by output path being rendered, a slice per frame (instead of `job`).
    pub path_job: Option<transit_engine::io::PathBounce>,
    /// The consolidated track export on its worker, polled per frame.
    pub consolidated_job: Option<ConsolidatedJob>,
    /// Export Stems, DAWproject export or a track print, a slice per frame (ADR 0018 G.2).
    pub render: Option<render_jobs::RenderRun>,
    /// The parameters of the last `file.bounce_paths` job the form started.
    pub paths_request: Option<Value>,
    pub layout: FinishLayout,
    /// The progress window's Cancel button as last drawn.
    pub cancel: R4,
    /// A typed destination that exists is replaced only after asking.
    pub replace: Replace,
    /// The "Replace existing file?" question's buttons as last drawn: replace, cancel.
    pub replace_buttons: (R4, R4),
    /// The External Instrument tracks the bounce would leave out, while the question about them
    /// is open (ADR 0020 decision 9).
    pub external_question: Option<Vec<String>>,
    /// That question's buttons as last drawn: "Render without hardware", cancel.
    pub external_buttons: (R4, R4),
    /// That question's "Render in real time" button, and why it is off (ADR 0027 decision 2).
    pub realtime_button: R4,
    pub realtime_blocker: Option<String>,
    /// The real-time render under way (ADR 0027).
    pub realtime: RealtimeState,
}

/// Where the "Replace existing file?" question stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Replace {
    #[default]
    No,
    Asking,
    Yes,
}

/// The extensions of audio files a bounce can write or replace.
const AUDIO_EXTS: [&str; 7] = ["wav", "aif", "aiff", "flac", "opus", "mp3", "ogg"];

/// `path` with the extension `format` writes. A known audio extension is replaced; any other
/// (`mix.v2`) is part of the name, so the new one is appended (`mix.v2.wav`).
pub fn fit_extension(path: &std::path::Path, format: &str) -> std::path::PathBuf {
    let ext = if format == "aiff" { "aif" } else { format };
    let has = path.extension().and_then(|x| x.to_str()).map(str::to_ascii_lowercase);
    if has.as_deref().is_some_and(|h| h == ext || (ext == "aif" && h == "aiff")) {
        return path.to_path_buf();
    }
    let mut out = path.to_path_buf();
    if has.as_deref().is_some_and(|h| AUDIO_EXTS.contains(&h)) {
        out.set_extension(ext);
    } else {
        let mut name = out.file_name().map(std::ffi::OsStr::to_os_string).unwrap_or_default();
        name.push(".");
        name.push(ext);
        out.set_file_name(name);
    }
    out
}

impl std::fmt::Debug for FinishState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FinishState")
            .field("rename", &self.rename)
            .field("bounce_form", &self.bounce_form)
            .field("job", &self.job.is_some())
            .field("path_job", &self.path_job.is_some())
            .field("consolidated_job", &self.consolidated_job.is_some())
            .finish()
    }
}

impl FinishState {
    pub fn inspect(&self) -> Value {
        json!({
            "rename": self.rename.as_ref().map(|r| json!({"target": r.target, "text": r.text, "rect": r.rect})),
            "bounce_form": self.bounce_form,
            "bouncing": self.job.as_ref().map(|j| json!({"progress": j.progress(), "path": j.path(), "cancel": self.cancel})).or_else(|| {
                self.path_job.as_ref().map(|j| json!({"progress": j.progress(), "dir": j.dir(), "files": j.files(), "cancel": self.cancel}))
            }).or_else(|| {
                self.consolidated_job.as_ref().map(|j| json!({"progress": j.progress(), "dir": j.dir(), "files": j.files(), "cancel": self.cancel}))
            }),
            "paths_request": self.paths_request,
            "realtime": self.realtime.running.as_ref().map(|r| json!({"path": r.path, "stems": r.stems, "cancel": self.cancel})),
            "realtime_blocker": self.realtime_blocker,
            "layout": self.layout,
        })
    }
}

pub fn rect(r: R4) -> Rect {
    Rect::from_min_max(pos2(r[0], r[1]), pos2(r[2], r[3]))
}

/// Quit ends every render and export under way (#789): the run path's Quit (here, through
/// [`refuses`]), a quitting answer to the quit question (`closing::quit_question`: File > Quit and
/// the window's close button ask before anything is cancelled) and the start of closing from any
/// entry path (the control channel's `app.quit` sets the quit flag directly). Every kind of render job a branch adds is ended here, so closing never
/// shuts plug-in hosting down under a render still using it: the stepped render (a print or a
/// DAWproject export, ADR 0018 G.2) is dropped here, which sends its hosted instances to their host
/// threads (E.6) before the close's plug-in host step queues the shutdown behind them.
pub(crate) fn cancel_renders_for_close(app: &mut StudioApp) {
    if app.finish.render.is_none()
        && app.finish.job.is_none()
        && app.finish.path_job.is_none()
        && app.finish.consolidated_job.is_none()
        && app.finish.realtime.running.is_none()
    {
        return;
    }
    app.cancel_render();
    let _ = app.admit(crate::host::Cause::RenderCancel);
    app.finish.job = None;
    app.finish.path_job = None;
    app.finish.consolidated_job = None;
    app.dialog = None;
}

/// A session-replacing command while a bounce holds its own copy of the session is refused (two
/// large sessions could run out of memory); Quit cancels the bounce.
pub fn refuses(app: &mut StudioApp, id: &str) -> bool {
    // A print job runs its command again on the document it started on: nothing may change it
    // meanwhile (Quit cancels the render, as for an export).
    if app.finish.render.is_some() {
        if id == "app.quit" {
            cancel_renders_for_close(app);
            return false;
        }
        app.status.set("Finish or cancel the render first");
        return true;
    }
    if app.finish.job.is_none() && app.finish.path_job.is_none() && app.finish.consolidated_job.is_none() && app.finish.realtime.running.is_none() {
        return false;
    }
    if id == "app.quit" {
        cancel_renders_for_close(app);
        return false;
    }
    let replacing = matches!(id, "session.new" | "session.open" | "session.close" | "session.revert");
    if replacing {
        app.status.set("Finish or cancel the export first");
    }
    replacing
}

impl StudioApp {
    // ---- Rename ----

    /// Start typing a new name for `target` in a field over `rect`.
    pub fn start_rename(&mut self, target: RenameTarget, rect: R4) {
        let s = self.engine.session();
        let name = match target {
            RenameTarget::Track(t) => s.track(t).map(|t| t.name.clone()),
            RenameTarget::Clip(c) => s.find_clip(c).map(|(_, c)| c.name.clone()),
            RenameTarget::Pad(t, pad) => crate::sampler_panel::shown_pad_name(s, t, pad),
        };
        let Some(text) = name else { return };
        self.finish.rename = Some(Rename { target, text, rect, fresh: true, refocus: false, keys: (false, false) });
    }

    /// Ctrl+R or F2: the selected clip, unless tracks were picked by their headers; else the
    /// focused track. False when there is nothing to rename.
    pub fn rename_selected(&mut self) -> bool {
        let s = self.engine.session_arc();
        if !self.tracks_selected_by_header
            && let Some(c) = s.edit.selected_clips.first().copied()
            && s.find_clip(c).is_some()
        {
            let r = self.arrange.layout.clips.iter().find(|r| r.id == c.0).map(|r| r.rect);
            let r = r.map_or_else(
                || self.fallback_rect(),
                |r| [r[0].max(self.arrange.layout.timeline[0]), r[1], r[2].max(r[0] + 160.0), r[1] + crate::theme::CLIP_NAME_H + 6.0],
            );
            self.start_rename(RenameTarget::Clip(c), r);
            return true;
        }
        let Some(t) = self.focus_track() else {
            self.status.set("Select a track or a clip to rename.");
            return false;
        };
        let strip = self.mixer.layout.strips.iter().find(|x| x.track == t.0).map(|x| x.name_rect);
        let row = self.arrange.layout.tracks.iter().find(|x| x.id == t.0).map(|x| x.name_rect);
        let r = if self.ui.mixer_full { strip.or(row) } else { row.or(strip) };
        let r = r.filter(|r| r[2] > r[0]).unwrap_or_else(|| self.fallback_rect());
        self.start_rename(RenameTarget::Track(t), r);
        true
    }

    fn fallback_rect(&self) -> R4 {
        let l = self.arrange.layout.track_list;
        [l[0] + 8.0, l[1] + 4.0, l[0] + 200.0, l[1] + 24.0]
    }

    /// Rename `target` to `text` (trimmed): `track.rename` or `clip.rename`. An empty or
    /// unchanged name changes nothing.
    pub fn apply_rename(&mut self, target: RenameTarget, text: &str) -> Result<Value, String> {
        let name = text.trim();
        let current = match target {
            RenameTarget::Track(t) => self.engine.session().track(t).map(|t| t.name.clone()),
            RenameTarget::Clip(c) => self.engine.session().find_clip(c).map(|(_, c)| c.name.clone()),
            RenameTarget::Pad(t, pad) => crate::sampler_panel::shown_pad_name(self.engine.session(), t, pad),
        };
        if name.is_empty() {
            self.status.set("A name can't be empty; kept the old one.");
            return Err(self.status.last_text());
        }
        if current.as_deref() == Some(name) {
            return Ok(json!({"unchanged": true}));
        }
        match target {
            RenameTarget::Track(t) => self.run("track.rename", json!({"track": t.0, "name": name})),
            RenameTarget::Clip(c) => self.run("clip.rename", json!({"clips": [c.0], "name": name})),
            RenameTarget::Pad(t, pad) => self.run("mix.sampler_pad_set", json!({"track": t.0, "pad": pad + 1, "name": name})),
        }
    }

    // ---- Bounce ----

    /// File > Export Audio…: open the form with the selection (or the whole song) and the main mix.
    pub fn open_bounce(&mut self) {
        if self.finish.job.is_some() || self.finish.path_job.is_some() || self.finish.consolidated_job.is_some() || self.dialog.is_some() {
            return;
        }
        let s = self.engine.session();
        let range = if bounce_range(s).is_empty() { BounceRange::Whole } else { BounceRange::Selection };
        let name = format!("{}.wav", transit_engine::io::sanitize_name(&s.name));
        // The session rule (#385): its folder, else the remembered session folder, else Music.
        let dir = self.session_dir_or(&default_dir());
        self.finish.bounce_form = Some(BounceForm {
            range,
            source: "main".into(),
            format: "wav".into(),
            bit_depth: "24".into(),
            bitrate: transit_audio_io::DEFAULT_OPUS_KBPS.to_string(),
            bitrate_picked: false,
            normalize: false,
            path: dir.join(name).to_string_lossy().into_owned(),
            by_path: false,
            consolidated: false,
            paths: self.path_choices(),
            joint: true,
            dir: dir.join("Stems").to_string_lossy().into_owned(),
            without_external: false,
            realtime: false,
            realtime_stems: false,
            uncompensated: false,
        });
        self.dialog = Some(Dialog::Bounce);
    }

    /// The output paths of this machine for the by-path mode: routed ones (and Main) start checked.
    fn path_choices(&self) -> Vec<PathChoice> {
        let (s, io) = (self.engine.session(), self.engine.io_map());
        io.paths_of(transit_model::IoDirection::Output)
            .map(|p| {
                let routed = p.name.eq_ignore_ascii_case(&io.main) || transit_engine::io::is_routed(s, &p.name);
                PathChoice { name: p.name.clone(), routed, checked: routed }
            })
            .collect()
    }

    /// Start the bounce the form describes: `file.bounce_mix`'s job, rendered a slice per frame.
    pub fn start_bounce(&mut self) -> Result<(), String> {
        let Some(f) = self.finish.bounce_form.clone() else { return Err("no export form".into()) };
        let s = self.engine.session();
        let (start, end) = if f.consolidated {
            // From the bar holding the session start, as the engine renders it (ADR 0052 decision 10).
            let r = transit_engine::io::consolidated_range(s);
            (r.start, r.end)
        } else {
            match f.range {
                BounceRange::Selection if !bounce_range(s).is_empty() => (bounce_range(s).start, bounce_range(s).end),
                BounceRange::Selection => {
                    self.status.set("Nothing is selected: pick a range, or export the whole song.");
                    return Err(self.status.last_text());
                }
                // The whole song includes the pre-count zone (ADR 0052 decision 10).
                BounceRange::Whole => (s.start(), s.content_end().max(1)),
            }
        };
        // An External Instrument plays only in real time: the bounce leaves it out only when the
        // user chooses that (ADR 0020 decision 9), never silently.
        let left_out = if f.consolidated { transit_engine::cmd::external_in_consolidated(s) } else { transit_engine::cmd::external_in_render(s) };
        if !left_out.is_empty() && !f.without_external && !f.realtime {
            self.status.set(format!("{}: render without it, or cancel", external_notice(&left_out)));
            self.finish.external_question = Some(left_out);
            return Err(self.status.last_text());
        }
        if f.consolidated {
            return self.start_bounce_consolidated(&f);
        }
        if f.by_path {
            return self.start_bounce_paths(&f, start, end);
        }
        let mut path = std::path::PathBuf::from(f.path.trim());
        if f.path.trim().is_empty() || path.file_name().is_none() {
            self.status.set("Choose where to write the export.");
            return Err(self.status.last_text());
        }
        path = fit_extension(&path, &f.format);
        if path.exists() && self.finish.replace != Replace::Yes {
            self.finish.replace = Replace::Asking;
            self.status.set(format!("{} exists", path.display()));
            return Err(self.status.last_text());
        }
        self.finish.replace = Replace::No;
        if f.realtime {
            return self.start_bounce_realtime(&f, &path, start, end);
        }
        let mut p = json!({
            "path": path.to_string_lossy(),
            "format": f.format,
            "bit_depth": f.bit_depth,
            "normalize": f.normalize,
            "start": start,
            "end": end,
        });
        add_bitrate(&mut p, &f);
        if f.source != "main" {
            p["source"] = json!(f.source);
        }
        if f.without_external {
            p["without_external"] = json!(true);
        }
        self.capture_for_command()?;
        match transit_engine::cmd::bounce_job(&self.engine, &p) {
            Ok(job) => {
                self.finish.job = Some(job);
                self.finish.bounce_form = None;
                let status = format!("Exporting to {}…{}", path.display(), left_out_note(&self.engine));
                let said_text = self.with_state_notice(status);
                self.status.set(said_text);
                Ok(())
            }
            Err(e) => {
                self.status.set(e.to_string());
                Err(e.to_string())
            }
        }
    }

    /// Start the whole-session track stems and MIDI files, rendered a slice per frame.
    fn start_bounce_consolidated(&mut self, f: &BounceForm) -> Result<(), String> {
        let dir = f.dir.trim();
        if dir.is_empty() {
            self.status.set("Choose a folder for the stems.");
            return Err(self.status.last_text());
        }
        let mut p = json!({"dir": dir, "format": f.format, "bit_depth": f.bit_depth});
        add_bitrate(&mut p, f);
        if f.without_external {
            p["without_external"] = json!(true);
        }
        self.capture_for_command()?;
        match transit_engine::cmd::bounce_consolidated_job(&self.engine, &p) {
            Ok(job) if job.files().iter().any(|x| x.exists()) && self.finish.replace != Replace::Yes => {
                self.finish.replace = Replace::Asking;
                self.status.set("Some stem or MIDI files exist");
                Err(self.status.last_text())
            }
            Ok(job) => match ConsolidatedJob::new(job) {
                Ok(job) => {
                    self.finish.replace = Replace::No;
                    let status = format!(
                        "Exporting consolidated tracks to {dir}...{}",
                        left_out_note_for(&transit_engine::cmd::external_in_consolidated(self.engine.session()))
                    );
                    let said_text = self.with_state_notice(status);
                    self.status.set(said_text);
                    self.finish.consolidated_job = Some(job);
                    self.finish.bounce_form = None;
                    Ok(())
                }
                Err(e) => {
                    self.status.set(e.clone());
                    Err(e)
                }
            },
            Err(e) => {
                self.status.set(e.to_string());
                Err(e.to_string())
            }
        }
    }

    /// Start the stems the form describes: the `file.bounce_paths` job with the checked paths,
    /// rendered a slice per frame. The request is kept in `finish.paths_request`.
    fn start_bounce_paths(&mut self, f: &BounceForm, start: i64, end: i64) -> Result<(), String> {
        let dir = f.dir.trim();
        if dir.is_empty() {
            self.status.set("Choose a folder for the stems.");
            return Err(self.status.last_text());
        }
        let picked: Vec<&str> = f.paths.iter().filter(|c| c.checked).map(|c| c.name.as_str()).collect();
        if picked.is_empty() {
            self.status.set("Check at least one output path.");
            return Err(self.status.last_text());
        }
        let normalize = match (f.normalize, f.joint) {
            (false, _) => json!(false),
            (true, true) => json!("joint"),
            (true, false) => json!("each"),
        };
        let mut p =
            json!({"dir": dir, "paths": picked, "format": f.format, "bit_depth": f.bit_depth, "normalize": normalize, "start": start, "end": end});
        add_bitrate(&mut p, f);
        if f.without_external {
            p["without_external"] = json!(true);
        }
        self.capture_for_command()?;
        match transit_engine::cmd::bounce_paths_job(&self.engine, &p) {
            Ok(job) if job.files().iter().any(|x| x.exists()) && self.finish.replace != Replace::Yes => {
                self.finish.replace = Replace::Asking;
                self.status.set("Some stem files exist");
                Err(self.status.last_text())
            }
            Ok(job) => {
                self.finish.replace = Replace::No;
                let status = format!("Exporting {} stems to {dir}...{}", job.files().len(), left_out_note(&self.engine));
                let said_text = self.with_state_notice(status);
                self.status.set(said_text);
                self.finish.path_job = Some(job);
                self.finish.paths_request = Some(p);
                self.finish.bounce_form = None;
                Ok(())
            }
            Err(e) => {
                self.status.set(e.to_string());
                Err(e.to_string())
            }
        }
    }

    /// The `file.bounce_mix` request of the form in real time, over `start..end` to `path`.
    fn realtime_params(f: &BounceForm, path: &std::path::Path, start: i64, end: i64) -> Value {
        let mut p = json!({
            "path": path.to_string_lossy(),
            "format": f.format,
            "bit_depth": f.bit_depth,
            "start": start,
            "end": end,
            "mode": "realtime",
            "stems": f.realtime_stems,
            "uncompensated": f.uncompensated,
        });
        add_bitrate(&mut p, f);
        p
    }

    /// The form's range, or `None` when it names an empty selection.
    fn form_range(&self, f: &BounceForm) -> Option<(i64, i64)> {
        let s = self.engine.session();
        match f.range {
            BounceRange::Selection if !bounce_range(s).is_empty() => Some((bounce_range(s).start, bounce_range(s).end)),
            BounceRange::Selection => None,
            BounceRange::Whole => Some((s.start(), s.content_end().max(1))),
        }
    }

    /// Why the form cannot render in real time now (shown in the question before starting).
    pub(crate) fn form_realtime_blocker(&self) -> Option<String> {
        let f = self.finish.bounce_form.as_ref()?;
        if f.consolidated {
            return Some("Consolidated tracks render offline: choose Mix to render in real time".into());
        }
        if f.by_path {
            return Some("Stems by output path render offline: choose Mix to render in real time".into());
        }
        if f.source != "main" {
            return Some("A real-time render writes the main mix: choose Main mix as the source".into());
        }
        if f.normalize {
            return Some("Normalize is not available in a real-time render".into());
        }
        let Some((start, end)) = self.form_range(f) else { return Some("Nothing is selected: pick a range, or export the whole song.".into()) };
        let path = fit_extension(std::path::Path::new(f.path.trim()), &f.format);
        self.realtime_blocker(&Self::realtime_params(f, &path, start, end))
    }

    /// Start the form's render in real time (`file.bounce_mix {mode: "realtime"}`, run by the app).
    fn start_bounce_realtime(&mut self, f: &BounceForm, path: &std::path::Path, start: i64, end: i64) -> Result<(), String> {
        let p = Self::realtime_params(f, path, start, end);
        self.run("file.bounce_mix", p)?;
        self.finish.bounce_form = None;
        self.status.set(format!("Rendering in real time to {}\u{2026}", path.display()));
        Ok(())
    }

    /// "Render in real time": the mix plays through the live device with its External Instruments.
    pub fn bounce_in_realtime(&mut self) -> Result<(), String> {
        if let Some(why) = self.form_realtime_blocker() {
            self.status.set(&why);
            return Err(why);
        }
        self.finish.external_question = None;
        if let Some(f) = self.finish.bounce_form.as_mut() {
            f.realtime = true;
        }
        let r = self.start_bounce();
        if r.is_err()
            && self.finish.replace == Replace::No
            && let Some(f) = self.finish.bounce_form.as_mut()
        {
            // The form stays, with the reason on the status line; the next Bounce asks again.
            f.realtime = false;
        }
        r
    }

    /// "Render without hardware": the bounce leaves the External Instruments out, as the user chose.
    pub fn bounce_without_external(&mut self) -> Result<(), String> {
        self.finish.external_question = None;
        if let Some(f) = self.finish.bounce_form.as_mut() {
            f.without_external = true;
        }
        self.start_bounce()
    }

    /// Cancel the bounce form or the bounce being rendered (its part file is removed).
    pub fn cancel_bounce(&mut self) {
        // A stepped render (Export Stems, DAWproject, a track print) says its own cancel.
        self.cancel_render();
        if let Some(job) = &self.finish.consolidated_job {
            job.cancel();
        }
        if self.finish.job.take().is_some() || self.finish.path_job.take().is_some() || self.finish.consolidated_job.is_some() {
            self.status.set("Export cancelled");
        }
        let _ = self.admit(crate::host::Cause::RenderCancel);
        self.finish.bounce_form = None;
        self.finish.replace = Replace::No;
        self.finish.external_question = None;
        if matches!(self.dialog, Some(Dialog::Bounce)) {
            self.dialog = None;
        }
    }

    /// Track > Freeze / Unfreeze (`track.freeze`, `track.unfreeze`): one undo step each.
    pub fn toggle_freeze(&mut self, t: TrackId) -> Result<Value, String> {
        let name = self.track_name(t);
        let frozen = self.engine.session().track(t).is_some_and(|x| x.freeze.is_some());
        if frozen {
            let r = self.run("track.unfreeze", json!({"tracks": [t.0]}))?;
            self.status.set(format!("Unfroze {name}: its plug-ins are back"));
            return Ok(r);
        }
        // Rendered a slice per frame in the progress window (ADR 0018 G.2); the status line says so
        // when the freeze applied (one undo step).
        self.start_render("track.freeze", json!({"tracks": [t.0]}), format!("Freezing {name}"), render_jobs::Then::Freeze { name })
    }

    /// Track > Flatten (`track.flatten`): the track becomes audio, the instrument and inserts go.
    pub fn flatten_track(&mut self, t: TrackId) -> Result<Value, String> {
        let name = self.track_name(t);
        // Rendered a slice per frame in the progress window (ADR 0018 G.2).
        self.start_render("track.flatten", json!({"tracks": [t.0]}), format!("Flattening {name}"), render_jobs::Then::Flatten { name })
    }

    // ---- Undo history ----

    /// Undo until `keep` steps of the history remain done (a click in Edit > Undo History); see
    /// [`StudioApp::undo_steps`] (issue #574: one capture for a jump that drops hosted plug-ins).
    pub fn undo_to(&mut self, keep: usize) -> usize {
        self.undo_steps(keep)
    }
}

/// Where a bounce goes by default when the session was never saved: the user's Music folder.
fn default_dir() -> std::path::PathBuf {
    if cfg!(test) {
        // Tests never point at the user's folders.
        return std::env::temp_dir();
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(std::path::PathBuf::from);
    home.map(|h| h.join("Music")).filter(|m| m.is_dir()).unwrap_or_else(std::env::temp_dir)
}

/// Slice 6 keys: Rename (Ctrl+R, F2), Bounce (Ctrl+Shift+R), Undo History (Alt+Z).
pub fn shortcuts(app: &mut StudioApp, ctx: &egui::Context) {
    if ctx.egui_wants_keyboard_input() || app.dialog.is_some() || app.finish.rename.is_some() {
        return;
    }
    if pressed(ctx, A::Bounce) {
        app.open_bounce();
    }
    if pressed(ctx, A::Rename) {
        app.rename_selected();
    }
    if pressed(ctx, A::UndoHistory) {
        app.ui.show_history = !app.ui.show_history;
    }
}

/// While a name is typed, Escape and Enter belong to its field: taken first in the frame, before
/// the arrangement's Escape (Select None) and Enter (Return to Zero) can.
pub fn rename_keys(app: &mut StudioApp, ctx: &egui::Context) {
    if let Some(r) = &mut app.finish.rename {
        r.keys = (pressed(ctx, A::RenameCancel), pressed(ctx, A::RenameApply));
    }
}

/// The in-place name field: Enter or a click elsewhere applies, Escape cancels.
pub fn rename_field(app: &mut StudioApp, ctx: &egui::Context) {
    let Some(mut r) = app.finish.rename.take() else { return };
    let id = egui::Id::new("rename_field");
    let area = rect(r.rect);
    let w = area.width().max(120.0);
    let (esc, enter) = std::mem::take(&mut r.keys);
    if r.fresh {
        // Asked until the field has it: a new area is laid out once before it takes input.
        let n = r.text.chars().count();
        let mut st = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
        st.store(ctx, id);
        ctx.memory_mut(|m| m.request_focus(id));
    } else if r.refocus {
        ctx.memory_mut(|m| m.request_focus(id));
    }
    let (mut lost, mut has) = (false, false);
    egui::Area::new(egui::Id::new("rename_area")).order(egui::Order::Foreground).fixed_pos(area.min).show(ctx, |ui| {
        let field = egui::TextEdit::singleline(&mut r.text).id(id).font(FontId::proportional(13.0)).margin(vec2(4.0, 2.0)).desired_width(w - 8.0);
        let resp = crate::chrome::field(ui, |ui| ui.add_sized(vec2(w, area.height().max(20.0)), field));
        (lost, has) = (resp.lost_focus(), crate::widgets::value_typing::holds_keyboard(&resp));
    });
    if esc {
        return;
    }
    if has {
        r.fresh = false;
        r.refocus = false;
    }
    if !r.fresh && !r.refocus && (lost || enter) {
        // A refused name (empty, or taken) keeps the field and the typed text, and the status
        // line says why; Escape still cancels.
        if app.apply_rename(r.target, &r.text).is_err() {
            r.refocus = true;
            app.finish.rename = Some(r);
        }
        return;
    }
    app.finish.rename = Some(r);
}

/// Render the running bounce for a moment (30 ms) each frame.
pub fn step_bounce(app: &mut StudioApp, ctx: &egui::Context) {
    if app.render_in_progress() {
        app.step_realtime();
        app.show_render_message();
        ctx.request_repaint();
        return;
    }
    app.show_render_message();
    // An offline render makes, runs and drops plug-ins on this thread (macOS): not inside a plug-in's
    // own nested loop (its popup menu), whose handler is on the stack. It goes on when that ends.
    if transit_playback::plugin_main_thread_nested() {
        let f = &app.finish;
        if f.render.is_some() || f.job.is_some() || f.path_job.is_some() || f.consolidated_job.is_some() {
            ctx.request_repaint();
        }
        return;
    }
    if app.finish.render.is_some() {
        return render_jobs::step(app, ctx);
    }
    if app.finish.consolidated_job.is_some() {
        return step_consolidated_bounce(app, ctx);
    }
    if app.finish.path_job.is_some() {
        return step_path_bounce(app, ctx);
    }
    let Some(job) = &mut app.finish.job else { return };
    let until = std::time::Instant::now() + std::time::Duration::from_millis(30);
    let path = job.path().to_string_lossy().into_owned();
    let secs = app.engine.session().sample_rate.seconds(job.range().len());
    app.status.set(match job.step(|| std::time::Instant::now() < until) {
        Ok(None) => {
            ctx.request_repaint();
            return;
        }
        Ok(Some(done)) => {
            app.finish.layout.last_bounce = Some(json!({"path": path, "seconds": secs, "bytes": done.bytes, "peak_db": done.peak_db}));
            let mut status = format!("Exported to {path} ({secs:.1} s, peak {:.1} dBFS)", done.peak_db);
            // ADR 0018 E.4: the hosted inserts and instruments that rendered silent or partly.
            for x in job.plugin_issues() {
                status.push_str(&format!(" {}", transit_engine::io::issue_entry(app.engine.session(), &x)));
            }
            status
        }
        Err(e) => e.to_string(),
    });
    app.finish.job = None;
    if matches!(app.dialog, Some(Dialog::Bounce)) {
        app.dialog = None;
    }
}

/// [`step_bounce`] for consolidated track stems and MIDI.
fn step_consolidated_bounce(app: &mut StudioApp, ctx: &egui::Context) {
    let Some(job) = &mut app.finish.consolidated_job else { return };
    let dir = job.dir().to_string_lossy().into_owned();
    app.status.set(match job.poll() {
        None => {
            ctx.request_repaint();
            return;
        }
        Some(Ok(done)) => {
            app.finish.layout.last_bounce =
                Some(json!({"dir": dir, "files": done.files.len(), "midi_files": done.midi_files.len(), "tempo_file": done.tempo_file}));
            let mut status = format!("Exported {} stems, {} track MIDI files and a tempo map to {dir}", done.files.len(), done.midi_files.len());
            if let Some(notice) = done.notice {
                status.push_str(&format!(". {notice}"));
            }
            // ADR 0018 E.4: the hosted inserts and instruments that rendered silent or partly.
            for entry in &done.plugin_issues {
                status.push_str(&format!(" {entry}"));
            }
            status
        }
        Some(Err(e)) => e,
    });
    app.finish.consolidated_job = None;
    if matches!(app.dialog, Some(Dialog::Bounce)) {
        app.dialog = None;
    }
}

/// [`step_bounce`] for stems by output path.
fn step_path_bounce(app: &mut StudioApp, ctx: &egui::Context) {
    let Some(job) = &mut app.finish.path_job else { return };
    let until = std::time::Instant::now() + std::time::Duration::from_millis(30);
    let dir = job.dir().to_string_lossy().into_owned();
    app.status.set(match job.step(|| std::time::Instant::now() < until) {
        Ok(None) => {
            ctx.request_repaint();
            return;
        }
        Ok(Some(done)) => {
            let empty: Vec<&str> = done.stems.iter().filter(|s| s.empty).map(|s| s.path.as_str()).collect();
            app.finish.layout.last_bounce = Some(json!({"dir": dir, "files": done.stems.len(), "empty": empty}));
            let note = if empty.is_empty() { String::new() } else { format!("; silent: {}", empty.join(", ")) };
            let mut status = format!("Exported {} stems to {dir}{note}", done.stems.len());
            // ADR 0018 E.4: the hosted inserts and instruments that rendered silent or partly.
            for entry in &done.plugin_issues {
                status.push_str(&format!(" {entry}"));
            }
            status
        }
        Err(e) => e.to_string(),
    });
    app.finish.path_job = None;
    if matches!(app.dialog, Some(Dialog::Bounce)) {
        app.dialog = None;
    }
}

/// The channel count the form's Opus bounce has, for its bitrate presets: 1 for a mono bus,
/// otherwise 2 (the main mix bounces as stereo at least; stems by path use the stereo presets).
fn opus_channels(f: &BounceForm, s: &transit_model::Session) -> usize {
    if f.consolidated || f.by_path || f.source == "main" {
        return 2;
    }
    match s.bus_by_name(&f.source) {
        Some(b) if b.format.channels() == 1 => 1,
        _ => 2,
    }
}

/// The form's Opus bitrate on a bounce request (`bitrate`, kb/s); the lossless formats carry none.
fn add_bitrate(p: &mut Value, f: &BounceForm) {
    if f.format == "opus"
        && let Ok(k) = f.bitrate.trim().parse::<u16>()
    {
        p["bitrate"] = json!(k);
    }
}

/// A row of choices; returns the picked value.
fn choices(ui: &mut egui::Ui, current: &str, items: &[(String, String)], out: &mut Vec<MenuItem>) -> Option<String> {
    choices_with_help(ui, current, items, out, None)
}

/// [`choices`] whose options show the help entry `help` on hover.
fn choices_with_help(
    ui: &mut egui::Ui,
    current: &str,
    items: &[(String, String)],
    out: &mut Vec<MenuItem>,
    help: Option<crate::help::Id>,
) -> Option<String> {
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        for (text, value) in items {
            let b = crate::chrome_pick::option_label(ui, value == current, text);
            if let Some(id) = help {
                crate::help::hover(ui, &b, id);
            }
            out.push(MenuItem::at(ui, text.clone(), value.clone(), b.rect));
            if b.clicked() {
                picked = Some(value.clone());
            }
        }
    });
    picked
}

/// File > Export Audio: the form, then the progress window with Cancel (or Escape).
pub fn bounce_dialog(app: &mut StudioApp, ctx: &egui::Context) {
    // The quit question names the render and stands alone over it; the render runs on meanwhile.
    if matches!(app.dialog, Some(Dialog::QuitRendering { .. })) {
        app.finish.layout.bounce = None;
        return;
    }
    if let Some((bar, of, fraction)) = app.realtime_progress() {
        let mut cancel = crate::modal::escape(ctx, crate::modal::layer_of(egui::Id::new("bounce_realtime")));
        crate::chrome::raw_modal(ctx, egui::Id::new("bounce_realtime")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.label(egui::RichText::new(realtime::progress_text(bar, of)).strong());
            ui.add(egui::ProgressBar::new(fraction));
            ui.label(egui::RichText::new("Playing through the audio device: the synths play live.").color(TOKENS.text_dim));
            ui.horizontal(|ui| {
                let b = ui.button("Cancel");
                app.finish.cancel = crate::arrange::r4(b.rect);
                cancel |= b.clicked();
            });
        });
        if cancel {
            app.cancel_bounce();
            app.dialog = None;
        }
        app.finish.layout.bounce = None;
        return;
    }
    // What a render waits for while the plug-in main thread makes or services its plug-ins (ADR
    // 0018 E.2): "Waiting for <plug-in>: <what the host runs now>".
    let running = match (&app.finish.job, &app.finish.path_job, &app.finish.consolidated_job) {
        _ if app.finish.render.is_some() => app.finish.render.as_ref().map(render_jobs::RenderRun::shown),
        (Some(j), _, _) => Some((j.path().file_name().unwrap_or_default().to_string_lossy().into_owned(), j.progress(), j.waiting_for())),
        (None, Some(j), _) => Some((format!("{} stems", j.files().len()), j.progress(), j.waiting_for())),
        (None, None, Some(j)) => Some(("consolidated tracks".to_string(), j.progress(), None)),
        (None, None, None) => None,
    };
    if let Some((name, progress, waiting)) = running {
        let mut cancel = crate::modal::escape(ctx, crate::modal::layer_of(egui::Id::new("bounce_progress")));
        crate::chrome::raw_modal(ctx, egui::Id::new("bounce_progress")).show(ctx, |ui| {
            ui.set_width(320.0);
            // A stepped render's title says what it does ("Freezing Bass"); exports keep theirs.
            let title = if app.finish.render.is_some() { name.clone() } else { format!("Exporting {name}") };
            ui.label(egui::RichText::new(title).strong());
            ui.add(egui::ProgressBar::new(progress));
            if let Some(waiting) = &waiting {
                ui.label(egui::RichText::new(waiting).color(TOKENS.text_dim));
            }
            ui.horizontal(|ui| {
                let b = ui.button("Cancel");
                app.finish.cancel = crate::arrange::r4(b.rect);
                cancel |= b.clicked();
                ui.label(egui::RichText::new(format!("{:.0}%", progress * 100.0)).color(TOKENS.text_dim));
            });
        });
        if cancel {
            app.cancel_bounce();
        }
        app.finish.layout.bounce = None;
        return;
    }
    let Some(mut f) = app.finish.bounce_form.clone() else {
        app.finish.layout.bounce = None;
        return;
    };
    if let Some(names) = app.finish.external_question.clone() {
        external_question(app, ctx, &names);
        return;
    }
    if app.finish.replace != Replace::No {
        replace_question(app, ctx, &f);
        return;
    }
    let s = app.engine.session_arc();
    let mut lay = BounceLayout::default();
    let (mut go, mut cancel, mut choose) =
        (false, crate::modal::answers(ctx, crate::modal::layer_of(egui::Id::new("bounce_form")), A::DialogCancel), false);
    let path_id = egui::Id::new("bounce_path");
    let resp = crate::chrome::raw_modal(ctx, egui::Id::new("bounce_form")).show(ctx, |ui| {
        ui.set_width(420.0);
        ui.spacing_mut().item_spacing = vec2(crate::theme::SPACE, crate::theme::SPACE);
        ui.label(egui::RichText::new("Export Audio").strong().size(15.0));
        let sel = bounce_range(&s);
        let sel_text = if sel.is_empty() {
            "Selection (none)".to_string()
        } else {
            let a = crate::transport::bars_beats(app, sel.start);
            let b = crate::transport::bars_beats(app, sel.end);
            let what = if s.edit.loop_playback { "Cycle range" } else { "Selection" };
            format!("{what} {} – {}", a.trim(), b.trim())
        };
        if !f.consolidated {
            ui.label(egui::RichText::new("Range").color(TOKENS.text_dim));
            let cur = if f.range == BounceRange::Selection { "selection" } else { "whole" };
            let items = [(sel_text, "selection".to_string()), ("Whole song".to_string(), "whole".to_string())];
            if let Some(v) = choices(ui, cur, &items, &mut lay.ranges) {
                f.range = if v == "selection" { BounceRange::Selection } else { BounceRange::Whole };
            }
        }
        ui.label(egui::RichText::new("Kind").color(TOKENS.text_dim));
        let items = [
            ("Mix".to_string(), "mix".to_string()),
            ("Consolidated tracks".to_string(), "consolidated".to_string()),
            ("Stems by output path".to_string(), "paths".to_string()),
        ];
        let current = if f.consolidated {
            "consolidated"
        } else if f.by_path {
            "paths"
        } else {
            "mix"
        };
        if let Some(v) = choices(ui, current, &items, &mut lay.modes) {
            f.consolidated = v == "consolidated";
            f.by_path = v == "paths";
        }
        if f.by_path {
            ui.label(egui::RichText::new("Output paths").color(TOKENS.text_dim));
            for c in &mut f.paths {
                let label = if c.routed { c.name.clone() } else { format!("{} (nothing routed: renders silence)", c.name) };
                let text = egui::RichText::new(label).color(if c.routed { TOKENS.text } else { TOKENS.text_dim });
                let b = crate::chrome::checkbox(ui, &mut c.checked, text);
                lay.paths.push(MenuItem::at(ui, c.name.clone(), c.name.clone(), b.rect));
            }
        } else if f.consolidated {
            ui.label(
                egui::RichText::new(
                    "Whole session from sample zero; per-track stems include fader/pan and the master chain; MIDI and tempo files included",
                )
                .color(TOKENS.text_dim),
            );
        } else {
            ui.label(egui::RichText::new("Source").color(TOKENS.text_dim));
            let mut items = vec![("Main mix".to_string(), "main".to_string())];
            items.extend(s.busses.iter().map(|b| (crate::mixer::bus_label(&s, b.id), b.name.clone())));
            if let Some(v) = choices(ui, &f.source, &items, &mut lay.sources) {
                f.source = v;
            }
        }
        ui.label(egui::RichText::new("Format").color(TOKENS.text_dim));
        let items: Vec<(String, String)> =
            [("WAV", "wav"), ("AIFF", "aiff"), ("FLAC", "flac"), ("Opus", "opus")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        if let Some(v) = choices_with_help(ui, &f.format, &items, &mut lay.formats, Some(crate::help::Id::BounceFormat)) {
            f.format = v;
        }
        if f.format == "opus" {
            // A lossy codec has no bit depth: its rate is the choice instead (#238).
            let channels = opus_channels(&f, &s);
            let offered = transit_audio_io::opus_bitrates_kbps(channels);
            if !f.bitrate_picked || !offered.iter().any(|k| k.to_string() == f.bitrate) {
                f.bitrate = transit_audio_io::default_opus_kbps(channels).to_string();
                f.bitrate_picked = false;
            }
            let items: Vec<(String, String)> = offered.iter().map(|k| (format!("{k} kb/s"), k.to_string())).collect();
            if let Some(v) = choices_with_help(ui, &f.bitrate, &items, &mut lay.bitrates, Some(crate::help::Id::BounceBitrate)) {
                f.bitrate = v;
                f.bitrate_picked = true;
            }
        } else {
            let items: Vec<(String, String)> =
                [("16-bit", "16"), ("24-bit", "24"), ("32-bit float", "32f")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
            if let Some(v) = choices(ui, &f.bit_depth, &items, &mut lay.depths) {
                f.bit_depth = v;
            }
        }
        if !f.consolidated {
            let n = crate::chrome::checkbox(ui, &mut f.normalize, "Normalize to -0.1 dBFS");
            lay.normalize = crate::arrange::r4(n.rect);
            if f.by_path && f.normalize {
                let items =
                    [("Joint: keep relative levels".to_string(), "joint".to_string()), ("Each file to its own peak".to_string(), "each".to_string())];
                if let Some(v) = choices(ui, if f.joint { "joint" } else { "each" }, &items, &mut lay.norm_modes) {
                    f.joint = v == "joint";
                }
            }
        }
        if f.by_path || f.consolidated {
            let label = if f.consolidated {
                "Folder (files are named after the session and track)"
            } else {
                "Folder (files are named after the session and the path)"
            };
            ui.label(egui::RichText::new(label).color(TOKENS.text_dim));
            ui.horizontal(|ui| {
                let field = crate::chrome::text_field(ui, egui::TextEdit::singleline(&mut f.dir).id(path_id).desired_width(320.0));
                lay.dir = crate::arrange::r4(field.rect);
                let b = ui.button("Choose…");
                lay.choose = crate::arrange::r4(b.rect);
                choose = b.clicked();
            });
        } else {
            ui.label(egui::RichText::new("Destination").color(TOKENS.text_dim));
            ui.horizontal(|ui| {
                let field = crate::chrome::text_field(ui, egui::TextEdit::singleline(&mut f.path).id(path_id).desired_width(320.0));
                lay.path = crate::arrange::r4(field.rect);
                let b = ui.button("Choose…");
                lay.choose = crate::arrange::r4(b.rect);
                choose = b.clicked();
            });
        }
        ui.add_space(crate::theme::SPACE);
        ui.horizontal(|ui| {
            let b = ui.button(format!("Export   {}", label(A::Bounce)));
            lay.ok = crate::arrange::r4(b.rect);
            go = b.clicked();
            let c = ui.button("Cancel");
            lay.cancel = crate::arrange::r4(c.rect);
            cancel |= c.clicked();
        });
    });
    lay.window = crate::arrange::r4(resp.response.rect);
    app.finish.layout.bounce = Some(lay);
    if choose && (f.by_path || f.consolidated) {
        // The host offers a save dialog only: the folder of the file picked is the folder.
        // The dialog starts in the form's folder (#385).
        let name = std::path::Path::new(&f.dir).join(format!("{}_stems", transit_engine::io::sanitize_name(&s.name)));
        if let Some(p) =
            app.os_pick_save(&name.to_string_lossy()).and_then(|p| std::path::Path::new(&p).parent().map(|d| d.to_string_lossy().into_owned()))
        {
            f.dir = p;
        }
    } else if choose {
        let named = fit_extension(std::path::Path::new(&f.path), &f.format);
        // The full path: the dialog starts in the form's folder (#385).
        let name = if named.file_name().is_some() { named } else { named.join("bounce.wav") };
        if let Some(p) = app.os_pick_save(&name.to_string_lossy()) {
            f.path = p;
        }
    }
    app.finish.bounce_form = Some(f);
    if cancel {
        app.cancel_bounce();
    } else if go && app.start_bounce().is_err() {
        // The form stays open; the status line says why.
    }
}

/// "This range has an External Instrument (Model D), which can only render in real time." with the
/// tracks named.
fn external_notice(names: &[String]) -> String {
    let noun = if names.len() == 1 { "an External Instrument" } else { "External Instruments" };
    format!("This range has {noun} ({}), which can only render in real time", names.join(", "))
}

/// What a bounce started without the External Instruments adds to the status line: the tracks
/// left out.
fn left_out_note(engine: &transit_engine::Engine) -> String {
    left_out_note_for(&transit_engine::cmd::external_in_render(engine.session()))
}

fn left_out_note_for(names: &[String]) -> String {
    if names.is_empty() { String::new() } else { format!(" Left out: {} (External Instrument).", names.join(", ")) }
}

/// The External Instrument question in place of the form (ADR 0020 decision 9): "Render without
/// it" leaves the named tracks out explicitly; Cancel (or Escape) goes back to the form with
/// nothing written. Leaving them out is never the default: Enter does not choose it.
fn external_question(app: &mut StudioApp, ctx: &egui::Context, names: &[String]) {
    let (mut realtime, mut without, mut no) = (false, false, false);
    let blocker = app.form_realtime_blocker();
    app.finish.realtime_blocker.clone_from(&blocker);
    let mut form = app.finish.bounce_form.clone();
    crate::chrome::raw_modal(ctx, egui::Id::new("bounce_external")).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.label(egui::RichText::new("External Instrument").strong());
        ui.label(egui::RichText::new(format!("{}.", external_notice(names))).color(TOKENS.text_dim));
        if let Some(f) = form.as_mut() {
            crate::chrome::checkbox(ui, &mut f.realtime_stems, "Also write each External Instrument's return as a stem");
            let unmeasured = blocker.as_deref().is_some_and(|b| b.contains("is not measured")) || f.uncompensated;
            if unmeasured {
                crate::chrome::checkbox(ui, &mut f.uncompensated, "Render uncompensated (its notes land late by the round trip)");
            }
        }
        if let Some(why) = &blocker {
            ui.label(egui::RichText::new(why).color(TOKENS.text_dim));
        }
        ui.add_space(crate::theme::SPACE);
        ui.horizontal(|ui| {
            let r = ui.add_enabled(blocker.is_none(), egui::Button::new("Render in real time"));
            let w = ui.button("Render without hardware (offline, faster)");
            let c = ui.button("Cancel");
            app.finish.realtime_button = crate::arrange::r4(r.rect);
            app.finish.external_buttons = (crate::arrange::r4(w.rect), crate::arrange::r4(c.rect));
            realtime = r.clicked();
            without = w.clicked();
            no = c.clicked();
        });
    });
    if form.is_some() {
        app.finish.bounce_form = form;
    }
    no |= crate::modal::escape(ctx, crate::modal::layer_of(egui::Id::new("bounce_external")));
    if realtime {
        let _ = app.bounce_in_realtime();
    } else if without {
        let _ = app.bounce_without_external();
    } else if no {
        app.finish.external_question = None;
        app.status.set("Export not started");
    }
}

/// "Replace existing file?" in place of the form: Enter replaces, Escape (or Cancel) goes back to
/// the form with nothing written.
fn replace_question(app: &mut StudioApp, ctx: &egui::Context, f: &BounceForm) {
    let path = fit_extension(std::path::Path::new(f.path.trim()), &f.format);
    let folder = f.by_path || f.consolidated;
    let name =
        if folder { "Some of the stem or MIDI files".to_string() } else { path.file_name().unwrap_or_default().to_string_lossy().into_owned() };
    let (mut yes, mut no) = (false, false);
    let enter = crate::modal::answers(ctx, crate::modal::layer_of(egui::Id::new("bounce_replace")), A::DialogConfirm);
    crate::chrome::raw_modal(ctx, egui::Id::new("bounce_replace")).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.label(egui::RichText::new("Replace existing file?").strong());
        ui.label(egui::RichText::new(format!("{name} already {}.", if folder { "exist" } else { "exists" })).color(TOKENS.text_dim));
        ui.add_space(crate::theme::SPACE);
        ui.horizontal(|ui| {
            let r = ui.button("Replace");
            let c = ui.button("Cancel");
            app.finish.replace_buttons = (crate::arrange::r4(r.rect), crate::arrange::r4(c.rect));
            yes = r.clicked() || enter;
            no = c.clicked();
        });
    });
    no |= crate::modal::escape(ctx, crate::modal::layer_of(egui::Id::new("bounce_replace")));
    if yes {
        app.finish.replace = Replace::Yes;
        let _ = app.start_bounce();
    } else if no {
        app.finish.replace = Replace::No;
        app.status.set("Export not started");
    }
}

/// Edit > Undo History: the undo steps, oldest first; a click undoes back to that row.
pub fn history_window(app: &mut StudioApp, ctx: &egui::Context) {
    app.finish.layout.history_open = app.ui.show_history;
    app.finish.layout.history.clear();
    if !app.ui.show_history {
        return;
    }
    let labels = app.engine.undo_history();
    let redo = app.engine.redo_label().map(str::to_string);
    let mut open = true;
    let mut pick = None;
    let mut rows = Vec::new();
    let r = crate::theme::window(ctx, "Undo History")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_size([300.0, 360.0])
        .default_pos(ctx.content_rect().right_top() + vec2(-320.0, 80.0))
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let all = std::iter::once("Opened".to_string()).chain(labels.iter().cloned());
                for (keep, text) in all.enumerate() {
                    let current = keep == labels.len();
                    let b = crate::chrome_pick::choice_label(ui, current, &text);
                    rows.push(HistoryRow { label: text, keep, current, rect: crate::arrange::r4(b.rect) });
                    if b.clicked() && !current {
                        pick = Some(keep);
                    }
                }
                if let Some(r) = &redo {
                    ui.label(egui::RichText::new(format!("Redo: {r}")).color(TOKENS.text_dim));
                }
            });
        });
    if let Some(r) = r {
        app.finish.layout.history_window = crate::arrange::r4(r.response.rect);
    }
    app.finish.layout.history = rows;
    if let Some(keep) = pick {
        app.undo_to(keep);
    }
    if !open {
        app.ui.show_history = false;
    }
}
