//! The session: the whole document.

use crate::clip::{bound, bound_sequence};
use crate::{
    Bus, BusId, ChannelFormat, Clip, ClipId, Group, GroupId, MarkerId, MarkerKind, MemoryLocation, OutputPath, Source, SourceId, SourcePool,
    TRACK_COLORS, Track, TrackId, TrackKind,
};
use transit_time::{FrameRate, GridValue, Range, SampleRate, Samples, TempoMap, TimeFormat};

/// Native session file extension.
pub const SESSION_EXTENSION: &str = "transit";

/// Extension of a session bundle: one zip holding a `.transit` session and its `Audio Files/`.
pub const BUNDLE_EXTENSION: &str = "transitz";

/// True when `path` names a session file (`.transit`).
pub fn is_session_file(path: &std::path::Path) -> bool {
    path.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case(SESSION_EXTENSION))
}

/// `EditState::values` key holding the feet+frames reading of sample 0, in frames.
pub const FEET_FRAMES_START: &str = "feet_frames.start";

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SessionError {
    #[error("not a transit session: {0}")]
    Format(String),
    /// A file that is a transit session (it has a `format_version` this build knows and the tracks of
    /// one) whose fields this build cannot read: most likely another build saved it (#719).
    /// The parser's detail is for the log ([`SessionError::detail`]), not the sentence.
    #[error(
        "this file is a transit session (format version {version}) that this build cannot read: it may have been saved by a different build of transit. Open it with the build that saved it."
    )]
    OtherBuild { version: u32, detail: String },
    #[error("{}", newer_build_text(*.0))]
    Version(u32),
    /// A `format_version` below the first one any build wrote (always 1, never 0): not a format
    /// this build knows (#719).
    #[error(
        "this file says format version {0}, which is not a format this build knows: transit sessions start at format version 1. The file may be damaged or not a transit session; open a copy saved by transit."
    )]
    UnknownVersion(u32),
    #[error("{0}")]
    Invalid(String),
}

/// The refusal for a session saved with a `format_version` newer than this build reads (#719).
fn newer_build_text(version: u32) -> String {
    format!(
        "this file was saved by a newer transit (format version {version}); this build reads up to format version {}. Open it with that newer build, or update transit.",
        Session::FORMAT_VERSION
    )
}

impl SessionError {
    /// What the parser said when a session could not be read (kept out of the message the user
    /// sees; the caller logs it so a bug report still has it).
    pub fn detail(&self) -> Option<&str> {
        match self {
            SessionError::OtherBuild { detail, .. } => Some(detail),
            _ => None,
        }
    }
}

/// Session bit depth for recording/rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum BitDepthSetting {
    Int16,
    #[default]
    Int24,
    Float32,
}

/// Edit modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum EditMode {
    Shuffle,
    #[default]
    Slip,
    Spot,
    Grid,
    /// Relative grid: moves keep their offset from the grid.
    GridRelative,
}

impl EditMode {
    pub fn label(self) -> &'static str {
        match self {
            EditMode::Shuffle => "SHUFFLE",
            EditMode::Slip => "SLIP",
            EditMode::Spot => "SPOT",
            EditMode::Grid => "GRID",
            EditMode::GridRelative => "REL GRID",
        }
    }
    pub fn from_id(s: &str) -> Option<EditMode> {
        match s.to_ascii_lowercase().as_str() {
            "shuffle" => Some(EditMode::Shuffle),
            "slip" => Some(EditMode::Slip),
            "spot" => Some(EditMode::Spot),
            "grid" | "absolute_grid" => Some(EditMode::Grid),
            "relative_grid" | "rel_grid" | "grid_relative" => Some(EditMode::GridRelative),
            _ => None,
        }
    }
    pub fn is_grid(self) -> bool {
        matches!(self, EditMode::Grid | EditMode::GridRelative)
    }
}

/// Edit tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum Tool {
    Zoom,
    Trim,
    #[default]
    Selector,
    Grabber,
    Scrubber,
    Pencil,
    Smart,
}

impl Tool {
    pub const ALL: [Tool; 7] = [Tool::Zoom, Tool::Trim, Tool::Selector, Tool::Grabber, Tool::Scrubber, Tool::Pencil, Tool::Smart];
    pub fn id(self) -> &'static str {
        match self {
            Tool::Zoom => "zoom",
            Tool::Trim => "trim",
            Tool::Selector => "selector",
            Tool::Grabber => "grabber",
            Tool::Scrubber => "scrubber",
            Tool::Pencil => "pencil",
            Tool::Smart => "smart",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Tool::Zoom => "Zoomer",
            Tool::Trim => "Trim",
            Tool::Selector => "Selector",
            Tool::Grabber => "Grabber",
            Tool::Scrubber => "Scrubber",
            Tool::Pencil => "Pencil",
            Tool::Smart => "Smart Tool",
        }
    }
    pub fn from_id(s: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|t| t.id() == s.to_ascii_lowercase())
    }
    /// F-key shortcut (F5..F10) like the incumbent.
    pub fn fkey(self) -> Option<&'static str> {
        match self {
            Tool::Zoom => Some("F5"),
            Tool::Trim => Some("F6"),
            Tool::Selector => Some("F7"),
            Tool::Grabber => Some("F8"),
            Tool::Scrubber => Some("F9"),
            Tool::Pencil => Some("F10"),
            Tool::Smart => None,
        }
    }
}

/// Horizontal zoom + scroll.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ZoomState {
    /// Samples per pixel (point).
    pub samples_per_px: f64,
    /// Left edge of the visible timeline.
    pub scroll: Samples,
    /// Waveform vertical zoom factor.
    pub waveform_zoom: f32,
    /// Zoom preset memories 1..5.
    pub presets: [f64; 5],
}

impl Default for ZoomState {
    fn default() -> Self {
        ZoomState { samples_per_px: 1024.0, scroll: 0, waveform_zoom: 1.0, presets: [64.0, 256.0, 1024.0, 4096.0, 16384.0] }
    }
}

/// The view Zoom Toggle goes back to.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ZoomToggle {
    pub samples_per_px: f64,
    pub scroll: Samples,
    pub heights: Vec<(TrackId, crate::TrackHeight)>,
}

/// Edit-window state saved with the session (selection, tools, modes, view settings).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EditState {
    pub tool: Tool,
    pub edit_mode: EditMode,
    /// The edit selection (a point = insertion position).
    pub selection: Range,
    /// Tracks in the edit selection.
    pub selected_tracks: Vec<TrackId>,
    /// Clips explicitly selected (Grabber selection).
    #[serde(default)]
    pub selected_clips: Vec<ClipId>,
    /// Audio files selected in the Clip List.
    #[serde(default)]
    pub selected_sources: Vec<SourceId>,
    /// Playhead position when stopped.
    pub playhead: Samples,
    pub grid: GridValue,
    pub nudge: GridValue,
    #[serde(default = "yes")]
    pub grid_lines: bool,
    /// Draw the bar and beat lines over audio and MIDI clip bodies too (#302). View state; an
    /// older build ignores it. Off is not written, so a session that never used it saves byte for
    /// byte as before; off keeps the lines in empty lane space only.
    #[serde(default, skip_serializing_if = "is_false")]
    pub grid_over_clips: bool,
    pub main_counter: TimeFormat,
    pub sub_counter: Option<TimeFormat>,
    pub zoom: ZoomState,
    /// Set while Zoom Toggle is on.
    pub zoom_toggle: Option<ZoomToggle>,
    /// Visible rulers.
    pub rulers: Vec<String>,
    pub link_timeline_edit: bool,
    pub link_track_edit: bool,
    pub insertion_follows_playback: bool,
    pub loop_playback: bool,
    /// The loop region the arrangement's loop strip edits; empty = none (the cycle then follows
    /// the edit selection, as before). `loop_playback` is the on/off switch for both.
    #[serde(default)]
    pub loop_range: Range,
    pub pre_post_roll: bool,
    pub pre_roll: Samples,
    pub post_roll: Samples,
    pub tab_to_transient: bool,
    pub automation_follows_edit: bool,
    pub markers_follow_edit: bool,
    pub layered_editing: bool,
    pub mirrored_midi: bool,
    pub click: bool,
    pub countoff: bool,
    pub countoff_bars: u32,
    pub midi_merge: bool,
    pub record_mode: String,
    /// The removed Loop Record option, written as `false` so v0.2.0 (which requires the field) can
    /// still open our sessions, and never read back. Remove after v0.4.0 (ADR 0026).
    #[serde(default, skip_deserializing)]
    pub loop_record: bool,
    pub quickpunch: bool,
    pub scrolling: String,
    pub solo_mode: String,
    pub pre_fader_metering: bool,
    pub delay_compensation: bool,
    pub keyboard_focus: String,
    /// Timeline selection when it is unlinked from the edit selection.
    pub timeline_selection: Range,
    /// Generic on/off view and option flags keyed by id (e.g. `view.clip.name`, `waveform.rectified`,
    /// `options.midi_thru`). Saved with the session so every view setting persists.
    #[serde(default)]
    pub flags: std::collections::BTreeSet<String>,
    /// Numeric settings keyed by id (e.g. `click.volume_db`, `engine.buffer_size`).
    #[serde(default)]
    pub values: std::collections::BTreeMap<String, f64>,
}

/// How an open says a recorded take was never placed (#192), before the take's entry.
pub const UNPLACED_NOTE: &str = "a recorded take was never placed in this session:";

impl EditState {
    /// The range Cycle plays and records: the loop region when one is set, else the selection.
    ///
    /// Turning Cycle on (`options.loop_playback`) with no loop region makes one, so the fallback
    /// only serves a session that arrives in that state (an older file, or a cleared region while
    /// Cycle stays on). The new region is the time selection when it is non-empty, else four bars
    /// from the bar containing the playhead (cut at the end of the content when that lies ahead of
    /// the start). It lands in the same undo step as the switch. Turning Cycle off leaves the
    /// region in place, so the next toggle reuses it.
    pub fn cycle_range(&self) -> Range {
        if self.loop_range.is_empty() { self.selection } else { self.loop_range }
    }
    pub fn flag(&self, id: &str) -> bool {
        self.flags.contains(id)
    }
    pub fn set_flag(&mut self, id: &str, on: bool) {
        if on {
            self.flags.insert(id.to_string());
        } else {
            self.flags.remove(id);
        }
    }
    pub fn value(&self, id: &str, default: f64) -> f64 {
        self.values.get(id).copied().filter(|v| v.is_finite()).unwrap_or(default)
    }
}

fn yes() -> bool {
    true
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for EditState {
    fn default() -> Self {
        EditState {
            tool: Tool::Smart,
            edit_mode: EditMode::Slip,
            selection: Range::default(),
            selected_tracks: Vec::new(),
            selected_clips: Vec::new(),
            selected_sources: Vec::new(),
            playhead: 0,
            grid: GridValue::default(),
            nudge: GridValue::Seconds(1.0),
            grid_lines: true,
            grid_over_clips: false,
            main_counter: TimeFormat::MinSecs,
            sub_counter: Some(TimeFormat::Samples),
            zoom: ZoomState::default(),
            zoom_toggle: None,
            rulers: vec!["bars_beats".into(), "min_secs".into(), "tempo".into(), "meter".into(), "markers".into()],
            link_timeline_edit: true,
            link_track_edit: false,
            insertion_follows_playback: false,
            loop_playback: false,
            loop_range: Range::default(),
            pre_post_roll: false,
            pre_roll: 96_000,
            post_roll: 96_000,
            tab_to_transient: false,
            automation_follows_edit: true,
            markers_follow_edit: false,
            layered_editing: false,
            mirrored_midi: false,
            click: false,
            countoff: false,
            countoff_bars: 2,
            midi_merge: false,
            record_mode: "normal".into(),
            loop_record: false,
            quickpunch: false,
            scrolling: "page".into(),
            solo_mode: "sip".into(),
            pre_fader_metering: false,
            delay_compensation: true,
            keyboard_focus: "commands".into(),
            timeline_selection: Range::default(),
            flags: ["view.clip.name", "view.clip.gain_line", "waveform.peak", "view.clip.overlap_shadows", "view.marker.ruler_lines"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            values: std::collections::BTreeMap::new(),
        }
    }
}

/// The identity of a session document (ADR 0039 amendment 2026-12-08, O.4.6): 128 random bits,
/// written as 32 lowercase hexadecimal digits. Two documents are the same document only when their
/// identities are equal; nothing derives a time, a place or an order from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionId(u128);

impl SessionId {
    /// The identity whose 128 bits are `bits` (a random mint's, or a test's).
    pub const fn from_bits(bits: u128) -> SessionId {
        SessionId(bits)
    }

    /// The identity written as `text`: exactly 32 lowercase hexadecimal digits, nothing else.
    pub fn from_text(text: &str) -> Option<SessionId> {
        let lower = |c: u8| c.is_ascii_digit() || (b'a'..=b'f').contains(&c);
        (text.len() == 32 && text.bytes().all(lower)).then(|| u128::from_str_radix(text, 16).ok().map(SessionId)).flatten()
    }
}

impl std::fmt::Display for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

impl serde::Serialize for SessionId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for SessionId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <String as serde::Deserialize>::deserialize(deserializer)?;
        SessionId::from_text(&text).ok_or_else(|| serde::de::Error::custom("a session identity is 32 lowercase hexadecimal digits"))
    }
}

/// The document.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Session {
    pub format_version: u32,
    pub name: String,
    pub sample_rate: SampleRate,
    pub bit_depth: BitDepthSetting,
    pub frame_rate: FrameRate,
    /// Timecode of sample 0 (session start), as a sample count.
    pub timecode_start: Samples,
    pub tempo: TempoMap,
    #[serde(default)]
    pub key_signatures: Vec<(Samples, String)>,
    pub tracks: Vec<Track>,
    pub sources: Vec<Source>,
    pub busses: Vec<Bus>,
    pub outputs: Vec<OutputPath>,
    pub markers: Vec<MemoryLocation>,
    pub groups: Vec<Group>,
    pub edit: EditState,
    pub next_id: u64,
    #[serde(default)]
    pub comments: String,
    /// Touch return time in milliseconds (0..=2000), saved with the project.
    #[serde(default = "Session::default_touch_return_ms", skip_serializing_if = "Session::is_default_touch_return_ms")]
    pub touch_return_ms: u16,
    /// Original MIDI performances keyed by clip id (Event › MIDI Operations › Restore/Flatten
    /// Performance). Independent of undo so a restore survives later edits.
    #[serde(default)]
    pub midi_originals: std::collections::BTreeMap<u64, transit_midi::Sequence>,
    /// MIDI Learn mappings saved with this session (ADR 0028). Old files have none.
    #[serde(default, skip_serializing_if = "crate::MappingSet::is_empty")]
    pub midi_mappings: crate::MappingSet,
    /// Recorded takes the engine could not place (a take over the decode limit, #192): each entry
    /// names the file kept on disk and what it holds. Saved, so a reopen can find the file; shown
    /// as a load note and in the diagnostics report.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unplaced_takes: Vec<crate::UnplacedTake>,
    /// The kept passes placed in this document (ADR 0039 amendment, A.4): the positive mark that
    /// a pass is placed. Absence of its pending entries alone never marks a pass placed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub placed_passes: Vec<crate::PassId>,
    /// The document's identity (ADR 0039 amendment 2026-12-08, O.4.6): given when a document is
    /// created or loaded without one, renewed by Save As and in a Save Session Copy In copy, never
    /// in a template. It is not an edit: undo and redo keep the current one. Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<SessionId>,
    #[serde(skip)]
    pub pool: SourcePool,
    /// The folder relative source paths point into: where the session was opened or last saved.
    #[serde(skip)]
    pub folder: Option<std::path::PathBuf>,
    /// Notes from loading: features the file needs that this build does not know ([`Session::KNOWN_NEEDS`]).
    /// Shown to the user once; never saved.
    #[serde(skip)]
    pub load_notes: Vec<String>,
    /// Runtime state: the automation write pass step this snapshot carries (0: none). Each step
    /// that names lanes in `Mixer::writing` takes a new number, and the mix reports, at the first
    /// sample it renders under a snapshot with a new number, each named lane's read position there
    /// (ADR 0058, amendment 2026-12-10, P.8). Never saved.
    #[serde(skip)]
    pub write_serial: u64,
    /// Runtime state: the running write pass's floor, the render ordinal of the heard sample where
    /// the pass began (ADR 0072 section 4.2; 0 before the heard position or with no pass). The mix
    /// flags a report whose read lies below it and reports a named lane's first read at it (ADR
    /// 0058 P.8). Never saved.
    #[serde(skip)]
    pub write_floor: i64,
}

impl Default for Session {
    fn default() -> Self {
        Session::new("Untitled", SampleRate::HZ_48000)
    }
}

impl Session {
    /// Whether the capture stream has a reason to be open: a track is monitoring its input or
    /// armed, or an External Instrument has a return path (ADR 0020 decision 2: the return is the
    /// track's output and is heard armed or not, with or without the transport).
    #[must_use]
    pub fn needs_live_input(&self) -> bool {
        self.tracks.iter().any(|t| t.mixer.input_monitor || t.mixer.record_arm || t.external_instrument().is_some_and(|e| !e.ret.is_empty()))
    }

    pub const FORMAT_VERSION: u32 = 1;

    pub const MAX_TOUCH_RETURN_MS: u16 = 2000;

    pub const fn default_touch_return_ms() -> u16 {
        200
    }

    fn is_default_touch_return_ms(ms: &u16) -> bool {
        *ms == Self::default_touch_return_ms()
    }

    /// Features a file can list under `needs` (see [`Session::to_json`]) that this build understands.
    pub const KNOWN_NEEDS: [&'static str; 13] = [
        "audio_pre_count",
        "clip_anchor",
        "clip_loop",
        "clip_scale_mode",
        "device_pages",
        "hosted_midi_effects",
        "midi_hidden_notes",
        "midi_routes",
        "placement",
        "plugin_outputs",
        "pre_count",
        "sampler_patch",
        "sampler_slicing_modes",
    ];

    /// The `needs` entries this session's content requires: a reader that does not know one would
    /// silently drop or misplay it. Empty for a session that uses none.
    pub fn needs(&self) -> Vec<&'static str> {
        let mut needs = Vec::new();
        // ADR 0052 decision 18.9: an audio clip before bar 1, on any playlist; an older build that
        // knows the zone only for MIDI lifts it to bar 1 when it is moved, offset unchanged.
        if self.all_clips().any(|c| c.is_audio() && c.start < 0) {
            needs.push("audio_pre_count");
        }
        // ADR 0056 decision 5.7: a clip re-anchored by a split or start trim at a rate other than 1
        // (#554); an older build reads its offset at the clip's start, the wrong part of the file.
        if self.all_clips().any(|c| c.anchor() != 0) {
            needs.push("clip_anchor");
        }
        if self.tracks.iter().any(|t| t.playlists.iter().any(|p| p.clips.iter().any(|c| c.looping.is_some()))) {
            needs.push("clip_loop");
        }
        if self.all_clips().any(|c| c.scale_mode != Default::default()) {
            needs.push("clip_scale_mode");
        }
        // ADR 0047: user pages on any instrument, insert or MIDI effect.
        if self.tracks.iter().any(Track::has_device_pages) {
            needs.push("device_pages");
        }
        // ADR 0064, 7.3: a MIDI effect slot naming a hosted plug-in; an older build passes the
        // track's notes through it as an unknown id instead of keeping the stage silent.
        if self.tracks.iter().any(|t| t.midi_effects.iter().any(crate::MidiEffectSlot::is_hosted)) {
            needs.push("hosted_midi_effects");
        }
        // ADR 0052 decision 17.8: a MIDI clip that is not validly looped holds a note or controller
        // before tick 0, which its left edge hides; an older build plays such a note at the clip's
        // first tick. A start trim makes them, and so does Clear Loop (or the loop handle cut back
        // to the first cycle) on a looped clip whose start was trimmed. Every playlist counts.
        if self.all_clips().any(Clip::holds_left_hidden) {
            needs.push("midi_hidden_notes");
        }
        // ADR 0065 decision 8: a track that takes MIDI from another track; an older build drops
        // the field and plays the destination from its kept hardware choice.
        if self.has_midi_routes() {
            needs.push("midi_routes");
        }
        // ADR 0068 decision 1.5: a track that takes an instrument output; an older build drops the
        // field and plays the aux with no input (its `mixer.input` is `None`, decision 1.3).
        if self.has_audio_routes() {
            needs.push("plugin_outputs");
        }
        // ADR 0073 rule 3.12: a track whose recording timing is not `Auto`; an older build drops
        // the setting on save, so it warns first that it does not know it.
        if self.tracks.iter().any(|t| !t.mixer.placement.is_auto()) {
            needs.push("placement");
        }
        // ADR 0052: content before bar 1 (a pre-count zone).
        if self.start() < 0 {
            needs.push("pre_count");
        }
        // ADR 0041: a Sampler patch, and its loop's two marker sets and mode.
        let patches = || self.tracks.iter().filter_map(|t| t.instrument.as_ref()).filter_map(|i| i.sampler_patch.as_ref());
        if patches().next().is_some() {
            needs.push("sampler_patch");
        }
        if patches().any(crate::SamplerPatch::uses_slicing) {
            needs.push("sampler_slicing_modes");
        }
        needs
    }

    pub fn new(name: impl Into<String>, sample_rate: SampleRate) -> Self {
        let mut s = Session {
            format_version: Self::FORMAT_VERSION,
            name: name.into(),
            sample_rate,
            bit_depth: BitDepthSetting::Int24,
            frame_rate: FrameRate::Fps30,
            timecode_start: 0,
            tempo: TempoMap::default(),
            key_signatures: Vec::new(),
            tracks: Vec::new(),
            sources: Vec::new(),
            busses: Vec::new(),
            outputs: vec![OutputPath { name: "Out 1-2".into(), first_channel: 0, format: ChannelFormat::Stereo }],
            markers: Vec::new(),
            groups: Vec::new(),
            edit: EditState::default(),
            next_id: 1,
            comments: String::new(),
            touch_return_ms: Self::default_touch_return_ms(),
            midi_originals: std::collections::BTreeMap::new(),
            midi_mappings: Default::default(),
            unplaced_takes: Vec::new(),
            placed_passes: Vec::new(),
            id: None,
            pool: SourcePool::default(),
            folder: None,
            load_notes: Vec::new(),
            write_serial: 0,
            write_floor: 0,
        };
        s.edit.pre_roll = sample_rate.samples(2.0);
        s.edit.post_roll = sample_rate.samples(2.0);
        s
    }

    /// Allocate a fresh id.
    pub fn alloc(&mut self) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        id
    }

    // ---- lookups -------------------------------------------------------------------------

    pub fn track(&self, id: TrackId) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }
    pub fn track_mut(&mut self, id: TrackId) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }
    pub fn track_index(&self, id: TrackId) -> Option<usize> {
        self.tracks.iter().position(|t| t.id == id)
    }
    pub fn track_by_name(&self, name: &str) -> Option<&Track> {
        self.tracks.iter().find(|t| t.name == name).or_else(|| self.tracks.iter().find(|t| t.name.eq_ignore_ascii_case(name)))
    }
    pub fn master(&self) -> Option<&Track> {
        self.tracks.iter().find(|t| t.kind == TrackKind::Master)
    }
    pub fn source(&self, id: SourceId) -> Option<&Source> {
        self.sources.iter().find(|s| s.id == id)
    }
    pub fn bus(&self, id: BusId) -> Option<&Bus> {
        self.busses.iter().find(|b| b.id == id)
    }
    pub fn bus_by_name(&self, name: &str) -> Option<&Bus> {
        self.busses.iter().find(|b| b.name.eq_ignore_ascii_case(name))
    }
    pub fn group(&self, id: GroupId) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }
    pub fn marker(&self, id: MarkerId) -> Option<&MemoryLocation> {
        self.markers.iter().find(|m| m.id == id)
    }

    /// The render `t` plays in place of its instrument and inserts, if it is frozen and the render
    /// is in the pool (a frozen track whose audio is missing plays live).
    #[must_use]
    pub fn frozen_audio<'a>(&self, t: &'a Track) -> Option<&'a crate::Frozen> {
        t.freeze.as_ref().filter(|f| f.length > 0 && self.pool.contains(f.source))
    }

    /// The session as the mix plays it: each frozen track has become an audio track of its
    /// render, with no instrument, inserts or plug-in automation, and the same index, fader, pan,
    /// sends and other automation. `self` when no track is frozen. (A track whose freeze lost its
    /// render plays live.)
    #[must_use]
    pub fn with_frozen_audio(self: &std::sync::Arc<Self>) -> std::sync::Arc<Session> {
        if !self.tracks.iter().any(|t| t.freeze.is_some()) {
            return std::sync::Arc::clone(self);
        }
        let mut s = (**self).clone();
        for i in 0..s.tracks.len() {
            let Some(t) = s.tracks.get_mut(i) else { continue };
            // A freeze whose render is missing plays live.
            let Some(f) = self.tracks.get(i).and_then(|t| self.frozen_audio(t)).cloned() else {
                t.freeze = None;
                continue;
            };
            let id = ClipId((1 << 60) | t.id.0);
            // The render is aligned to the timeline; the chain it replaces delayed its output by its
            // latency, which the frozen track still reports, so the render plays that much later.
            let clip = Clip::audio(id, t.name.clone(), f.source, 0, f.start.saturating_add(Samples::from(f.latency)), f.length);
            t.playlists = vec![crate::Playlist { name: t.name.clone(), clips: vec![clip] }];
            t.active_playlist = 0;
            t.kind = TrackKind::Audio;
            t.instrument = None;
            t.mixer.inserts.clear();
            t.automation.retain(|l| !matches!(l.param, crate::AutoParam::Plugin { .. }));
        }
        std::sync::Arc::new(s)
    }

    /// Find a clip anywhere (active playlists).
    pub fn find_clip(&self, id: ClipId) -> Option<(TrackId, &Clip)> {
        self.tracks.iter().find_map(|t| t.clips().iter().find(|c| c.id == id).map(|c| (t.id, c)))
    }

    pub fn find_clip_mut(&mut self, id: ClipId) -> Option<&mut Clip> {
        self.tracks.iter_mut().find_map(|t| t.playlist_mut().and_then(|p| p.clip_mut(id)))
    }

    /// Clips on every playlist, alternates included.
    pub fn all_clips(&self) -> impl Iterator<Item = &Clip> {
        self.tracks.iter().flat_map(|t| t.playlists.iter().flat_map(|p| &p.clips))
    }

    pub fn clips_using(&self, src: SourceId) -> impl Iterator<Item = &Clip> {
        self.all_clips().filter(move |c| c.source() == Some(src))
    }

    /// End of the last clip on any track's active playlist (the content end; the session length
    /// is [`Self::length`]).
    pub fn content_end(&self) -> Samples {
        self.tracks.iter().filter_map(|t| t.playlist().map(|p| p.end())).max().unwrap_or(0)
    }

    /// The session start (ADR 0052): the earliest start of any clip on any playlist of any track,
    /// or 0 when that is later than 0, so never after bar 1. Every playlist counts, so choosing a
    /// take never moves it. The pre-count zone is `start()..0`, empty when this is 0.
    pub fn start(&self) -> Samples {
        self.all_clips().map(|c| c.start).min().unwrap_or(0).min(0)
    }

    /// The session length every display and report shows (ADR 0052 decision 10): from the session
    /// start to the content end, so a pre-count zone counts; never negative. Without a zone it is
    /// `content_end().max(0)`.
    pub fn length(&self) -> Samples {
        self.content_end().saturating_sub(self.start()).max(0)
    }

    /// Feet+frames reading of sample 0, in frames (Setup › Current Feet+Frames Position).
    pub fn feet_frames_start(&self) -> i64 {
        self.edit.value(FEET_FRAMES_START, 0.0) as i64
    }

    /// Format a position against this session's timecode and feet+frames references.
    pub fn format_position(&self, at: Samples, fmt: TimeFormat) -> String {
        transit_time::format_position(at, fmt, self.sample_rate, &self.tempo, self.frame_rate, self.timecode_start, self.feet_frames_start())
    }

    /// Parse a position typed in `fmt` against this session's references.
    pub fn parse_position(&self, text: &str, fmt: TimeFormat) -> Result<Samples, transit_time::TimeError> {
        transit_time::parse_position(text, fmt, self.sample_rate, &self.tempo, self.frame_rate, self.timecode_start, self.feet_frames_start())
    }

    pub fn next_track_color(&self) -> [u8; 3] {
        let n = self.tracks.iter().filter(|t| t.kind != TrackKind::Master).count();
        TRACK_COLORS.get(n % TRACK_COLORS.len()).copied().unwrap_or([128, 128, 128])
    }

    /// A unique track name: `base`, or `base 1`, `base 2` … like the incumbent ("Audio 1"). The name
    /// is never longer than [`MAX_NAME_CHARS`]: a longer `base` is cut first, and a name that needs a
    /// number loses the end of its stem to make room. A longer name is cut on a save, and two names
    /// that differed only at the end would meet there. `base` is trimmed before it is cut (see
    /// [`limit_name`]); one with nothing left is the default name of a `kind` track.
    pub fn unique_track_name(&self, base: &str, kind: TrackKind) -> String {
        let base = limit_name(base, MAX_NAME_CHARS).unwrap_or_else(|| kind.default_name().to_string());
        let taken = |n: &str| self.tracks.iter().any(|t| t.name == n);
        if !taken(&base) && !matches!(base.as_str(), "Audio" | "Aux" | "MIDI" | "Inst" | "VCA" | "Folder" | "Master") {
            return base;
        }
        (1..)
            .map(|i: u64| {
                let number = format!(" {i}");
                let keep = MAX_NAME_CHARS.saturating_sub(number.chars().count());
                format!("{}{number}", base.chars().take(keep).collect::<String>().trim_end())
            })
            .find(|n| !taken(n))
            .unwrap_or(base)
    }

    /// Add a track with defaults; returns its id.
    pub fn add_track(&mut self, kind: TrackKind, format: ChannelFormat, name: Option<&str>) -> TrackId {
        let id = TrackId(self.alloc());
        let name = self.unique_track_name(name.unwrap_or(kind.default_name()), kind);
        let color = if kind == TrackKind::Master { [140, 140, 140] } else { self.next_track_color() };
        let mut t = Track::new(id, name, kind, format, color);
        if kind == TrackKind::Master {
            t.mixer.output = crate::Route::Main;
            t.mixer.input = crate::Route::Main;
        }
        // Master faders sit at the bottom like the incumbent; others go before any master.
        let pos = if kind == TrackKind::Master {
            self.tracks.len()
        } else {
            self.tracks.iter().position(|t| t.kind == TrackKind::Master).unwrap_or(self.tracks.len())
        };
        self.tracks.insert(pos, t);
        id
    }

    pub fn add_bus(&mut self, name: &str, format: ChannelFormat) -> BusId {
        if let Some(b) = self.bus_by_name(name) {
            return b.id;
        }
        let id = BusId(self.alloc());
        self.busses.push(Bus { id, name: name.to_string(), format });
        id
    }

    /// Tracks that use a bus: `(listeners, feeders, senders)` = input is the bus, output is the
    /// bus, and has a send to the bus. Each list is in track order without duplicates.
    pub fn bus_usage(&self, id: BusId) -> (Vec<TrackId>, Vec<TrackId>, Vec<TrackId>) {
        let r = crate::Route::Bus(id);
        let pick = |f: &dyn Fn(&Track) -> bool| self.tracks.iter().filter(|t| f(t)).map(|t| t.id).collect::<Vec<_>>();
        (pick(&|t| t.mixer.input == r), pick(&|t| t.mixer.output == r), pick(&|t| t.mixer.sends.iter().flatten().any(|x| x.target == r)))
    }

    /// Remove a bus and clear every route that used it: outputs go to Main, inputs to None, and
    /// sends are emptied. Returns false when the bus does not exist.
    pub fn remove_bus(&mut self, id: BusId) -> bool {
        let Some(pos) = self.busses.iter().position(|b| b.id == id) else { return false };
        self.busses.remove(pos);
        let r = crate::Route::Bus(id);
        for t in &mut self.tracks {
            if t.mixer.input == r {
                t.mixer.input = crate::Route::None;
            }
            if t.mixer.output == r {
                t.mixer.output = crate::Route::Main;
            }
            for slot in &mut t.mixer.sends {
                if slot.as_ref().is_some_and(|x| x.target == r) {
                    *slot = None;
                }
            }
        }
        true
    }

    /// Add a memory location; returns its id.
    pub fn add_marker(&mut self, name: &str, kind: MarkerKind, start: Samples, end: Samples) -> MarkerId {
        let id = MarkerId(self.alloc());
        let number = self.markers.iter().map(|m| m.number).max().unwrap_or(0).saturating_add(1);
        self.markers.push(MemoryLocation {
            id,
            number,
            name: name.to_string(),
            kind,
            start,
            end: end.max(start),
            comments: String::new(),
            color: None,
            ruler: 1,
            track: None,
        });
        self.markers.sort_by_key(|m| m.start);
        id
    }

    pub fn new_clip_id(&mut self) -> ClipId {
        ClipId(self.alloc())
    }

    // ---- persistence ---------------------------------------------------------------------

    /// The saved form. A session that uses a feature an older reader would drop without a word
    /// (a clip loop, ADR 0019) also lists it under a top-level `needs`; older builds ignore the
    /// key, newer ones warn on load when they do not know an entry. Sessions that use none are
    /// byte-identical to before.
    pub fn to_json(&self) -> Result<String, SessionError> {
        let fmt = |e: serde_json::Error| SessionError::Format(e.to_string());
        let needs = self.needs();
        if needs.is_empty() {
            return serde_json::to_string_pretty(self).map_err(fmt);
        }
        let mut v = serde_json::to_value(self).map_err(fmt)?;
        if let Some(o) = v.as_object_mut() {
            o.insert("needs".into(), serde_json::json!(needs));
        }
        serde_json::to_string_pretty(&v).map_err(fmt)
    }

    /// Parse a session; decoded audio must be attached separately (`pool`).
    pub fn from_json(text: &str) -> Result<Session, SessionError> {
        Self::from_json_as_saved(text).map(|(s, _)| s)
    }

    /// [`Session::from_json`], also returning the session as the file stored it when loading had to
    /// change it (the retired Subtractive Synth became a Macro Oscillator, #234; the inherited
    /// effects retired in stage 1 were removed, #264; the one-sample Sampler became an empty kit,
    /// #455; the Macro
    /// Oscillator's note-to-macro mapping became matrix rows, #243; a meter change inside a bar
    /// went to its bar line, #877): a caller that
    /// tracks "modified" takes it as the saved state, so the open session reads as modified.
    pub fn from_json_as_saved(text: &str) -> Result<(Session, Option<Session>), SessionError> {
        let mut v: serde_json::Value = serde_json::from_str(text).map_err(|e| SessionError::Format(e.to_string()))?;
        let ver = v.get("format_version").and_then(serde_json::Value::as_u64).ok_or_else(|| SessionError::Format("missing format_version".into()))?;
        if ver > u64::from(Self::FORMAT_VERSION) {
            return Err(SessionError::Version(u32::try_from(ver).unwrap_or(u32::MAX)));
        }
        if ver == 0 {
            return Err(SessionError::UnknownVersion(0));
        }
        let unknown = unknown_needs(&v, &Self::KNOWN_NEEDS);
        let dropped_pages = crate::device_pages::dropped_page_notes(&v);
        let had_video = crate::legacy::drop_video(&mut v);
        let had_transport = crate::midi_transport::strip_session_rows(&mut v);
        let looks_like_a_session = v.get("tracks").is_some_and(serde_json::Value::is_array);
        let mut s: Session = serde_json::from_value(v).map_err(|e| {
            let detail = e.to_string();
            if looks_like_a_session {
                SessionError::OtherBuild { version: u32::try_from(ver).unwrap_or(u32::MAX), detail }
            } else {
                SessionError::Format(detail)
            }
        })?;
        let meters = s.sanitize_as_saved();
        s.load_notes.extend(meters.as_ref().map(|m| crate::meter_notes::status_note(&m.repairs)));
        if had_transport {
            s.load_notes.push(crate::midi_transport::MACHINE_ONLY.into());
        }
        if had_video {
            s.load_notes.push(crate::legacy::VIDEO_REMOVED_NOTE.to_string());
        }
        for take in &s.unplaced_takes {
            s.load_notes.push(format!("{UNPLACED_NOTE} {take}"));
        }
        if let Some(note) = unknown_needs_note(&unknown) {
            s.load_notes.push(note);
        }
        let patch_notes: Vec<String> =
            s.tracks.iter().filter_map(|t| t.instrument.as_ref().and_then(|i| i.sampler_patch.as_ref()).and_then(|p| p.note(&t.name))).collect();
        s.load_notes.extend(patch_notes);
        s.load_notes.extend(dropped_pages);
        // ADR 0065 decision 8: inert routes and routes a loop cut, each named; the fields stay.
        s.load_notes.extend(crate::route_load_notes(&s));
        // ADR 0068 decisions 1.3 and 3: a hand edit with both inputs, or two routes naming one
        // output, is repaired (the session opens as modified); unresolvable routes are named.
        let changes = crate::audio_from::load_repairs_needed(&s)
            || crate::legacy_synth::uses_retired_synth(&s)
            || crate::legacy_effects::uses_retired_effects(&s)
            || crate::legacy_sampler::uses_one_sample_sampler(&s)
            || crate::legacy_mapping::migration_changes(&s)
            || meters.is_some();
        let as_stored = changes.then(|| {
            let mut stored = s.clone();
            if let Some(m) = meters {
                stored.tempo = m.as_read;
            }
            stored
        });
        let repairs = crate::audio_from::repair_on_load(&mut s);
        s.load_notes.extend(repairs);
        s.load_notes.extend(crate::audio_from::audio_route_load_notes(&s));
        crate::legacy_synth::retire_subtractive_synth(&mut s);
        crate::legacy_effects::retire_inherited_effects(&mut s);
        crate::legacy_sampler::retire_one_sample_sampler(&mut s);
        crate::legacy_mapping::migrate_session(&mut s);
        Ok((s, as_stored))
    }

    /// Repair invariants after loading untrusted data.
    pub fn sanitize(&mut self) {
        self.sanitize_as_saved();
    }

    /// [`Session::sanitize`], returning what it corrected among the meter changes with the tempo map
    /// as the file had it (#877): the session then reads as modified.
    fn sanitize_as_saved(&mut self) -> Option<transit_time::MeterRepairs> {
        self.touch_return_ms = self.touch_return_ms.min(Self::MAX_TOUCH_RETURN_MS);
        let max_id = self
            .tracks
            .iter()
            .map(|t| t.id.0)
            .chain(self.tracks.iter().flat_map(|t| t.playlists.iter().flat_map(|p| p.clips.iter().map(|c| c.id.0))))
            .chain(self.sources.iter().map(|s| s.id.0))
            .chain(self.busses.iter().map(|b| b.id.0))
            .chain(self.markers.iter().map(|m| m.id.0))
            .chain(self.groups.iter().map(|g| g.id.0))
            .max()
            .unwrap_or(0);
        self.next_id = self.next_id.max(max_id.saturating_add(1));
        truncate_chars(&mut self.name, MAX_NAME_CHARS);
        truncate_chars(&mut self.comments, MAX_COMMENT_CHARS);
        // Clips whose stretch had to be clamped into what a clip can play (ADR 0056 decision 5.2).
        let mut stretch_notes = Vec::new();
        for t in &mut self.tracks {
            t.mixer.sanitize();
            truncate_chars(&mut t.name, MAX_NAME_CHARS);
            truncate_chars(&mut t.comments, MAX_COMMENT_CHARS);
            if t.playlists.is_empty() {
                t.playlists.push(crate::Playlist::new(t.name.clone()));
            }
            if t.active_playlist >= t.playlists.len() {
                t.active_playlist = 0;
            }
            for p in &mut t.playlists {
                truncate_chars(&mut p.name, MAX_NAME_CHARS);
                p.clips.retain(|c| c.length > 0);
                for c in &mut p.clips {
                    for note in c.sanitize_noting() {
                        stretch_notes.push(crate::clip::clip_load_note(&t.name, &note));
                    }
                }
                p.sort();
            }
            for l in &mut t.automation {
                l.points.retain(|p| p.value.is_finite());
                l.points.iter_mut().for_each(|p| bound(&mut p.at));
                l.points.sort_by_key(|p| p.at);
            }
        }
        self.load_notes.extend(stretch_notes);
        for m in &mut self.markers {
            bound(&mut m.start);
            bound(&mut m.end);
            truncate_chars(&mut m.name, MAX_NAME_CHARS);
            truncate_chars(&mut m.comments, MAX_COMMENT_CHARS);
        }
        for (at, key) in &mut self.key_signatures {
            bound(at);
            truncate_chars(key, MAX_NAME_CHARS);
        }
        self.midi_originals.values_mut().for_each(bound_sequence);
        let e = &mut self.edit;
        for at in [
            &mut e.selection.start,
            &mut e.selection.end,
            &mut e.timeline_selection.start,
            &mut e.timeline_selection.end,
            &mut e.playhead,
            &mut e.pre_roll,
            &mut e.post_roll,
            &mut e.zoom.scroll,
            &mut self.timecode_start,
        ] {
            bound(at);
        }
        self.busses.iter_mut().for_each(|b| truncate_chars(&mut b.name, MAX_NAME_CHARS));
        self.outputs.iter_mut().for_each(|o| truncate_chars(&mut o.name, MAX_NAME_CHARS));
        self.groups.iter_mut().for_each(|g| truncate_chars(&mut g.name, MAX_NAME_CHARS));
        self.sources.iter_mut().for_each(|s| truncate_chars(&mut s.name, MAX_NAME_CHARS));
        // Drop performances whose clip no longer exists anywhere (any playlist).
        let clip_ids: std::collections::BTreeSet<u64> =
            self.tracks.iter().flat_map(|t| t.playlists.iter().flat_map(|p| p.clips.iter().map(|c| c.id.0))).collect();
        self.midi_originals.retain(|id, _| clip_ids.contains(id));
        if !self.edit.zoom.samples_per_px.is_finite() || self.edit.zoom.samples_per_px <= 0.0 {
            self.edit.zoom.samples_per_px = 1024.0;
        }
        if SampleRate::new(self.sample_rate.hz()).is_err() {
            self.sample_rate = SampleRate::default();
        }
        let repairs = self.tempo.sanitize_as_read()?;
        self.load_notes.extend(repairs.repairs.iter().map(ToString::to_string));
        Some(repairs)
    }
}

/// The most characters kept of a name read from a file: longer ones can't be shown, and drawing
/// a name of a million characters overflows the renderer's buffers.
pub const MAX_NAME_CHARS: usize = 256;
/// The most characters kept of a comment read from a file.
pub const MAX_COMMENT_CHARS: usize = 4096;

/// `noun`, or its plural (an `s` added) unless `n` is one: "note" for 1, "notes" for 0 and 2.
pub fn plural(n: usize, noun: &str) -> String {
    if n == 1 { noun.to_string() } else { format!("{noun}s") }
}

/// `n` of `noun`, singular for one, for messages: "1 note", "0 notes", "2 notes".
pub fn counted(n: usize, noun: &str) -> String {
    format!("{n} {}", plural(n, noun))
}

/// Cut `s` to at most `max` characters.
pub fn truncate_chars(s: &mut String, max: usize) {
    if let Some((end, _)) = s.char_indices().nth(max) {
        s.truncate(end);
    }
}

/// `name` trimmed of surrounding whitespace and then cut to at most `max` characters (and trimmed
/// at the end again, so a cut never leaves trailing spaces); `None` when nothing is left. The trim
/// comes first: 256 spaces and a character are that character, never 256 spaces (#771).
pub fn limit_name(name: &str, max: usize) -> Option<String> {
    let cut: String = name.trim().chars().take(max).collect();
    let cut = cut.trim_end();
    (!cut.is_empty()).then(|| cut.to_string())
}

/// The entries of a saved session's `needs` that a reader knowing `known` does not know (at most
/// eight, each cut to 40 characters). [`Session::from_json`] reads with [`Session::KNOWN_NEEDS`];
/// a test reads with an older build's list to show what that build says.
pub fn unknown_needs(v: &serde_json::Value, known: &[&str]) -> Vec<String> {
    v.get("needs")
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(serde_json::Value::as_str)
                .filter(|n| !known.contains(n))
                .map(|n| n.chars().take(40).collect::<String>())
                .take(8)
                .collect()
        })
        .unwrap_or_default()
}

/// The one load note for needs a reader does not know (`None` when there are none).
pub fn unknown_needs_note(unknown: &[String]) -> Option<String> {
    (!unknown.is_empty()).then(|| {
        format!(
            "this session uses features this version does not know ({}): parts of it may be missing or sound different, and saving it from here can drop them",
            unknown.join(", ")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_live_input_is_needed_by_arm_monitor_or_an_external_instrument_return() {
        let mut s = Session::default();
        let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let x = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        assert!(!s.needs_live_input());
        s.track_mut(x).unwrap().instrument = Some(crate::Insert::external(""));
        assert!(!s.needs_live_input(), "no return path chosen");
        s.track_mut(x).unwrap().instrument = Some(crate::Insert::external("In 1"));
        assert!(s.needs_live_input());
        s.track_mut(x).unwrap().mixer.record_arm = true;
        s.track_mut(x).unwrap().mixer.record_arm = false;
        assert!(s.needs_live_input(), "disarming changes nothing");
        s.track_mut(x).unwrap().instrument = None;
        assert!(!s.needs_live_input());
        s.track_mut(a).unwrap().mixer.input_monitor = true;
        assert!(s.needs_live_input());
    }

    #[test]
    fn a_session_saved_with_the_removed_loop_record_option_still_loads() {
        // Cycle plus Record always stacks takes now (ADR 0026); older files carry the old switch.
        for on in [true, false] {
            let mut v = serde_json::to_value(EditState::default()).unwrap();
            v.as_object_mut().unwrap().insert("loop_record".into(), serde_json::json!(on));
            let loaded: EditState = serde_json::from_value(v).unwrap();
            assert_eq!(loaded, EditState::default(), "loop_record: {on} is ignored");
        }
    }

    #[test]
    fn loop_record_is_written_as_false_for_v0_2_0_and_never_read_back() {
        let v = serde_json::to_value(EditState::default()).unwrap();
        assert_eq!(v["loop_record"], serde_json::json!(false), "v0.2.0 requires the field");
        let mut v = v;
        v.as_object_mut().unwrap().insert("loop_record".into(), serde_json::json!(true));
        let loaded: EditState = serde_json::from_value(v).unwrap();
        assert!(!loaded.loop_record, "a saved true is ignored");
    }

    #[test]
    fn cycle_range_prefers_the_loop_region_over_the_selection() {
        let mut e = EditState { selection: Range::new(10, 20), ..EditState::default() };
        assert_eq!(e.cycle_range(), Range::new(10, 20), "no loop region: the selection");
        e.loop_range = Range::new(100, 200);
        assert_eq!(e.cycle_range(), Range::new(100, 200));
        // A session saved before the loop region existed loads with none.
        let mut v = serde_json::to_value(&e).unwrap();
        v.as_object_mut().unwrap().remove("loop_range");
        let old: EditState = serde_json::from_value(v).unwrap();
        assert!(old.loop_range.is_empty());
    }

    #[test]
    fn add_tracks_names_and_order() {
        let mut s = Session::default();
        let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let b = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let v = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Vocal"));
        assert_eq!(s.track(a).map(|t| t.name.as_str()), Some("Audio 1"));
        assert_eq!(s.track(b).map(|t| t.name.as_str()), Some("Audio 2"));
        assert_eq!(s.track(v).map(|t| t.name.as_str()), Some("Vocal"));
        assert_eq!(s.tracks.last().map(|t| t.id), Some(m));
        let v2 = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Vocal"));
        assert_eq!(s.track(v2).map(|t| t.name.as_str()), Some("Vocal 1"));
    }

    #[test]
    fn json_round_trip() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let cid = s.new_clip_id();
        if let Some(p) = s.track_mut(t).and_then(Track::playlist_mut) {
            p.clips.push(Clip::audio(cid, "c", SourceId(99), 0, 10, 100));
        }
        s.add_marker("Verse", MarkerKind::Marker, 48_000, 48_000);
        let text = s.to_json().unwrap();
        let back = Session::from_json(&text).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn an_old_session_with_video_loads_without_it_and_says_so() {
        let mut v = serde_json::to_value(Session::default()).unwrap();
        v["videos"] = serde_json::json!([{"id": 9, "name": "cut.mov", "path": "/films/cut.mov"}]);
        v["tracks"] =
            serde_json::json!([
                serde_json::to_value(Track::new(TrackId(1), "Pictures", TrackKind::Audio, ChannelFormat::Mono, TRACK_COLORS[0])).unwrap()
            ]);
        v["tracks"][0]["kind"] = serde_json::json!("Video");
        let s = Session::from_json(&v.to_string()).unwrap();
        assert!(s.tracks.is_empty());
        assert_eq!(s.load_notes, vec![crate::legacy::VIDEO_REMOVED_NOTE.to_string()]);
        assert!(!s.to_json().unwrap().contains("videos"));
        // No video, no note; an empty `videos` list from an older save is not video either.
        v["videos"] = serde_json::json!([]);
        v["tracks"] = serde_json::json!([]);
        assert!(Session::from_json(&v.to_string()).unwrap().load_notes.is_empty());
    }

    #[test]
    fn an_unplaced_take_is_saved_and_reported_on_every_open_issue_192() {
        let plain = Session::default();
        assert!(!plain.to_json().unwrap().contains("unplaced_takes"), "a session without one writes what older builds wrote");
        let mut s = Session::default();
        s.unplaced_takes.push("/rec/Take_01.wav (8.0 h of mono at 48 kHz)".into());
        let back = Session::from_json(&s.to_json().unwrap()).unwrap();
        assert_eq!(back.unplaced_takes, s.unplaced_takes);
        assert_eq!(back.load_notes.len(), 1);
        assert!(back.load_notes[0].contains("/rec/Take_01.wav") && back.load_notes[0].contains("never placed"), "{:?}", back.load_notes);
        // Saved again, it is still there for the next open; the note is not saved.
        let again = Session::from_json(&back.to_json().unwrap()).unwrap();
        assert_eq!(again.unplaced_takes, s.unplaced_takes);
        assert!(!back.to_json().unwrap().contains("load_notes"));
    }

    fn looped_session() -> Session {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let mut c = crate::Clip::midi(crate::ClipId(500), "l", 0, 1000, Default::default());
        c.looping = Some(crate::ClipLoop { start: 0, end: 100 });
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c);
        s
    }

    #[test]
    fn a_session_with_a_loop_lists_it_under_needs_and_one_without_stays_as_before() {
        let looped = looped_session();
        let v: serde_json::Value = serde_json::from_str(&looped.to_json().unwrap()).unwrap();
        assert_eq!(v["needs"], serde_json::json!(["clip_loop"]));
        // This build knows the feature: it loads without a note and keeps the loop.
        let back = Session::from_json(&looped.to_json().unwrap()).unwrap();
        assert!(back.load_notes.is_empty());
        assert!(back.tracks[0].clips()[0].looping.is_some());
        // No loop, no marker: the file is what an older build wrote.
        let plain = Session::default();
        let v: serde_json::Value = serde_json::from_str(&plain.to_json().unwrap()).unwrap();
        assert!(v.get("needs").is_none());
        assert!(Session::from_json(&plain.to_json().unwrap()).unwrap().load_notes.is_empty());
        // Loading ignores the marker for the data: removing it still loads the loop (an older build's view).
        let mut v: serde_json::Value = serde_json::from_str(&looped.to_json().unwrap()).unwrap();
        v.as_object_mut().unwrap().remove("needs");
        let no_marker = Session::from_json(&v.to_string()).unwrap();
        assert!(no_marker.load_notes.is_empty() && no_marker.tracks[0].clips()[0].looping.is_some());
    }

    #[test]
    fn a_session_that_needs_an_unknown_feature_warns_on_load_and_is_not_rejected() {
        let mut v: serde_json::Value = serde_json::from_str(&looped_session().to_json().unwrap()).unwrap();
        v["needs"] = serde_json::json!(["clip_loop", "seam_fade", 7]);
        let s = Session::from_json(&v.to_string()).unwrap();
        assert_eq!(s.load_notes.len(), 1);
        assert!(s.load_notes[0].contains("seam_fade") && !s.load_notes[0].contains("clip_loop"), "{:?}", s.load_notes);
        // The note is not saved back.
        assert!(!s.to_json().unwrap().contains("load_notes"));
    }

    #[test]
    fn unique_track_names_take_the_first_free_number() {
        let mut s = Session::default();
        for name in ["Piano", "Piano 1", "Piano 3", "Piano 02", "Pianos 2"] {
            s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
        }
        assert_eq!(s.unique_track_name("Piano", TrackKind::Audio), "Piano 2");
        assert_eq!(s.unique_track_name("Organ", TrackKind::Audio), "Organ");
        assert_eq!(s.unique_track_name("Audio", TrackKind::Audio), "Audio 1");
    }

    /// #771: a numbered name stays within the limit by shortening its stem, so two long names that
    /// differed only at the end are still two names after a save cuts them to the limit.
    #[test]
    fn a_numbered_track_name_never_passes_the_name_limit() {
        let mut s = Session::default();
        let long = format!("{}x", "T".repeat(MAX_NAME_CHARS - 1));
        let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(&long));
        let b = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(&long));
        let c = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(&long));
        let names: Vec<String> = [a, b, c].iter().map(|t| s.track(*t).unwrap().name.clone()).collect();
        assert!(names.iter().all(|n| n.chars().count() <= MAX_NAME_CHARS), "{names:?}");
        let back = Session::from_json(&s.to_json().unwrap()).unwrap();
        let reopened: Vec<String> = back.tracks.iter().map(|t| t.name.clone()).collect();
        assert_eq!(reopened, names, "a save cuts nothing");
        assert_eq!(reopened.iter().collect::<std::collections::HashSet<_>>().len(), 3, "{reopened:?}");
    }

    /// #771: a name is trimmed before the limit cuts it, so 256 spaces and a character give that
    /// character, not 256 spaces; a name of spaces only falls back to the kind's default name.
    #[test]
    fn a_track_name_is_trimmed_before_the_name_limit() {
        let mut s = Session::default();
        let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(&format!("{}x", " ".repeat(MAX_NAME_CHARS))));
        let b = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some(&" ".repeat(MAX_NAME_CHARS + 1)));
        let c = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(" Kick "));
        let names: Vec<String> = [a, b, c].iter().map(|t| s.track(*t).unwrap().name.clone()).collect();
        assert_eq!(names, ["x", "MIDI 1", "Kick"]);
    }

    #[test]
    fn names_from_a_file_are_cut_to_a_length_that_can_be_drawn() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        if let Some(tr) = s.track_mut(t) {
            tr.name = "é".repeat(1_000);
        }
        s.comments = "c".repeat(10_000);
        let back = Session::from_json(&s.to_json().unwrap()).unwrap();
        assert_eq!(back.track(t).map(|tr| tr.name.chars().count()), Some(MAX_NAME_CHARS));
        assert_eq!(back.comments.len(), MAX_COMMENT_CHARS);
    }

    #[test]
    fn a_bad_sample_rate_or_tempo_is_repaired_on_load() {
        let mut v = serde_json::to_value(Session::default()).unwrap();
        v["sample_rate"] = serde_json::json!(0);
        v["tempo"]["tempos"] = serde_json::json!([{"tick": 0, "bpm": 4e9}]);
        let s = Session::from_json(&v.to_string()).unwrap();
        assert_eq!((s.sample_rate, s.tempo), (SampleRate::HZ_48000, TempoMap::default()));
    }

    #[test]
    fn rejects_garbage_and_future_versions() {
        assert!(Session::from_json("not json").is_err());
        assert!(Session::from_json("{}").is_err());
        let mut v = serde_json::to_value(Session::default()).unwrap();
        v["format_version"] = serde_json::json!(999);
        let err = Session::from_json(&v.to_string()).unwrap_err();
        assert!(matches!(err, SessionError::Version(999)));
        assert_eq!(
            err.to_string(),
            format!(
                "this file was saved by a newer transit (format version 999); this build reads up to format version {}. Open it with that newer build, or update transit.",
                Session::FORMAT_VERSION
            )
        );
    }

    /// A session whose field has a shape this build cannot read says another build may have saved it,
    /// names the file's format version and what to do; text that is not a session still says so (#719).
    #[test]
    fn a_session_with_an_unreadable_field_names_a_different_build_and_its_format_version() {
        let mut v = serde_json::to_value(Session::default()).unwrap();
        v["name"] = serde_json::json!({"structured": "where a string was"});
        let err = Session::from_json(&v.to_string()).unwrap_err();
        assert!(matches!(err, SessionError::OtherBuild { version, .. } if version == Session::FORMAT_VERSION), "{err:?}");
        let said = err.to_string();
        assert!(said.contains("may have been saved by a different build of transit"), "{said}");
        assert!(said.contains(&format!("format version {}", Session::FORMAT_VERSION)), "{said}");
        assert!(said.ends_with("Open it with the build that saved it."), "{said}");
        assert!(!said.contains("not a transit session") && !said.contains("invalid type"), "the parser detail is not in the sentence: {said}");
        assert!(err.detail().is_some_and(|d| d.contains("invalid type")), "{:?}", err.detail());
        assert_eq!(SessionError::Format("x".into()).detail(), None);
    }

    #[test]
    fn text_that_is_not_a_session_still_says_not_a_transit_session() {
        for text in ["not json", "[1, 2]", "{\"format_version\": 1}", "{\"format_version\": 1, \"tracks\": 5}"] {
            let said = Session::from_json(text).unwrap_err().to_string();
            assert!(said.starts_with("not a transit session: "), "{text}: {said}");
        }
    }

    #[test]
    fn counts_in_messages_are_singular_for_one_only() {
        for (n, noun, counted_text) in [(0, "note", "0 notes"), (1, "note", "1 note"), (2, "note", "2 notes"), (1, "take stack", "1 take stack")] {
            assert_eq!(counted(n, noun), counted_text);
            assert_eq!(plural(n, noun), if n == 1 { noun.to_string() } else { format!("{noun}s") });
        }
    }

    #[test]
    fn sanitize_repairs() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        if let Some(tr) = s.track_mut(t) {
            tr.active_playlist = 7;
            tr.mixer.volume_db = f32::NAN;
        }
        s.next_id = 0;
        s.sanitize();
        let tr = s.track(t).unwrap();
        assert_eq!(tr.active_playlist, 0);
        assert_eq!(tr.mixer.volume_db, 0.0);
        assert!(s.next_id > t.0);
    }

    /// ADR 0015, slice (a): `Session::outputs` stays in the file and stays the main-format source,
    /// so a surround session never silently becomes stereo (golden: a stored 5.1 file).
    #[test]
    fn a_5_1_session_round_trips_its_outputs_and_main_format() {
        let mut stored: serde_json::Value = serde_json::from_str(&Session::default().to_json().unwrap()).unwrap();
        stored["outputs"] = serde_json::json!([
            {"name": "Out 1-6", "first_channel": 0, "format": "Surround51"},
            {"name": "Out 7-8", "first_channel": 6, "format": "Stereo"}
        ]);
        let loaded = Session::from_json(&stored.to_string()).unwrap();
        assert_eq!(loaded.main_format(), ChannelFormat::Surround51);
        assert_eq!(loaded.outputs.len(), 2);
        let saved = loaded.to_json().unwrap();
        let again = Session::from_json(&saved).unwrap();
        assert_eq!(again.outputs, loaded.outputs);
        assert_eq!(again.main_format(), ChannelFormat::Surround51);
        let text: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(text["outputs"], stored["outputs"], "the file keeps the field in its current shape");
    }

    /// ADR 0015 slice (b) adds no field to the session: a route to an output path is the
    /// `Hardware(name)` variant the file always had, so a session this build saves reads in the
    /// previous format, and a file with such a route loads and saves unchanged.
    #[test]
    fn routes_to_output_paths_keep_the_previous_file_shape() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Cue"));
        let tr = s.track_mut(t).unwrap();
        tr.mixer.output = crate::Route::Hardware("Out 3-4".into());
        tr.mixer.sends[0] = Some(crate::SendSlot::new(crate::Route::Hardware("Headphones".into())));
        let saved = s.to_json().unwrap();
        let value: serde_json::Value = serde_json::from_str(&saved).unwrap();
        let mixer = &value["tracks"][0]["mixer"];
        assert_eq!(mixer["output"], serde_json::json!({"Hardware": "Out 3-4"}));
        assert_eq!(mixer["sends"][0]["target"], serde_json::json!({"Hardware": "Headphones"}));
        assert!(value.get("outputs").is_some(), "Session::outputs stays in the file");
        let again = Session::from_json(&saved).unwrap();
        assert_eq!(again.track(t).unwrap().mixer.output, crate::Route::Hardware("Out 3-4".into()));
        assert_eq!(again.to_json().unwrap(), saved);
        // A file from before paths, with the same variant in an output, loads as it always did.
        let old = saved.replace("Out 3-4", "Out 7-8");
        assert_eq!(Session::from_json(&old).unwrap().track(t).unwrap().mixer.output, crate::Route::Hardware("Out 7-8".into()));
    }

    /// Format version 0 was never written by any build (the version has been 1 since the first
    /// commit): it is refused as a format this build does not know, naming the version (#719).
    #[test]
    fn format_version_zero_is_refused_as_unknown() {
        let mut v = serde_json::to_value(Session::default()).unwrap();
        v["format_version"] = serde_json::json!(0);
        let err = Session::from_json(&v.to_string()).unwrap_err();
        assert_eq!(err, SessionError::UnknownVersion(0));
        let said = err.to_string();
        assert!(said.contains("format version 0") && said.contains("not a format this build knows"), "{said}");
        assert!(!said.contains("different build"), "{said}");
        v["format_version"] = serde_json::json!(1);
        assert!(Session::from_json(&v.to_string()).is_ok(), "control: version 1 reads");
    }
}
