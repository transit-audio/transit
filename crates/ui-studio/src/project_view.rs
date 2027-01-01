//! How each session looked when it was last open on this machine, so it opens the same way:
//! the focused and selected tracks, the zoom, both scroll positions, the collapsed groups and the
//! tracks that were record-armed (`ui.json` `project_views`, by session file).
//!
//! The session file holds a view of its own (`edit.zoom`, `edit.selected_tracks`), written by a
//! save only: selecting or zooming never makes a session modified, so a quit without saving
//! loses it, and the focused track and the vertical scroll are not in the file at all. This view
//! is kept every frame with the preferences instead (saved every two seconds when it changes, and
//! when closing), per machine, never in the document or its undo history.
//!
//! It is used only while the file is the one it was taken from: each view carries the file's
//! modification time as this machine last opened or saved it. A file written since (on another
//! machine, by another program) opens with its own view. Track ids that are gone are dropped.
//!
//! Record arm is runtime state and is never restored by itself
//! ([ADR 0011](../../../docs/adr/0011-record-arm-and-input-monitor-are-runtime-state.md)): opening
//! a session never opens an input. The tracks that were armed are remembered, the status line
//! says so, and Track > Re-arm Tracks (`mix.rearm`) arms them again, one explicit action.

use crate::StudioApp;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use transit_model::TrackId;
use transit_time::Samples;

/// The most sessions whose view is kept: twice what Open Recent lists.
pub const MAX_VIEWS: usize = 2 * crate::recent::MAX_RECENT;

/// One session's view (see the module docs).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ProjectView {
    /// The session file, absolute.
    pub path: PathBuf,
    /// The file's modification time (milliseconds since the Unix epoch) when this machine last
    /// opened or saved it; 0: unknown, and the view is not used.
    pub file_modified: u64,
    /// The focused track: the one the device chain shows and the headers highlight.
    pub focus_track: Option<TrackId>,
    pub selected_tracks: Vec<TrackId>,
    /// The arrangement's zoom (samples per point) and its left edge.
    pub samples_per_px: f64,
    pub scroll: Samples,
    /// The track rows' vertical scroll, in points.
    pub vscroll: f32,
    /// Collapsed groups.
    pub collapsed: Vec<TrackId>,
    /// The tracks record-armed when the session was last open: offered again, never armed by an open.
    pub armed: Vec<TrackId>,
}

impl Default for ProjectView {
    fn default() -> Self {
        ProjectView {
            path: PathBuf::new(),
            file_modified: 0,
            focus_track: None,
            selected_tracks: Vec::new(),
            samples_per_px: transit_model::ZoomState::default().samples_per_px,
            scroll: 0,
            vscroll: 0.0,
            collapsed: Vec::new(),
            armed: Vec::new(),
        }
    }
}

/// The app's side: which session's view the interface shows, the view waiting for an open's
/// reset, and the tracks Re-arm Tracks would arm.
#[derive(Debug, Default)]
pub struct State {
    /// The session file the current view belongs to; None while an open has not reset the view
    /// yet, and for a session with no file. Only this session's view is kept.
    showing: Option<PathBuf>,
    /// The open file's modification time as last opened or saved here.
    file_modified: u64,
    /// What the next view reset applies: the view saved for the file just opened.
    pending: Option<ProjectView>,
    /// Tracks that were armed when the session was last open, until they are armed again or any
    /// arm changes.
    pub rearm: Vec<TrackId>,
}

/// A file's modification time in milliseconds since the Unix epoch; 0 when it cannot be read.
pub fn file_modified(path: &Path) -> u64 {
    let Ok(at) = std::fs::metadata(path).and_then(|m| m.modified()) else { return 0 };
    at.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

impl crate::UiState {
    /// The view kept for `path`.
    pub fn project_view(&self, path: &Path) -> Option<&ProjectView> {
        let path = absolute(path);
        self.project_views.iter().find(|v| crate::recent::same(&v.path, &path))
    }

    /// Keeps `view` as the one for its path, first: the list runs from the session open last, and
    /// the one open longest ago goes past [`MAX_VIEWS`]. Called every frame, so an unchanged view
    /// already first changes nothing.
    pub fn keep_project_view(&mut self, view: ProjectView) {
        match self.project_views.iter().position(|v| crate::recent::same(&v.path, &view.path)) {
            Some(0) => {
                if self.project_views[0] != view {
                    self.project_views[0] = view;
                }
            }
            Some(i) => {
                self.project_views.remove(i);
                self.project_views.insert(0, view);
            }
            None => {
                self.project_views.insert(0, view);
                self.project_views.truncate(MAX_VIEWS);
            }
        }
    }
}

impl StudioApp {
    /// The session file of the open session, absolute, unless it is one of our own autosaves.
    fn view_path(&self) -> Option<PathBuf> {
        let abs = absolute(Path::new(self.engine.path.as_deref()?));
        (!self.autosave_dir.as_deref().is_some_and(|dir| abs.starts_with(dir))).then_some(abs)
    }

    /// After a command that replaced the session succeeded: stop keeping the old view and hold the
    /// new file's (when it is still the file it was taken from) for the view reset that follows.
    pub(crate) fn project_view_replaced(&mut self) {
        self.project_view.showing = None;
        self.project_view.rearm.clear();
        let path = self.view_path();
        self.project_view.file_modified = path.as_deref().map_or(0, file_modified);
        let fresh = |v: &&ProjectView| v.file_modified != 0 && v.file_modified == self.project_view.file_modified;
        self.project_view.pending = path.and_then(|p| self.ui.project_view(&p).filter(fresh).cloned());
    }

    /// After a save: the file now on disk carries the view (Save As names a new file).
    pub(crate) fn project_view_saved(&mut self) {
        let path = self.view_path();
        self.project_view.file_modified = path.as_deref().map_or(0, file_modified);
        if self.project_view.pending.is_none() {
            self.project_view.showing = path;
        }
    }

    /// The end of the view reset (ADR 0062's ResetSession): the held view is applied, and from now
    /// on the view kept is this session's.
    pub(crate) fn project_view_reset(&mut self) {
        match self.project_view.pending.take() {
            Some(view) => self.apply_project_view(&view),
            // A session never seen here starts at its top, not at the last one's scroll.
            None => self.arrange.vscroll = 0.0,
        }
        self.project_view.showing = self.view_path();
    }

    fn apply_project_view(&mut self, view: &ProjectView) {
        let s = self.engine.session_arc();
        let here = |t: &TrackId| s.track(*t).is_some();
        self.ui.focus_track = view.focus_track.filter(here);
        let selected: Vec<u64> = view.selected_tracks.iter().filter(|t| here(t)).map(|t| t.0).collect();
        if !selected.is_empty() {
            // A selection command, never an undo step or a modification.
            let _ = self.engine.execute("edit.select", &json!({"tracks": selected, "exact": true}));
        }
        if view.samples_per_px.is_finite() && view.samples_per_px > 0.0 {
            let zoom = self.engine.zoom_mut();
            zoom.samples_per_px = view.samples_per_px;
            zoom.scroll = view.scroll;
        }
        self.arrange.vscroll = if view.vscroll.is_finite() { view.vscroll.max(0.0) } else { 0.0 };
        self.ui.collapsed = view.collapsed.iter().copied().filter(|t| s.track(*t).is_some_and(transit_model::Track::is_folder)).collect();
        self.project_view.rearm = view.armed.iter().copied().filter(|t| s.track(*t).is_some_and(transit_model::Track::arm_changeable)).collect();
        if !self.project_view.rearm.is_empty() {
            let n = self.project_view.rearm.len();
            let tracks = if n == 1 { "1 track was".to_string() } else { format!("{n} tracks were") };
            let said = format!("{tracks} record-armed when this session was last open: Track > Re-arm Tracks arms them again.");
            // After what the open itself said (load notes), not in its place.
            let before = self.status.message().map(|m| m.text.clone());
            self.status.set(crate::status::together(before.into_iter().chain(std::iter::once(said))));
        }
    }

    /// Once a frame: the view of the open session as it is now, into the preferences.
    pub(crate) fn keep_project_view(&mut self) {
        let Some(path) = self.project_view.showing.clone() else { return };
        let s = self.engine.session_arc();
        let mut armed: Vec<TrackId> = s.tracks.iter().filter(|t| t.mixer.record_arm).map(|t| t.id).collect();
        // The remembered arms stand until any arm changes.
        if armed.is_empty() {
            armed.clone_from(&self.project_view.rearm);
        } else {
            self.project_view.rearm.clear();
        }
        let view = ProjectView {
            path,
            file_modified: self.project_view.file_modified,
            focus_track: self.ui.focus_track,
            selected_tracks: s.edit.selected_tracks.clone(),
            samples_per_px: s.edit.zoom.samples_per_px,
            scroll: s.edit.zoom.scroll,
            vscroll: self.arrange.vscroll,
            collapsed: self.ui.collapsed.clone(),
            armed,
        };
        self.ui.keep_project_view(view);
    }

    /// `mix.rearm`: Track > Re-arm Tracks, the tracks armed when the session was last open.
    pub(crate) fn rearm_tracks(&mut self) -> Result<Value, String> {
        let tracks: Vec<u64> = self.project_view.rearm.iter().map(|t| t.0).collect();
        if tracks.is_empty() {
            return Err("No tracks to re-arm: none were armed when this session was last open.".into());
        }
        let v = self.run("mix.record_arm", json!({"tracks": tracks, "value": true}))?;
        self.project_view.rearm.clear();
        Ok(json!({"armed": tracks, "result": v}))
    }
}
