//! The audio clip editor (ADR 0056, ADR 0067), step 3a: the Editor tab's audio half, read-only.
//! Double-click an audio clip (or select it and press Ctrl+Alt+K) and the bottom pane's Editor tab
//! shows its file on the session timeline through the clip's mapping: the part that plays bright,
//! the rest of the file dim, the loop brace read-only, the region strip as a display, the bar and
//! source rulers (a click locates), one lane per channel, the playhead, and the header with the
//! file's own format. No property column and no editing control yet (3b, 3c).
//!
//! The Editor follows a single-clip selection while it is open, switching between this view and
//! the piano roll by the clip's kind (ADR 0056 decision 1.4); the two share one pane height
//! (`KeysPrefs::height`, ADR 0067 Decided 1). Zoom, scroll, the open clip and the format answers
//! are view state: never in the session, never undone.

mod draw;
pub use draw::pane;
pub(crate) mod format;
pub(crate) mod geometry;
mod header;
mod keys;
pub(crate) mod view;

pub use keys::shortcuts;

use crate::StudioApp;
use crate::arrange::R4;
use transit_model::{ClipContent, ClipId, Session, SourceId};
use view::View;

/// The pane's least height, the piano roll's (one Editor height, ADR 0067 decision 4.1).
pub const MIN_H: f32 = 160.0;
/// What the empty Editor reads (ADR 0067 decision 6.1).
pub const EMPTY_TEXT: &str = "Double-click a clip, or select one, to edit it here.";

/// A gesture in progress in the pane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gesture {
    /// A vertical drag on the bar ruler zooms about the pointer; sideways it scrolls.
    RulerZoom { spp: f64, anchor: f64, press: egui::Pos2, done: crate::follow::RulerDrag },
    /// The pane's top edge.
    Height { start: f32, press_y: f32 },
}

/// The format answers: one header read per file, keyed by its source and path, so a relinked or
/// replaced file (or another session's source with the same id) is read again.
pub type Probes = transit_audio_io::FormatProbes<(SourceId, String)>;

#[derive(Default)]
pub struct ClipEditorState {
    /// The audio clip shown.
    pub clip: Option<ClipId>,
    /// The Editor is shown with no clip (the Editor tab or Ctrl+Alt+K with nothing to open).
    pub empty: bool,
    /// The pane has the keyboard: after a press inside it, until a press outside or Escape.
    pub active: bool,
    pub view: View,
    /// The view before the last Zoom to Clip, for X.
    pub before_zoom: Option<View>,
    /// Fit the clip on the next frame (a newly shown clip).
    pub fit: bool,
    /// Bring the clip into view at its start on the next frame, the zoom kept (a double-click on
    /// the open clip, ADR 0067 decision 9).
    pub reveal: bool,
    /// Whether the view follows the playhead: not after a move by hand while playing.
    pub hand: crate::follow::Hand,
    pub gesture: Option<Gesture>,
    pub probes: Probes,
    /// When the pane first saw a format read pending (UI time), for the repaint bound (N1).
    pub probe_since: Option<f64>,
    pub layout: Layout,
}

impl std::fmt::Debug for ClipEditorState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipEditorState").field("clip", &self.clip).field("empty", &self.empty).field("view", &self.view).finish_non_exhaustive()
    }
}

/// A lane as last drawn.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct LaneRect {
    pub rect: R4,
    pub label: Option<String>,
    pub name: String,
}

/// One drawn column of the first lane: its x (points), whether it is the region's (bright) or the
/// source's outside it (dim), and its span after the clip gain.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Column {
    pub x: f32,
    pub region: bool,
    pub lo: f32,
    pub hi: f32,
}

/// The audio editor as last drawn (`ui.inspect` reports it; the tests read it).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Layout {
    pub visible: bool,
    pub clip: Option<u64>,
    pub empty: bool,
    pub active: bool,
    pub ppp: f32,
    pub pane: R4,
    pub handle: R4,
    pub header: R4,
    pub tabs: [R4; 3],
    pub chip: Option<R4>,
    /// The name and file line as drawn (elided), and whole (their tooltips and accessible names).
    pub name: String,
    pub name_full: String,
    pub name_rect: Option<R4>,
    pub file: Option<String>,
    pub file_full: String,
    pub file_rect: Option<R4>,
    /// The format part of the file line, and the probe's state (`pending`, `known`, `unknown`,
    /// `missing`, `unsaved`).
    pub format: String,
    pub probe: String,
    /// The pane asks for repaints while a read is pending (only for a bounded time).
    pub probe_repaint: bool,
    pub zoom_button: Option<R4>,
    pub snap: R4,
    pub snap_text: String,
    pub brace: R4,
    pub ruler: R4,
    pub cue: Option<R4>,
    pub cue_hidden: bool,
    pub region_strip: R4,
    pub region_band: Option<R4>,
    pub well: R4,
    pub source_ruler: R4,
    pub lanes: Vec<LaneRect>,
    pub overlaid: bool,
    /// The loop brace's rect and range text, when the clip loops.
    pub loop_brace: Option<(R4, String)>,
    /// Each later cycle's start line's x.
    pub cycle_lines: Vec<f32>,
    pub region_x: (f32, f32),
    /// Every status tag in priority order, the ones drawn and the folded rest.
    pub tags: Vec<String>,
    pub tags_drawn: Vec<(String, R4)>,
    pub tags_folded: Vec<String>,
    pub fold_tag: Option<R4>,
    /// The well's accessible name: `Waveform` and every tag in priority order.
    pub well_name: String,
    pub missing: Option<String>,
    pub hatched: bool,
    /// The waveform is drawn as a line through the samples (sample zoom).
    pub polyline: bool,
    /// The waveform waits for the source's peaks.
    pub analyzing: bool,
    #[serde(skip)]
    pub columns: Vec<Column>,
    /// The region's ink (`text.muted`, at 40 percent on a muted clip).
    pub region_ink: [u8; 4],
    /// The Snap menu's and Zoom to Clip's widget ids (the Tab stops 3a has).
    #[serde(skip)]
    pub snap_id: Option<egui::Id>,
    #[serde(skip)]
    pub zoom_id: Option<egui::Id>,
    pub bar_labels: Vec<(i64, f32)>,
    pub beat_ticks: usize,
    pub source_labels: Vec<(String, f32)>,
    /// The playhead's x when drawn, and whether it moves (playing, not muted, track active).
    pub playhead: Option<f32>,
    /// The second, dimmer playhead's x: the playing position itself, while it is in a loop repeat
    /// on screen (`playhead` is then its place in the cycle being edited).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playhead_repeat: Option<f32>,
    pub playhead_moving: bool,
    pub view: View,
    pub zoom_limits: (f64, f64),
    pub caption: Option<R4>,
}

/// Whether `clip` is an audio clip of `s`.
pub fn is_audio(s: &Session, clip: ClipId) -> bool {
    s.find_clip(clip).is_some_and(|(_, c)| matches!(c.content, ClipContent::Audio { .. }))
}

impl StudioApp {
    /// The Editor tab shows the audio editor (an audio clip, or the empty Editor).
    pub fn audio_editor_shown(&self) -> bool {
        self.ui.keys.show && !self.ui.mixer_full && self.keys.clip.is_none() && (self.clip_editor.clip.is_some() || self.clip_editor.empty)
    }

    /// The Editor tab is shown, with either half.
    pub fn editor_shown(&self) -> bool {
        self.keys_shown() || self.audio_editor_shown()
    }

    /// Opens `clip` in the Editor: the piano roll for MIDI, the audio editor for audio.
    pub fn open_clip(&mut self, clip: ClipId) -> bool {
        if is_audio(self.engine.session(), clip) {
            return self.open_audio_clip(clip);
        }
        let opened = self.open_keys(clip);
        if opened {
            self.clip_editor.empty = false;
        }
        opened
    }

    /// Shows the audio clip `clip` in the Editor (view state only). Opening the clip already shown
    /// brings it back into view at its start with the zoom kept (ADR 0067 decision 9).
    pub fn open_audio_clip(&mut self, clip: ClipId) -> bool {
        if !is_audio(self.engine.session(), clip) {
            return false;
        }
        if self.keys.clip.is_some() {
            // The piano roll gives the Editor tab up: the MIDI half lets go of its clips.
            self.close_keys();
            self.keys.clip = None;
            self.keys.others.clear();
        }
        let e = &mut self.clip_editor;
        if e.clip == Some(clip) && !e.empty {
            e.reveal = true;
        } else {
            e.fit = true;
            e.before_zoom = None;
        }
        e.clip = Some(clip);
        e.empty = false;
        e.active = true;
        e.gesture = None;
        self.ui.keys.show = true;
        true
    }

    /// Hides the Editor; the panes shown before it come back and the keyboard returns to the
    /// arrangement (ADR 0056 decision 1.6).
    pub fn close_clip_editor(&mut self) {
        if self.keys_shown() {
            self.close_keys();
        }
        self.ui.keys.show = false;
        let e = &mut self.clip_editor;
        e.empty = false;
        e.active = false;
        e.gesture = None;
    }

    /// Ctrl+Alt+K and the Editor tab: show or hide the Editor. Shown, it opens the selected clip,
    /// MIDI or audio (several selected MIDI clips together, #329), else the clip open last, else
    /// the empty Editor.
    pub fn toggle_clip_editor(&mut self) {
        if self.editor_shown() {
            self.close_clip_editor();
            return;
        }
        let s = self.engine.session();
        let selected: Vec<ClipId> = s.edit.selected_clips.iter().copied().filter(|c| s.find_clip(*c).is_some()).collect();
        let midi = |c: &ClipId| s.find_clip(*c).is_some_and(|(_, c)| matches!(c.content, ClipContent::Midi { .. }));
        let open_midi = self.keys.clip.is_some_and(|c| midi(&c));
        let open_audio = self.clip_editor.clip.filter(|c| is_audio(s, *c));
        match selected.as_slice() {
            [one] if is_audio(s, *one) => {
                let one = *one;
                self.open_audio_clip(one);
            }
            _ if selected.iter().any(midi) || open_midi => {
                self.clip_editor.empty = false;
                self.toggle_keys();
            }
            _ => match open_audio {
                Some(c) => {
                    self.open_audio_clip(c);
                }
                None => {
                    self.clip_editor.clip = None;
                    self.clip_editor.empty = true;
                    self.clip_editor.active = true;
                    self.ui.keys.show = true;
                }
            },
        }
    }

    /// A click selected exactly `clip`: while the Editor is open it shows that clip, by its kind
    /// (ADR 0056 decision 1.4). A MIDI clip already open among several comes to the front and the
    /// group stays. Neither editor takes the keyboard on a follow.
    pub fn editor_follow(&mut self, clip: ClipId) {
        if !self.editor_shown() {
            return;
        }
        let s = self.engine.session();
        if s.edit.selected_clips.as_slice() != [clip] {
            return;
        }
        if is_audio(s, clip) {
            if self.clip_editor.clip != Some(clip) || !self.audio_editor_shown() || self.clip_editor.empty {
                self.clip_editor.clip = None;
                self.open_audio_clip(clip);
            }
        } else if self.keys_shown() {
            self.keys_follow(clip);
        } else {
            self.clip_editor.empty = false;
            self.open_keys(clip);
        }
        // The content follows, the keyboard does not: the click was in the arrangement, which
        // keeps its keys (ADR 0067 decision 7.1, "leave the editor: click the arrangement"). The
        // open paths hand an editor the keyboard for a double-click or Ctrl+Alt+K; a follow takes
        // it back here, after them.
        self.clip_editor.active = false;
        self.keys.active = false;
    }
}

/// The file name of a source's path (its last component), or its name when it has no path.
pub fn file_name(src: &transit_model::Source) -> String {
    let path = src.path.replace('\\', "/");
    path.rsplit('/').next().filter(|n| !n.is_empty()).map_or_else(|| src.name.clone(), str::to_string)
}

/// The full path a source's file is read from: an absolute path as stored, a relative one joined to
/// the session folder.
pub fn source_path(app: &StudioApp, src: &transit_model::Source) -> Option<String> {
    let s = app.engine.session();
    let folder =
        s.folder.clone().or_else(|| app.engine.path.as_deref().and_then(|p| std::path::Path::new(p).parent().map(std::path::Path::to_path_buf)));
    transit_model::sampler_portable::sample_path(src, folder.as_deref())
}

#[cfg(test)]
mod format_tests;
#[cfg(test)]
mod geometry_tests;
#[cfg(test)]
mod hand_tests;
#[cfg(test)]
mod loop_tests;
#[cfg(test)]
mod rig;
#[cfg(test)]
mod states_tests;
#[cfg(test)]
mod ui_tests;
#[cfg(test)]
mod view_tests;
