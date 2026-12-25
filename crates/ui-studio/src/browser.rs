//! The browser (slice 4): a panel on the left with two tabs.
//!
//! **Files** lists the user's locations (view preferences in [`BrowserPrefs`], never in the
//! document) and, once the session is saved, its Audio Files folder, as a lazy tree. A folder's
//! entries are read only when it is expanded, on a background thread; nothing is read ahead and
//! nothing is indexed. Audio files show their length and channel count, read from the header on
//! a background thread for the rows on screen and kept in memory for the session. The UI thread
//! never touches the file system. Maschine and Kontakt files are listed greyed and refused.
//!
//! **Plug-ins** lists the built-in plug-ins and the VST3 and CLAP plug-ins the background scan
//! found (the scan caches only; never a scan), by type and then vendor, with favorites.
//!
//! A drag onto the arrangement, a mixer strip or the device chain, or a double-click, runs engine
//! commands: audio is imported in the background (`crate::import`, one undo step per file),
//! plug-ins load with `mix.instrument` or `mix.insert` (one undo step per drop).
//! An audio file dropped on a pad of an open Sampler window becomes the pad's sample (the pad's
//! own drop, one undo step), and on the Slices or Instrument view's empty well it goes where that
//! view's Load… sends a file (#464); an editor window on top takes every drop over it, so nothing
//! behind it is reached.
//! Everything else here (tabs, width, expanding, filters, favorites) is view state.
//!
//! The footer previews the selected file outside the document (issue #211, [`preview`]).

mod header;
mod locations;
pub use header::parse_header;
use header::read_info;
mod plugins;
use plugins::{plugins, scan_note};
pub mod preview;

use crate::StudioApp;
use crate::arrange::R4;
use crate::icons::Icon;
use crate::shortcuts::{Action as A, pressed};
use crate::theme::TOKENS;
use egui::{Align2, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;
use transit_model::{TrackId, TrackKind};
use transit_time::Samples;

/// Height of a tree or list row.
pub const ROW_H: f32 = 20.0;
const MIN_W: f32 = 200.0;
const MAX_W: f32 = 560.0;
const INDENT: f32 = 14.0;
/// Extensions `file.import_audio` decodes (the engine's decoders; the same list as the app's
/// Open dialog).
pub const AUDIO_EXT: &[&str] = &["wav", "wave", "bwf", "aif", "aiff", "aifc", "flac", "mp3", "ogg"];
/// Native Instruments formats (Maschine, Kontakt): closed, so listed greyed and never parsed.
pub const CLOSED_EXT: &[&str] =
    &["mxgrp", "mxsnd", "mxprj", "mxinst", "mxfx", "mxkit", "nki", "nkm", "nkx", "nkc", "nkr", "nkb", "ncw", "nksn", "nksf"];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Tab {
    #[default]
    Files,
    Plugins,
}

/// The browser's view preferences, kept with [`crate::UiState`] (saved in `ui.json`, never in
/// the document).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct BrowserPrefs {
    pub show: bool,
    pub width: f32,
    pub tab: Tab,
    /// Folders the user added (Add Folder).
    pub locations: Vec<String>,
    /// Starred plug-ins, by id.
    pub favorites: Vec<String>,
    /// The headphone toggle: preview each audio file as it is selected.
    pub auto_preview: bool,
    /// The preview volume, dB.
    pub preview_db: f32,
}

impl Default for BrowserPrefs {
    fn default() -> Self {
        BrowserPrefs {
            show: false,
            width: 280.0,
            tab: Tab::Files,
            locations: Vec::new(),
            favorites: Vec::new(),
            auto_preview: false,
            preview_db: preview::DEFAULT_DB,
        }
    }
}

/// What a tree row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Kind {
    Folder,
    Audio,
    /// Maschine or Kontakt: shown greyed, refused on drop.
    Closed,
    /// "Listing…", "Empty folder", a read error.
    Note,
}

/// The kind of a directory entry, or `None` for files the browser leaves out.
pub fn kind_of(name: &str, is_dir: bool) -> Option<Kind> {
    if is_dir {
        return Some(Kind::Folder);
    }
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase)?;
    if AUDIO_EXT.contains(&ext.as_str()) {
        Some(Kind::Audio)
    } else if CLOSED_EXT.contains(&ext.as_str()) {
        Some(Kind::Closed)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    lower: String,
    pub kind: Kind,
}

/// One directory read by the background lister.
#[derive(Debug, Clone, Default)]
pub struct ListResult {
    /// Folders first, then by name (case-insensitive).
    pub entries: Vec<Entry>,
    /// Everything `read_dir` returned.
    pub raw: usize,
    /// Every folder, hidden ones included.
    pub folders: usize,
    /// Hidden and system entries (left out).
    pub hidden: usize,
    /// Files that are neither audio nor Maschine/Kontakt (left out).
    pub other: usize,
}

#[derive(Debug, Clone)]
pub enum Listing {
    Pending { since: Instant },
    Ready { list: ListResult, ms: f32, ui_ms: f32 },
    Failed(String),
}

/// What an audio file's header says.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FileInfo {
    pub secs: f64,
    pub channels: u16,
    pub rate: u32,
}

impl FileInfo {
    pub fn label(&self) -> String {
        let len = if self.secs < 60.0 {
            format!("{:.1} s", self.secs)
        } else {
            let s = self.secs.round() as u64;
            format!("{}:{:02}", s / 60, s % 60)
        };
        let ch = match self.channels {
            1 => "mono".to_string(),
            2 => "stereo".to_string(),
            n => format!("{n} ch"),
        };
        format!("{len} · {ch}")
    }
}

enum Msg {
    Listed { dir: PathBuf, result: Result<ListResult, String>, ms: f32 },
    Info { path: PathBuf, info: Option<FileInfo> },
}

/// What is being dragged out of the browser.
#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    Files(Vec<PathBuf>),
    Plugin { id: String, name: String, instrument: bool },
}

/// Where a drop would land.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub enum Target {
    /// A track: its lane at a time, or its header, mixer strip or device chain (no time: the cursor).
    Track { track: TrackId, at: Option<Samples> },
    /// Below the tracks: a new track.
    Below { at: Option<Samples> },
    /// Pad `pad` (0-based) of an open Sampler's Pads window: an audio file becomes its sample.
    Pad { dev: (TrackId, usize), pad: u8 },
    /// The empty well of an open Sampler's Slices or Instrument view: an audio file is offered to
    /// the view as a dropped file, so it takes the path its Load… takes (#464).
    SamplerWell { dev: (TrackId, usize) },
    /// The keys of an open Sampler's Instrument view key map with zones (#492), at the pointer: an
    /// audio file over free keys becomes a zone over them; over a zone's keys it is refused with the
    /// reason. The key map draws its own preview.
    KeyMap { dev: (TrackId, usize), at: [f32; 2] },
}

/// The status after a drag of audio files released on no target.
pub const HINT_AUDIO: &str = "Drop onto a track lane, header, strip, the device chain or a Sampler pad";
/// The status after a plug-in drag released on no target.
pub const HINT: &str = "Drop onto a track lane, header, strip or the device chain";

#[derive(Debug, Clone)]
pub struct Drag {
    pub payload: Payload,
    pub target: Option<(Target, R4)>,
}

/// A tree row as last drawn, for `ui.inspect` and tests. `rect` is `None` when scrolled out.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct RowLayout {
    pub path: String,
    pub name: String,
    /// The name as drawn: elided with "…" (extension kept) when the row is too narrow.
    pub shown: String,
    /// The type icon drawn before the name (its Lucide name), empty for notes.
    pub icon: String,
    pub kind: Option<Kind>,
    pub depth: usize,
    pub root: bool,
    pub expanded: bool,
    pub selected: bool,
    pub rect: Option<R4>,
    pub info: Option<String>,
    /// A user location's remove button.
    pub remove: Option<R4>,
    /// The selected audio file's preview control.
    pub play: Option<R4>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct PluginRowLayout {
    /// "heading", "vendor", "note" or "plugin".
    pub row: &'static str,
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub format: String,
    pub instrument: bool,
    pub favorite: bool,
    pub selected: bool,
    pub rect: Option<R4>,
    pub star: Option<R4>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ListingInfo {
    pub state: &'static str,
    pub ms: f32,
    pub ui_ms: f32,
    pub entries: usize,
    pub raw: usize,
    pub folders: usize,
    pub hidden: usize,
    pub other: usize,
}

/// Last frame's browser geometry and state.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct BrowserLayout {
    pub visible: bool,
    pub panel: R4,
    pub handle: R4,
    pub tab: Tab,
    pub tab_files: R4,
    pub tab_plugins: R4,
    pub filter: R4,
    pub add_folder: R4,
    pub add_field: R4,
    pub add_ok: R4,
    pub add_browse: R4,
    /// The "Locations" header (a folder row dropped here is added).
    pub locations_header: R4,
    pub list: R4,
    pub rows: Vec<RowLayout>,
    pub plugins: Vec<PluginRowLayout>,
    pub scan: String,
    pub listings: BTreeMap<String, ListingInfo>,
    pub pending: usize,
    /// Directories read since launch (one per expand; never ahead of time).
    pub dirs_read: u64,
    pub headers_read: u64,
    /// The browser's own work per frame, and the gap between frames, at most, while a listing ran.
    pub max_panel_ms_while_listing: f32,
    pub max_frame_gap_ms_while_listing: f32,
    /// The panel asked for a repaint every frame (only while a drag is held).
    pub per_frame_repaint: bool,
    /// The panel asked for a repaint in 100 ms (a listing is still pending).
    pub repaint_after_ms: Option<u64>,
    pub dragging: Option<String>,
    pub drop: Option<R4>,
    pub drop_target: Option<Target>,
    /// The Files tab's preview footer.
    pub preview: preview::PreviewLayout,
}

/// A plug-in the Plug-ins tab offers.
#[derive(Debug, Clone)]
struct PluginItem {
    id: String,
    name: String,
    vendor: String,
    format: &'static str,
    instrument: bool,
    category: String,
}

/// Runtime state of the browser (never saved).
pub struct BrowserState {
    pub listings: HashMap<PathBuf, Listing>,
    pub expanded: BTreeSet<PathBuf>,
    pub filter: String,
    pub plugin_filter: String,
    pub selected: Vec<PathBuf>,
    anchor: Option<PathBuf>,
    pub plugin_selected: Option<String>,
    info: HashMap<PathBuf, Option<FileInfo>>,
    info_pending: HashSet<PathBuf>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    probe_tx: Option<Sender<PathBuf>>,
    pub drag: Option<Drag>,
    /// The Files row context-menu entries as last drawn (for tests and scripts).
    pub menu: Vec<crate::mixer::MenuItem>,
    /// The Add Folder field while it is open.
    pub adding: Option<String>,
    /// The Add Folder field had the keyboard last frame (Escape then closes it).
    add_focused: bool,
    scroll: f32,
    plugin_scroll: f32,
    catalog: Option<(String, Vec<PluginItem>)>,
    pub layout: BrowserLayout,
    dirs_read: u64,
    headers_read: u64,
    max_panel_ms: f32,
    max_gap_ms: f32,
    gap_armed: bool,
    serial: u64,
    pub(crate) ctx: Option<egui::Context>,
    /// The last "Importing …" notice, set when a drop or double-click queues an import.
    pub import_notice: String,
    pub preview: preview::PreviewUi,
}

impl Default for BrowserState {
    fn default() -> Self {
        let (tx, rx) = channel();
        BrowserState {
            listings: HashMap::new(),
            expanded: BTreeSet::new(),
            filter: String::new(),
            plugin_filter: String::new(),
            selected: Vec::new(),
            anchor: None,
            plugin_selected: None,
            info: HashMap::new(),
            info_pending: HashSet::new(),
            tx,
            rx,
            probe_tx: None,
            drag: None,
            menu: Vec::new(),
            adding: None,
            add_focused: false,
            scroll: 0.0,
            plugin_scroll: 0.0,
            catalog: None,
            layout: BrowserLayout::default(),
            dirs_read: 0,
            headers_read: 0,
            max_panel_ms: 0.0,
            max_gap_ms: 0.0,
            gap_armed: false,
            serial: 0,
            ctx: None,
            import_notice: String::new(),
            preview: preview::PreviewUi::default(),
        }
    }
}

impl BrowserState {
    /// A file's length in seconds, when its header has been read for the list.
    pub(crate) fn header_secs(&self, path: &Path) -> Option<f64> {
        self.info.get(path).and_then(|i| i.as_ref()).map(|i| i.secs)
    }

    /// Read `dir` on a background thread (once; a collapse forgets it so the next expand reads it
    /// fresh).
    fn request_listing(&mut self, dir: &Path, ctx: &egui::Context) {
        if matches!(self.listings.get(dir), Some(Listing::Pending { .. } | Listing::Ready { .. })) {
            return;
        }
        let since = Instant::now();
        self.listings.insert(dir.to_path_buf(), Listing::Pending { since });
        self.dirs_read += 1;
        let key = dir.to_path_buf();
        let (tx, dir, ctx) = (self.tx.clone(), dir.to_path_buf(), ctx.clone());
        let spawned = std::thread::Builder::new().name("browser-list".into()).spawn(move || {
            let result = list_dir(&dir);
            let ms = since.elapsed().as_secs_f32() * 1000.0;
            let _ = tx.send(Msg::Listed { dir, result, ms });
            ctx.request_repaint();
        });
        if let Err(e) = spawned {
            self.listings.insert(key, Listing::Failed(e.to_string()));
        }
    }

    /// Ask the header reader for `path`'s length and channels.
    fn request_info(&mut self, path: &Path, ctx: &egui::Context) {
        if self.info.contains_key(path) || self.info_pending.contains(path) {
            return;
        }
        if self.probe_tx.is_none() {
            let (ptx, prx) = channel::<PathBuf>();
            let (out, ctx) = (self.tx.clone(), ctx.clone());
            let spawned = std::thread::Builder::new().name("browser-headers".into()).spawn(move || {
                while let Ok(p) = prx.recv() {
                    let info = read_info(&p);
                    if out.send(Msg::Info { path: p, info }).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            });
            if spawned.is_err() {
                return;
            }
            self.probe_tx = Some(ptx);
        }
        if let Some(tx) = &self.probe_tx
            && tx.send(path.to_path_buf()).is_ok()
        {
            self.info_pending.insert(path.to_path_buf());
            self.headers_read += 1;
        }
    }

    /// Take what the background threads sent.
    fn poll(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Listed { dir, result, ms } => {
                    // A listing collapsed (forgotten) while it ran is dropped.
                    let Some(Listing::Pending { since }) = self.listings.get(&dir) else { continue };
                    let ui_ms = since.elapsed().as_secs_f32() * 1000.0;
                    let l = match result {
                        Ok(list) => Listing::Ready { list, ms, ui_ms },
                        Err(e) => Listing::Failed(e),
                    };
                    self.listings.insert(dir, l);
                }
                Msg::Info { path, info } => {
                    self.info_pending.remove(&path);
                    self.info.insert(path, info);
                }
            }
        }
    }

    /// Forget the listings (a pending one included: its late result is discarded), expansion and
    /// selection under `dir`. With `include_dir` the folder's own entries go too. The header
    /// cache stays: it is keyed by file path and never goes stale the way a listing does.
    fn forget_subtree(&mut self, dir: &Path, include_dir: bool) {
        let under = |p: &Path| p.starts_with(dir) && (include_dir || p != dir);
        self.listings.retain(|p, _| !under(p));
        self.expanded.retain(|p| !under(p));
        self.selected.retain(|p| !under(p));
        if self.anchor.as_ref().is_some_and(|a| under(a)) {
            self.anchor = None;
        }
    }

    fn pending(&self) -> usize {
        self.listings.values().filter(|l| matches!(l, Listing::Pending { .. })).count()
    }

    /// The header facts of `path`, if read.
    pub fn info(&self, path: &Path) -> Option<FileInfo> {
        self.info.get(path).copied().flatten()
    }
}

/// Read one directory: no recursion, no file contents. Hidden and system entries are left out.
pub fn list_dir(dir: &Path) -> Result<ListResult, String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut out = ListResult::default();
    for e in rd.flatten() {
        out.raw += 1;
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(ft) = e.file_type() else { continue };
        let is_dir = ft.is_dir() || (ft.is_symlink() && e.path().is_dir());
        out.folders += usize::from(is_dir);
        if name.starts_with('.') || hidden(&e) {
            out.hidden += 1;
            continue;
        }
        match kind_of(&name, is_dir) {
            Some(kind) => out.entries.push(Entry { lower: name.to_lowercase(), name, kind }),
            None => out.other += 1,
        }
    }
    out.entries.sort_by(|a, b| (a.kind != Kind::Folder).cmp(&(b.kind != Kind::Folder)).then_with(|| a.lower.cmp(&b.lower)));
    Ok(out)
}

#[cfg(windows)]
fn hidden(e: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    // FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM; on Windows the entry's metadata comes with
    // the directory listing (no extra read).
    e.metadata().is_ok_and(|m| m.file_attributes() & 0x6 != 0)
}

#[cfg(not(windows))]
fn hidden(_: &std::fs::DirEntry) -> bool {
    false
}

/// What a user-typed folder becomes: trimmed, unquoted, and `D:` read as `D:\`.
pub fn normalize_location(s: &str) -> Option<String> {
    let t = s.trim().trim_matches('"').trim();
    if t.is_empty() {
        return None;
    }
    let t = if t.len() == 2 && t.ends_with(':') { format!("{t}\\") } else { t.to_string() };
    Some(t)
}

fn r4(r: Rect) -> R4 {
    [r.min.x, r.min.y, r.max.x, r.max.y]
}

fn rect(r: R4) -> Rect {
    Rect::from_min_max(pos2(r[0], r[1]), pos2(r[2], r[3]))
}

/// `name` fitted to `width`: when too wide, the stem is cut and "…" put before the extension
/// ("Kick Automa….wav"), so the file type stays visible.
fn elide(p: &egui::Painter, name: &str, font: &FontId, width: f32) -> String {
    let w = |s: &str| p.layout_no_wrap(s.to_string(), font.clone(), TOKENS.text).size().x;
    if w(name) <= width {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    let chars: Vec<char> = stem.chars().collect();
    for n in (0..chars.len()).rev() {
        let cand = format!("{}…{ext}", chars[..n].iter().collect::<String>().trim_end());
        if w(&cand) <= width {
            return cand;
        }
    }
    format!("…{ext}")
}

pub(crate) fn file_name(p: &Path) -> String {
    p.file_name().map_or_else(|| p.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

/// A row of the Files tree.
struct Row {
    path: PathBuf,
    name: String,
    kind: Kind,
    depth: usize,
    /// A location: `Some(Some(i))` for the user's i-th, `Some(None)` for the session's folder.
    root: Option<Option<usize>>,
}

impl StudioApp {
    /// The session's Audio Files folder, once the session has been saved.
    pub fn session_audio_folder(&self) -> Option<PathBuf> {
        self.engine.path.as_ref()?;
        self.engine.session().folder.as_ref().map(|f| f.join("Audio Files"))
    }

    /// Show or hide the browser (Ctrl+Alt+B, View › Browser).
    pub fn toggle_browser(&mut self) {
        self.ui.browser.show = !self.ui.browser.show;
        if !self.ui.browser.show {
            self.browser.drag = None;
        }
    }

    /// Add a folder to Locations (a view preference).
    pub fn add_location(&mut self, typed: &str) -> bool {
        let Some(loc) = normalize_location(typed) else { return false };
        if self.ui.browser.locations.iter().any(|l| l.eq_ignore_ascii_case(&loc)) {
            self.status.set(format!("{loc} is already in Locations"));
            return false;
        }
        self.ui.browser.locations.push(loc.clone());
        self.status.set(format!("Added {loc} to Locations"));
        true
    }

    pub fn remove_location(&mut self, i: usize) {
        if i < self.ui.browser.locations.len() {
            let loc = self.ui.browser.locations.remove(i);
            let p = PathBuf::from(&loc);
            self.browser.forget_subtree(&p, true);
            self.status.set(format!("Removed {loc} from Locations"));
        }
    }

    /// Expand or collapse a folder. Expanding reads it on a background thread; collapsing
    /// forgets its entries, so the next expand reads it fresh.
    pub fn toggle_folder(&mut self, dir: &Path, ctx: &egui::Context) {
        if self.browser.expanded.contains(dir) {
            self.browser.forget_subtree(dir, true);
        } else {
            self.browser.expanded.insert(dir.to_path_buf());
            self.browser.request_listing(dir, ctx);
        }
    }

    /// Import audio files at `at`: onto `track` (an audio track), or onto a new track when
    /// `track` is `None`. Several files go one after another on the same track. The files are
    /// prepared in the background and committed in order, one undo step each (see `import`).
    /// Maschine/Kontakt files are left out here; whether any other file is audio is the engine's
    /// call (it reads a file by its contents), and a refusal gives its reason.
    pub fn import_files(&mut self, files: &[PathBuf], track: Option<TrackId>, at: Samples) -> Result<(), String> {
        let (ok, closed): (Vec<&PathBuf>, Vec<&PathBuf>) = files.iter().partition(|p| kind_of(&p.to_string_lossy(), false) != Some(Kind::Closed));
        if ok.is_empty() {
            let what = closed.first().map_or("Nothing to import".to_string(), |p| refusal(p));
            self.status.set(what.clone());
            return Err(what);
        }
        if let Some(t) = track {
            let s = self.engine.session();
            let Some(tr) = s.track(t) else {
                self.status.set("The track was deleted: drop the files again");
                return Err(self.status.last_text());
            };
            if tr.kind != TrackKind::Audio {
                self.status.set(format!("{} is not an audio track: drop audio files on an audio track or below the tracks", tr.name));
                return Err(self.status.last_text());
            }
        }
        let what = if ok.len() == 1 { file_name(ok[0]) } else { format!("{} files", ok.len()) };
        let files: Vec<PathBuf> = ok.into_iter().cloned().collect();
        self.queue_imports(&files, track, at.max(0), closed.len())?;
        self.status.set(format!("Importing {what}…"));
        self.browser.import_notice = self.status.last_text();
        Ok(())
    }

    /// Double-click on a file: import at the cursor on the focused (or cursor's) audio track, or
    /// on a new track when neither is an audio track.
    pub fn import_at_cursor(&mut self, files: &[PathBuf]) -> Result<(), String> {
        let s = self.engine.session_arc();
        let audio = |t: &TrackId| s.track(*t).is_some_and(|t| t.kind == TrackKind::Audio);
        let track = [self.focus_track(), self.cursor_track()].into_iter().flatten().find(audio);
        self.import_files(files, track, self.cursor())
    }

    /// What lies under `pos` for a drop, from last frame's editor windows, arrangement, mixer and
    /// device layouts. An editor window on top at `pos` comes first and takes the drop whole:
    /// `audio` (the payload holds an audio file) lands on a Sampler pad or an empty Sampler view's
    /// well, anything else over a window is no target (nothing behind a window is reached).
    pub(crate) fn drop_target(&self, ctx: &egui::Context, pos: Pos2, snap: bool, audio: bool) -> Option<(Target, R4)> {
        if let Some(key) = self.editor_window_at(ctx, pos) {
            return if audio { self.editor_target(key, pos) } else { None };
        }
        let m = &self.mixer.layout;
        if m.visible {
            // The Main strip of a session with no Master track is the main bus, no track (its
            // `track` is 0, an id no track has): no target, as the mixer's empty area.
            for s in m.strips.iter().chain(m.master.iter()).filter(|s| s.track != 0) {
                if rect(s.rect).contains(pos) {
                    return Some((Target::Track { track: TrackId(s.track), at: None }, s.rect));
                }
            }
            if rect(m.area).contains(pos) {
                return None;
            }
        }
        let d = &self.mixer.devices;
        if d.visible && rect(d.area).contains(pos) {
            return d.track.map(|t| (Target::Track { track: TrackId(t), at: None }, d.area));
        }
        if self.ui.mixer_full || self.keys.layout.visible && rect(self.keys.layout.pane).contains(pos) {
            return None;
        }
        let l = &self.arrange.layout;
        let (tl, list) = (rect(l.timeline), rect(l.track_list));
        let time = |x: f32| {
            let at = (l.scroll + (f64::from(x - tl.min.x) * l.samples_per_px).round() as Samples).max(0);
            if snap { snap_to_beat(self, at) } else { at }
        };
        for row in &l.tracks {
            if tl.contains(pos) && rect(row.lane).contains(pos) {
                return Some((Target::Track { track: TrackId(row.id), at: Some(time(pos.x)) }, row.lane));
            }
            if list.contains(pos) && rect(row.header).contains(pos) {
                return Some((Target::Track { track: TrackId(row.id), at: None }, row.header));
            }
        }
        let bottom = l.tracks.last().map_or(tl.min.y, |r| r.lane[3]);
        if pos.y >= bottom && (tl.contains(pos) || list.contains(pos)) {
            let band = [list.min.x, bottom, tl.max.x, (bottom + 40.0).min(tl.max.y)];
            return Some((Target::Below { at: tl.contains(pos).then(|| time(pos.x)) }, band));
        }
        None
    }

    /// The editor window on top at `pos`: egui's own layer order (`layer_id_at`) over the editor
    /// layers drawn last frame, the list the #368 drop router keeps.
    fn editor_window_at(&self, ctx: &egui::Context, pos: Pos2) -> Option<(TrackId, usize)> {
        let top = ctx.layer_id_at(pos)?;
        self.builtin_editor.drops.windows.iter().find(|(layer, _)| *layer == top).map(|(_, key)| *key)
    }

    /// Where an audio file over the editor window `key` lands: the pad under `pos` in a Pads
    /// window, the well under `pos` of an empty Slices bench or Instrument key map (outlined on
    /// the well), the keys of a key map with zones (#492: the map previews the landing itself), else
    /// nothing (the window refuses it, as a view with content refuses a dropped file).
    fn editor_target(&self, key: (TrackId, usize), pos: Pos2) -> Option<(Target, R4)> {
        let w = self.builtin_editor.windows.iter().find(|w| w.key == key)?;
        let s = w.sampler.as_ref()?;
        let empty = s.slices.as_ref().and_then(|b| b.empty).or_else(|| s.instrument.as_ref().and_then(|i| i.key_map.empty));
        if let Some((well, _)) = empty {
            return crate::sampler_panel::grid_rect(well).contains(pos).then_some((Target::SamplerWell { dev: key }, well));
        }
        if let Some(k) = s.instrument.as_ref().map(|i| &i.key_map)
            && crate::sampler_panel::instrument::key_map_drop::key_under(k, pos).is_some()
        {
            return Some((Target::KeyMap { dev: key, at: [pos.x, pos.y] }, k.well));
        }
        let pad = s.pads.iter().find(|r| crate::sampler_panel::grid_rect(r.pad.rect).contains(pos))?;
        Some((Target::Pad { dev: key, pad: pad.index }, pad.pad.rect))
    }

    /// Run a finished drag.
    fn drop_payload(&mut self, payload: Payload, target: Target) {
        match payload {
            Payload::Files(files) => {
                let (track, at) = match target {
                    Target::Track { track, at } => (Some(track), at),
                    Target::Below { at } => (None, at),
                    Target::Pad { dev, pad } => {
                        // The pad's own drop (#368): its zone takes the first audio file, one step.
                        if let Some(p) = first_audio(&files) {
                            crate::sampler_panel::drop_file_on_pad(self, dev, pad, &p.to_string_lossy());
                        }
                        return;
                    }
                    Target::SamplerWell { dev } => {
                        // The view's own dropped-file path, next frame: the slice loop or a new zone.
                        if let Some(p) = first_audio(&files) {
                            crate::drops::offer_next(self, dev, p.clone(), None);
                        }
                        return;
                    }
                    Target::KeyMap { dev, at } => {
                        // The same path at the pointer: a zone over the free keys there, or the reason.
                        if let Some(p) = first_audio(&files) {
                            crate::drops::offer_next(self, dev, p.clone(), Some(egui::pos2(at[0], at[1])));
                        }
                        return;
                    }
                };
                let _ = self.import_files(&files, track, at.unwrap_or_else(|| self.cursor()));
            }
            Payload::Plugin { id, name, instrument } => {
                let _ = self.drop_plugin(&id, &name, instrument, target);
            }
        }
    }
}

/// The first audio file of a drag.
fn first_audio(files: &[PathBuf]) -> Option<&PathBuf> {
    files.iter().find(|p| kind_of(&p.to_string_lossy(), false) == Some(Kind::Audio))
}

/// Why a file can't be imported.
fn refusal(p: &Path) -> String {
    match kind_of(&p.to_string_lossy(), false) {
        Some(Kind::Closed) => {
            format!("{}: Maschine/Kontakt files are not supported (their samples are WAV files you can drag instead)", file_name(p))
        }
        _ => format!("{}: not an audio file this app imports", file_name(p)),
    }
}

/// The nearest beat to `at`.
fn snap_to_beat(app: &StudioApp, at: Samples) -> Samples {
    let s = app.engine.session();
    let q = transit_time::TICKS_PER_QUARTER;
    let t = s.tempo.samples_to_ticks(at, s.sample_rate);
    let beat = ((t as f64 / q as f64).round() as i64) * q;
    s.tempo.tick_to_samples(beat.max(0), s.sample_rate)
}

/// `2.1.1`: bar, beat, sixteenth.
pub fn bbs(app: &StudioApp, at: Samples) -> String {
    let s = app.engine.session();
    let bb = s.tempo.bar_beat_at(at.max(0), s.sample_rate);
    format!("{}.{}.{}", bb.bar, bb.beat, bb.tick / (transit_time::TICKS_PER_QUARTER / 4) + 1)
}

/// Ctrl+Alt+B shows and hides the browser; Escape closes the Add Folder field it is typing in.
pub fn shortcuts(app: &mut StudioApp, ctx: &egui::Context) {
    // egui drops the field's focus on Escape before the frame runs, so this goes first.
    if app.browser.adding.is_some() && app.browser.add_focused && pressed(ctx, A::BrowserCancel) {
        app.browser.adding = None;
        app.browser.add_focused = false;
        return;
    }
    // Escape during a drag cancels it: no drop, no message (and no other Escape action).
    if app.browser.drag.is_some() && pressed(ctx, A::BrowserCancel) {
        app.browser.drag = None;
        return;
    }
    // Escape while files are being imported cancels them (L30).
    if app.imports.active() && !ctx.egui_wants_keyboard_input() && app.dialog.is_none() && pressed(ctx, A::BrowserCancel) {
        app.cancel_imports(None);
        return;
    }
    // Escape while a file previews stops it (#211).
    if app.browser.preview.path.is_some() && !ctx.egui_wants_keyboard_input() && app.dialog.is_none() && pressed(ctx, A::BrowserCancel) {
        app.preview_stop();
        return;
    }
    if ctx.egui_wants_keyboard_input() || app.dialog.is_some() {
        return;
    }
    if pressed(ctx, A::ToggleBrowser) {
        app.toggle_browser();
    }
}

/// The browser panel, on the left between the transport and the status bar. Call before the
/// bottom panes and the arrangement.
pub fn panel(app: &mut StudioApp, ui: &mut Ui) {
    let t0 = Instant::now();
    let ctx = ui.ctx().clone();
    app.browser.poll();
    app.preview_frame();
    drive_drag(app, &ctx);
    let listing = app.browser.pending() > 0;
    if listing {
        // The first frame after the request follows whatever idle time came before it.
        let gap = ctx.input(|i| i.unstable_dt) * 1000.0;
        if app.browser.gap_armed {
            app.browser.max_gap_ms = app.browser.max_gap_ms.max(gap);
        }
        app.browser.gap_armed = true;
        // Poll, don't spin: the lister wakes the UI itself when it answers.
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    } else {
        app.browser.gap_armed = false;
    }
    if app.ui.browser.show {
        let w = app.ui.browser.width.clamp(MIN_W, MAX_W);
        egui::Panel::left("browser").exact_size(w).resizable(false).frame(egui::Frame::NONE.fill(TOKENS.panel)).show(ui, |ui| body(app, ui));
    } else {
        app.browser.layout.visible = false;
        app.browser.layout.rows.clear();
        app.browser.layout.plugins.clear();
    }
    let b = &mut app.browser;
    b.ctx = Some(ctx.clone());
    b.layout.per_frame_repaint = b.drag.is_some();
    b.layout.repaint_after_ms = listing.then_some(100);
    let mut listings = BTreeMap::new();
    for (p, l) in &b.listings {
        let info = match l {
            Listing::Pending { .. } => ListingInfo { state: "pending", ..ListingInfo::default() },
            Listing::Failed(_) => ListingInfo { state: "failed", ..ListingInfo::default() },
            Listing::Ready { list, ms, ui_ms } => ListingInfo {
                state: "ready",
                ms: *ms,
                ui_ms: *ui_ms,
                entries: list.entries.len(),
                raw: list.raw,
                folders: list.folders,
                hidden: list.hidden,
                other: list.other,
            },
        };
        listings.insert(p.to_string_lossy().into_owned(), info);
    }
    b.layout.listings = listings;
    b.layout.pending = b.pending();
    b.layout.dirs_read = b.dirs_read;
    b.layout.headers_read = b.headers_read;
    b.layout.max_frame_gap_ms_while_listing = b.max_gap_ms;
    b.layout.dragging = b.drag.as_ref().map(|d| match &d.payload {
        Payload::Files(f) if f.len() == 1 => file_name(&f[0]),
        Payload::Files(f) => format!("{} files", f.len()),
        Payload::Plugin { name, .. } => name.clone(),
    });
    b.layout.drop = b.drag.as_ref().and_then(|d| d.target.map(|t| t.1));
    b.layout.drop_target = b.drag.as_ref().and_then(|d| d.target.map(|t| t.0));
    if listing {
        b.max_panel_ms = b.max_panel_ms.max(t0.elapsed().as_secs_f32() * 1000.0);
    }
    b.layout.max_panel_ms_while_listing = b.max_panel_ms;
}

/// A drag out of the browser: while held, show where it would land; on release, drop it there.
fn drive_drag(app: &mut StudioApp, ctx: &egui::Context) {
    let Some(drag) = app.browser.drag.clone() else { return };
    // A dialog holds the app (#770): the drag is cancelled at once and lands nowhere.
    if crate::modal::up(ctx) {
        app.browser.drag = None;
        return;
    }
    let (down, pos, shift) = ctx.input(|i| (i.pointer.primary_down(), i.pointer.latest_pos(), i.modifiers.shift));
    let audio = matches!(&drag.payload, Payload::Files(f) if first_audio(f).is_some());
    let target = pos.and_then(|p| app.drop_target(ctx, p, !shift, audio));
    if down {
        if let Some(d) = &mut app.browser.drag {
            d.target = target;
        }
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("browser-drag")));
        match target {
            // A pad shows the Pad's selected border (2 px `signal`): the kit has no drop-hover state.
            // The key map draws its own preview (the free keys dashed, or the refused key).
            Some((Target::KeyMap { .. }, _)) => {}
            Some((Target::Pad { .. }, r)) => {
                let w = crate::widgets::pad::SELECTED_WIDTH;
                p.rect_stroke(rect(r), crate::widgets::pad::RADIUS, Stroke::new(w, TOKENS.signal), StrokeKind::Inside);
            }
            Some((_, r)) => {
                p.rect_stroke(rect(r).shrink(1.0), crate::theme::RADIUS_SM, Stroke::new(2.0, TOKENS.accent), StrokeKind::Inside);
            }
            None => {}
        }
        if let Some(pos) = pos {
            let label = match &drag.payload {
                Payload::Files(f) if f.len() == 1 => file_name(&f[0]),
                Payload::Files(f) => format!("{} files", f.len()),
                Payload::Plugin { name, .. } => name.clone(),
            };
            let at = pos + vec2(14.0, 10.0);
            let galley = p.layout_no_wrap(label, FontId::proportional(12.0), TOKENS.text);
            let r = Rect::from_min_size(at, galley.size() + vec2(12.0, 6.0));
            p.rect_filled(r, crate::theme::RADIUS, TOKENS.panel_raised);
            p.galley(at + vec2(6.0, 3.0), galley, TOKENS.text);
        }
        ctx.set_cursor_icon(if target.is_some() { CursorIcon::Grabbing } else { CursorIcon::NoDrop });
        ctx.request_repaint();
        return;
    }
    app.browser.drag = None;
    if let Some((t, _)) = target {
        app.drop_payload(drag.payload, t);
    } else {
        app.status.set(if audio { HINT_AUDIO } else { HINT }.to_string());
    }
}

fn body(app: &mut StudioApp, ui: &mut Ui) {
    let area = ui.max_rect();
    let mut layout = BrowserLayout { visible: true, panel: r4(area), tab: app.ui.browser.tab, ..BrowserLayout::default() };
    let p = ui.painter().clone();
    p.line_segment([pos2(area.max.x - 0.5, area.min.y), pos2(area.max.x - 0.5, area.max.y)], Stroke::new(1.0, TOKENS.line));
    // Tabs.
    let tabs_r = Rect::from_min_size(area.min, vec2(area.width(), 28.0));
    let half = (tabs_r.width() - 6.0) / 2.0;
    for (i, (label, tab)) in [("Files", Tab::Files), ("Plug-ins", Tab::Plugins)].into_iter().enumerate() {
        let r = Rect::from_min_size(pos2(tabs_r.min.x + i as f32 * half, tabs_r.min.y), vec2(half, tabs_r.height()));
        let resp = ui.interact(r, ui.id().with(("browser_tab", i)), Sense::click());
        let on = app.ui.browser.tab == tab;
        let ink = if on || resp.hovered() { TOKENS.text } else { TOKENS.text_dim };
        p.text(r.center(), Align2::CENTER_CENTER, label, FontId::proportional(12.5), ink);
        if on {
            p.line_segment([pos2(r.min.x + 10.0, r.max.y - 1.5), pos2(r.max.x - 10.0, r.max.y - 1.5)], Stroke::new(2.0, TOKENS.accent));
        }
        if resp.clicked() {
            app.ui.browser.tab = tab;
        }
        if i == 0 {
            layout.tab_files = r4(r);
        } else {
            layout.tab_plugins = r4(r);
        }
    }
    p.line_segment([pos2(area.min.x, tabs_r.max.y), pos2(area.max.x, tabs_r.max.y)], Stroke::new(1.0, TOKENS.line));
    // Filter box (one per tab).
    let fr = Rect::from_min_max(pos2(area.min.x + 8.0, tabs_r.max.y + 6.0), pos2(area.max.x - 10.0, tabs_r.max.y + 28.0));
    let files = app.ui.browser.tab == Tab::Files;
    {
        let text = if files { &mut app.browser.filter } else { &mut app.browser.plugin_filter };
        let id = ui.id().with(if files { "browser_filter" } else { "browser_plugin_filter" });
        let margin = egui::Margin { left: 24, right: 4, top: 2, bottom: 2 };
        crate::chrome::field(ui, |ui| {
            ui.put(fr, egui::TextEdit::singleline(text).id(id).hint_text("Filter").margin(margin).desired_width(fr.width()))
        });
        crate::icons::paint(&p, pos2(fr.min.x + 12.0, fr.center().y), Icon::Filter, 13.0, TOKENS.text_dim);
    }
    layout.filter = r4(fr);
    let mut top = fr.max.y + 6.0;
    if files {
        top = locations_bar(app, ui, &p, area, top, &mut layout);
    } else {
        layout.scan = scan_note().unwrap_or_default();
    }
    let bottom = if files { area.max.y - preview::FOOTER_H } else { area.max.y };
    let list = Rect::from_min_max(pos2(area.min.x, top), pos2(area.max.x - 4.0, bottom));
    layout.list = r4(list);
    if files {
        tree(app, ui, list, &mut layout);
        let foot = Rect::from_min_max(pos2(area.min.x, bottom), pos2(area.max.x - 4.0, area.max.y));
        let shown = app.browser.preview.path.clone().or_else(|| app.browser.selected.first().cloned());
        let info = shown.and_then(|s| app.browser.info(&s));
        layout.preview = preview::footer(app, ui, foot, info);
    } else {
        plugins(app, ui, list, &mut layout);
    }
    // Width: drag the right edge.
    let handle = Rect::from_min_max(pos2(area.max.x - 5.0, area.min.y), pos2(area.max.x + 1.0, area.max.y));
    let resp = ui.interact(handle, ui.id().with("browser_width"), Sense::drag());
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        p.line_segment([pos2(area.max.x - 1.0, area.min.y), pos2(area.max.x - 1.0, area.max.y)], Stroke::new(2.0, TOKENS.accent));
    }
    if resp.dragged() {
        let w = app.ui.browser.width.clamp(MIN_W, MAX_W);
        app.ui.browser.width = (w + resp.drag_delta().x).clamp(MIN_W, MAX_W);
    }
    layout.handle = r4(handle);
    let keep = std::mem::take(&mut app.browser.layout);
    app.browser.layout = BrowserLayout { listings: keep.listings, ..layout };
}

/// "Locations" with "+" (Add Folder); while adding, a path field with Add and Browse….
fn locations_bar(app: &mut StudioApp, ui: &mut Ui, p: &egui::Painter, area: Rect, top: f32, layout: &mut BrowserLayout) -> f32 {
    let bar = Rect::from_min_max(pos2(area.min.x + 8.0, top), pos2(area.max.x - 10.0, top + 20.0));
    p.text(bar.left_center(), Align2::LEFT_CENTER, "Locations", FontId::proportional(10.5), TOKENS.text_dim);
    layout.locations_header = r4(bar);
    let plus = Rect::from_min_size(pos2(bar.max.x - 20.0, bar.min.y + 1.0), vec2(20.0, 18.0));
    let resp = ui.interact(plus, ui.id().with("browser_add_folder"), Sense::click());
    p.rect_filled(plus, crate::theme::RADIUS, if resp.hovered() { TOKENS.button_hover } else { TOKENS.button });
    crate::icons::paint(p, plus.center(), Icon::Plus, 14.0, TOKENS.text);
    if resp.on_hover_text("Add Folder…").clicked() {
        app.browser.adding = if app.browser.adding.is_some() { None } else { Some(String::new()) };
    }
    layout.add_folder = r4(plus);
    let mut y = bar.max.y + 4.0;
    if app.browser.adding.is_some() {
        let browse_w = if app.services.pick_open.is_some() { 64.0 } else { 0.0 };
        let field = Rect::from_min_max(pos2(bar.min.x, y), pos2(bar.max.x - 44.0 - browse_w, y + 22.0));
        let ok = Rect::from_min_size(pos2(field.max.x + 4.0, y), vec2(40.0, 22.0));
        let id = ui.id().with("browser_add_field");
        let mut text = app.browser.adding.take().unwrap_or_default();
        let fresp = crate::chrome::field(ui, |ui| {
            ui.put(field, egui::TextEdit::singleline(&mut text).id(id).hint_text("Folder path, e.g. D:\\").desired_width(field.width()))
        });
        let enter = fresp.lost_focus() && crate::modal::reaches(ui) && ui.input(|i| crate::shortcuts::hit(i, A::BrowserAddFolder));
        let oresp = ui.interact(ok, ui.id().with("browser_add_ok"), Sense::click());
        p.rect_filled(ok, crate::theme::RADIUS, if oresp.hovered() { TOKENS.button_hover } else { TOKENS.button });
        p.text(ok.center(), Align2::CENTER_CENTER, "Add", FontId::proportional(11.5), TOKENS.text);
        let mut done = false;
        if (enter || oresp.clicked()) && app.add_location(&text) {
            done = true;
        }
        if browse_w > 0.0 {
            let br = Rect::from_min_size(pos2(ok.max.x + 4.0, y), vec2(browse_w - 4.0, 22.0));
            let bresp = ui.interact(br, ui.id().with("browser_add_browse"), Sense::click());
            p.rect_filled(br, crate::theme::RADIUS, if bresp.hovered() { TOKENS.button_hover } else { TOKENS.button });
            p.text(br.center(), Align2::CENTER_CENTER, "Browse…", FontId::proportional(11.5), TOKENS.text);
            if bresp.clicked()
                && let Some(dir) = app.os_pick_open("folder", None)
                && app.add_location(&dir)
            {
                done = true;
            }
            layout.add_browse = r4(br);
        }
        app.browser.add_focused = crate::widgets::value_typing::holds_keyboard(&fresp);
        if !done {
            app.browser.adding = Some(text);
        }
        layout.add_field = r4(field);
        layout.add_ok = r4(ok);
        y = field.max.y + 4.0;
    }
    y
}

/// The rows of the Files tree, in display order.
fn tree_rows(app: &StudioApp) -> Vec<Row> {
    let b = &app.browser;
    let f = b.filter.trim().to_lowercase();
    let mut out = Vec::new();
    let roots = app.ui.browser.locations.iter().enumerate().map(|(i, l)| (PathBuf::from(l), l.clone(), Some(i)));
    let session = app.session_audio_folder().map(|p| (p, "Audio Files (this session)".to_string(), None));
    for (path, name, user) in roots.chain(session) {
        let expanded = b.expanded.contains(&path);
        out.push(Row { path: path.clone(), name, kind: Kind::Folder, depth: 0, root: Some(user) });
        if expanded {
            walk(b, &path, 1, &f, false, &mut out);
        }
    }
    out
}

/// The rows under `dir` that pass the filter: an entry whose name matches shows with everything
/// expanded under it; a folder also shows when something under it matches.
fn walk(b: &BrowserState, dir: &Path, depth: usize, f: &str, forced: bool, out: &mut Vec<Row>) -> bool {
    let all = f.is_empty() || forced;
    let note = |out: &mut Vec<Row>, text: String| {
        if all {
            out.push(Row { path: dir.join(format!("<{text}>")), name: text, kind: Kind::Note, depth, root: None });
        }
    };
    match b.listings.get(dir) {
        None | Some(Listing::Pending { .. }) => {
            note(out, "Listing…".into());
            false
        }
        Some(Listing::Failed(e)) => {
            note(out, format!("Can't read this folder ({e})"));
            false
        }
        Some(Listing::Ready { list, .. }) => {
            if list.entries.is_empty() {
                note(out, "No folders or audio files".into());
            }
            let mut any = false;
            for e in &list.entries {
                let path = dir.join(&e.name);
                let m = all || e.lower.contains(f);
                if e.kind == Kind::Folder {
                    let mut sub = Vec::new();
                    let below = b.expanded.contains(&path) && walk(b, &path, depth + 1, f, m, &mut sub);
                    if m || below {
                        out.push(Row { path, name: e.name.clone(), kind: e.kind, depth, root: None });
                        out.append(&mut sub);
                        any = true;
                    }
                } else if m {
                    out.push(Row { path, name: e.name.clone(), kind: e.kind, depth, root: None });
                    any = true;
                }
            }
            any
        }
    }
}

/// Wheel scroll of a list: returns the new offset.
fn wheel(ui: &Ui, area: Rect, scroll: f32, content_h: f32) -> f32 {
    let hovered = ui.rect_contains_pointer(area);
    let dy = if hovered { ui.input(|i| i.smooth_scroll_delta.y) } else { 0.0 };
    (scroll - dy).clamp(0.0, (content_h - area.height()).max(0.0))
}

fn tree(app: &mut StudioApp, ui: &mut Ui, area: Rect, layout: &mut BrowserLayout) {
    let ctx = ui.ctx().clone();
    let rows = tree_rows(app);
    let content_h = rows.len() as f32 * ROW_H + 8.0;
    app.browser.scroll = wheel(ui, area, app.browser.scroll, content_h);
    let p = ui.painter().with_clip_rect(area);
    if rows.is_empty() {
        p.text(
            area.min + vec2(12.0, 14.0),
            Align2::LEFT_CENTER,
            "Add a folder with + to browse its samples",
            FontId::proportional(11.5),
            TOKENS.text_dim,
        );
    }
    let mods = ui.input(|i| i.modifiers);
    let mut clicked_file: Option<(usize, bool, bool)> = None;
    let mut toggle: Option<PathBuf> = None;
    let mut remove: Option<usize> = None;
    let mut double: Option<PathBuf> = None;
    let mut drag_from: Option<PathBuf> = None;
    let mut menu_act: Option<locations::Act> = None;
    let mut play: Option<PathBuf> = None;
    app.browser.menu.clear();
    let header = rect(layout.locations_header);
    for (i, row) in rows.iter().enumerate() {
        let y = area.min.y + i as f32 * ROW_H - app.browser.scroll;
        let r = Rect::from_min_size(pos2(area.min.x, y), vec2(area.width(), ROW_H));
        let selected = app.browser.selected.contains(&row.path);
        let expanded = row.kind == Kind::Folder && app.browser.expanded.contains(&row.path);
        let mut out = RowLayout {
            path: row.path.to_string_lossy().into_owned(),
            name: row.name.clone(),
            shown: row.name.clone(),
            kind: Some(row.kind),
            depth: row.depth,
            root: row.root.is_some(),
            expanded,
            selected,
            ..RowLayout::default()
        };
        if row.kind == Kind::Audio
            && let Some(info) = app.browser.info.get(&row.path)
        {
            out.info = Some(info.map_or_else(|| "–".to_string(), |i| i.label()));
        }
        if r.max.y < area.min.y || r.min.y > area.max.y {
            layout.rows.push(out);
            continue;
        }
        out.rect = Some(r4(r));
        let resp = ui.interact(r.intersect(area), ui.id().with(("browser_row", &row.path, row.root.is_some())), Sense::click_and_drag());
        if selected {
            p.rect_filled(r, 0.0, TOKENS.accent.gamma_multiply(0.28));
        } else if resp.hovered() && row.kind != Kind::Note {
            p.rect_filled(r, 0.0, TOKENS.button);
        }
        let x = r.min.x + 8.0 + row.depth as f32 * INDENT;
        let c = pos2(x + 5.0, r.center().y);
        if row.kind == Kind::Folder {
            crate::icons::paint(&p, c, if expanded { Icon::ChevronDown } else { Icon::ChevronRight }, 12.0, TOKENS.text_dim);
        }
        let ink = match row.kind {
            Kind::Folder | Kind::Audio => TOKENS.text,
            Kind::Closed | Kind::Note => TOKENS.text_dim.gamma_multiply(0.75),
        };
        let right = match row.kind {
            Kind::Audio => {
                if !app.browser.info.contains_key(&row.path) {
                    app.browser.request_info(&row.path, &ctx);
                }
                out.info.clone().unwrap_or_default()
            }
            Kind::Closed => "Maschine/Kontakt (not supported)".to_string(),
            _ => String::new(),
        };
        // The selected audio file's preview control sits at the row's end, the facts before it.
        let play_w = if selected && row.kind == Kind::Audio { 22.0 } else { 0.0 };
        let right_w = play_w + if right.is_empty() { 0.0 } else { (right.chars().count() as f32 * 5.6).min(r.width() * 0.55) };
        // The entry's type: folder (open or closed), audio file, or a file we can't use.
        let kind_icon = match row.kind {
            Kind::Folder if expanded => Some(Icon::FolderOpen),
            Kind::Folder => Some(Icon::Folder),
            Kind::Audio => Some(Icon::FileAudio),
            Kind::Closed => Some(Icon::File),
            Kind::Note => None,
        };
        if let Some(i) = kind_icon {
            crate::icons::paint(&p, pos2(x + 20.0, r.center().y), i, 13.0, ink);
            out.icon = i.name().to_string();
        }
        let name_x = if kind_icon.is_some() { x + 30.0 } else { x + 14.0 };
        let name_r = Rect::from_min_max(pos2(name_x, r.min.y), pos2(r.max.x - 10.0 - right_w, r.max.y));
        let size = if row.root.is_some() { 12.5 } else { 12.0 };
        let font = FontId::proportional(size);
        let shown = elide(&p, &row.name, &font, name_r.width());
        p.with_clip_rect(name_r.intersect(area)).text(name_r.left_center(), Align2::LEFT_CENTER, &shown, font, ink);
        out.shown = shown;
        if !right.is_empty() {
            p.with_clip_rect(r.intersect(area)).text(
                pos2(r.max.x - 8.0 - play_w, r.center().y),
                Align2::RIGHT_CENTER,
                &right,
                FontId::proportional(10.5),
                TOKENS.text_dim.gamma_multiply(if row.kind == Kind::Closed { 0.7 } else { 1.0 }),
            );
        }
        if play_w > 0.0 {
            out.play = Some(preview::row_play(app, ui, &p, r.intersect(area), &row.path, &mut play));
        }
        if resp.clicked() {
            match row.kind {
                Kind::Folder => toggle = Some(row.path.clone()),
                Kind::Audio | Kind::Closed => clicked_file = Some((i, mods.command || mods.ctrl, mods.shift)),
                Kind::Note => {}
            }
        }
        if resp.double_clicked() && row.kind == Kind::Audio {
            double = Some(row.path.clone());
        }
        if resp.drag_started() && matches!(row.kind, Kind::Audio | Kind::Closed) {
            drag_from = Some(row.path.clone());
        }
        if let Some(a) = locations::row_menu(app, &resp, row) {
            menu_act = Some(a);
        }
        // A folder row dragged onto the Locations header is added there.
        if row.kind == Kind::Folder && row.root.is_none() {
            let over = ui.input(|i| i.pointer.latest_pos()).is_some_and(|h| header.contains(h));
            if resp.dragged() && over {
                ui.painter().rect_stroke(header, crate::theme::RADIUS_SM, Stroke::new(2.0, TOKENS.accent), StrokeKind::Inside);
            }
            if resp.drag_stopped() && over {
                menu_act = Some(locations::Act::Add(row.path.clone()));
            }
        }
        // A user location's remove button, on hover.
        if let Some(Some(li)) = row.root {
            let xb = Rect::from_min_size(pos2(r.max.x - 22.0, r.min.y + 2.0), vec2(16.0, 16.0));
            let hovering = ui.input(|i| i.pointer.hover_pos()).is_some_and(|h| r.contains(h));
            let xresp = ui.interact(xb, ui.id().with(("browser_remove", li)), Sense::click());
            if hovering || xresp.hovered() {
                crate::icons::paint(&p, xb.center(), Icon::Remove, 13.0, if xresp.hovered() { TOKENS.text } else { TOKENS.text_dim });
            }
            if xresp.on_hover_text("Remove from Locations").clicked() {
                remove = Some(li);
            }
            out.remove = Some(r4(xb));
        }
        layout.rows.push(out);
    }
    // Selection: click selects, Ctrl toggles, Shift ranges (in display order).
    if let Some((i, ctrl, shift)) = clicked_file {
        let path = rows[i].path.clone();
        let anchor = app.browser.anchor.as_ref().and_then(|a| rows.iter().position(|r| &r.path == a));
        if shift && let Some(a) = anchor {
            let (lo, hi) = (a.min(i), a.max(i));
            app.browser.selected = rows[lo..=hi].iter().filter(|r| matches!(r.kind, Kind::Audio | Kind::Closed)).map(|r| r.path.clone()).collect();
        } else if ctrl {
            if let Some(k) = app.browser.selected.iter().position(|p| *p == path) {
                app.browser.selected.remove(k);
            } else {
                app.browser.selected.push(path.clone());
            }
            app.browser.anchor = Some(path);
        } else {
            app.browser.selected = vec![path.clone()];
            app.browser.anchor = Some(path);
        }
    }
    // A selection change stops the preview (and starts the new file with auto-preview on)
    // before the play control acts, so a click there is not undone by its own selection.
    app.preview_follow_selection();
    if let Some(path) = play {
        app.preview_toggle(&path);
    }
    if let Some(dir) = toggle {
        app.toggle_folder(&dir, &ctx);
    }
    if let Some(i) = remove {
        app.remove_location(i);
    }
    match menu_act {
        Some(locations::Act::Add(dir)) => {
            app.add_location_from_tree(&dir);
        }
        Some(locations::Act::Remove(i)) => app.remove_location(i),
        None => {}
    }
    // Several selected files go in display order.
    let in_order = |sel: &[PathBuf]| rows.iter().filter(|r| sel.contains(&r.path)).map(|r| r.path.clone()).collect::<Vec<_>>();
    if let Some(path) = double {
        let files = if app.browser.selected.contains(&path) { in_order(&app.browser.selected) } else { vec![path] };
        let _ = app.import_at_cursor(&files);
    }
    if let Some(path) = drag_from {
        if !app.browser.selected.contains(&path) {
            app.browser.selected = vec![path.clone()];
            app.browser.anchor = Some(path);
        }
        let files = in_order(&app.browser.selected);
        app.browser.drag = Some(Drag { payload: Payload::Files(files), target: None });
    }
}
