//! File > Open Recent: the sessions last opened or saved on this machine, most recent first.
//!
//! The list is a per-machine preference in `UiState` (`ui.json`): changing it never touches the
//! document, its undo history or its dirty flag. Options > Reopen Last Session on Launch (off by
//! default, `options.reopen_last`) opens its first entry when a launch names no file, unless
//! the previous launch did not finish opening it, another running copy has it open (`session_claim`)
//! or Shift is held at launch (macOS).

use crate::StudioApp;
use crate::shortcuts::{Action as A, label};
use crate::theme::TOKENS;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The most sessions the menu remembers.
pub const MAX_RECENT: usize = 10;

/// One remembered session file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RecentFile {
    pub path: PathBuf,
    /// When it was last opened or saved, in unix seconds.
    pub opened_at: u64,
}

/// One entry of the Open Recent submenu as last drawn (for `ui.inspect` and the tests).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct RecentItemLayout {
    pub name: String,
    /// The last component of the parent folder, shown dimmed.
    pub folder: String,
    pub path: String,
    /// The file is gone, so the entry is drawn dimmed.
    pub missing: bool,
    pub rect: crate::arrange::R4,
}

pub(crate) fn same(a: &Path, b: &Path) -> bool {
    if cfg!(windows) { a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()) } else { a == b }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl crate::UiState {
    /// Make `path` the most recent entry: deduplicated, newest first, capped at [`MAX_RECENT`].
    pub fn remember_recent(&mut self, path: &Path, opened_at: u64) {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        self.recent_files.retain(|r| !same(&r.path, &path));
        self.recent_files.insert(0, RecentFile { path, opened_at });
        self.recent_files.truncate(MAX_RECENT);
    }

    /// Drop `path` from the list.
    pub fn forget_recent(&mut self, path: &Path) {
        self.recent_files.retain(|r| !same(&r.path, path));
    }
}

/// Whether this launch may reopen the last session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reopen {
    /// As Options > Reopen Last Session on Launch says.
    AsSet,
    /// The run starts with its own session (`--demo`).
    Off,
    /// Shift was held at launch (macOS): this once, the last session is not reopened.
    Skipped,
}

/// What a launch opens when the command line names no file (Options > Reopen Last Session on
/// Launch, `UiState::reopen_last`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchOpen {
    /// Nothing more: a file was named (it wins), the option is off, or nothing was opened before.
    Nothing,
    /// The most recent session.
    Session(PathBuf),
    /// The most recent session's file is not there (moved, deleted, a drive not mounted).
    Missing(PathBuf),
    /// An earlier run left unsaved work: its recovery offer comes first and nothing else opens.
    HeldForRecovery(PathBuf),
    /// Shift was held at launch.
    Skipped(PathBuf),
    /// The previous launch began reopening it and never finished (`UiState::reopening`): a
    /// plug-in that takes the process down while loading would otherwise crash every launch.
    Unfinished(PathBuf),
    /// Another running copy has it open (`session_claim`): two would save over each other.
    OpenElsewhere(PathBuf),
}

/// What to open at launch: `named` are the files on the command line, `leftovers` says an earlier
/// run left work to recover.
pub fn launch_open(ui: &crate::UiState, named: &[String], reopen: Reopen, leftovers: bool, exists: impl Fn(&Path) -> bool) -> LaunchOpen {
    if !named.is_empty() || reopen == Reopen::Off || !ui.reopen_last {
        return LaunchOpen::Nothing;
    }
    let Some(last) = ui.recent_files.first().map(|r| r.path.clone()) else { return LaunchOpen::Nothing };
    if leftovers {
        LaunchOpen::HeldForRecovery(last)
    } else if reopen == Reopen::Skipped {
        LaunchOpen::Skipped(last)
    } else if ui.reopening.as_deref().is_some_and(|p| same(&absolute(p), &absolute(&last))) {
        LaunchOpen::Unfinished(last)
    } else if exists(&last) {
        LaunchOpen::Session(last)
    } else {
        LaunchOpen::Missing(last)
    }
}

/// Said under the option in the menu: opening a session can open an input, and with the option on that is
/// at launch.
pub const REOPEN_NOTE: &str = "Can open an audio input at launch, for an External Instrument's return";

/// How long a reopened session stays open before the launch counts as finished (a hosted
/// plug-in's load can take seconds).
pub const REOPEN_SETTLE_SECS: f64 = 10.0;

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn session_name(path: &Path) -> String {
    path.file_stem().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

impl StudioApp {
    /// After a successful open or save: the session's file becomes the most recent and its folder
    /// the remembered session folder (#385). The autosave folder's files are never listed.
    pub(crate) fn note_recent(&mut self) {
        let Some(path) = self.engine.path.clone().map(PathBuf::from) else { return };
        let abs = std::path::absolute(&path).unwrap_or_else(|_| path.clone());
        if self.autosave_dir.as_deref().is_some_and(|dir| abs.starts_with(dir)) {
            return;
        }
        self.ui.last_session_dir = abs.parent().map(Path::to_path_buf);
        self.ui.remember_recent(&path, now());
    }

    /// File > Open Recent > an entry: the same path as File > Open (including the save-changes
    /// question). A file that is gone says so and leaves the list.
    pub fn open_recent(&mut self, path: &Path) {
        if !path.exists() {
            self.status.set("File not found");
            self.ui.forget_recent(path);
            return;
        }
        self.run_or_ask("session.open", json!({"path": path.to_string_lossy()}));
    }

    /// The launch's open: the files named on the command line, else the last session when
    /// Options > Reopen Last Session on Launch is on ([`launch_open`]). A missing file, work left
    /// to recover, a skipped or an unfinished reopen is said in the status line, with `graphics`
    /// (what the window says about the graphics) and what the open says. `flush` writes the
    /// preferences to disk: it is called before a reopen starts, so a launch that dies opening
    /// the session leaves `reopening` set for the next one.
    pub fn open_at_launch(&mut self, files: &[String], reopen: Reopen, graphics: Option<String>, flush: impl FnOnce(&crate::UiState)) {
        let decided = match launch_open(&self.ui, files, reopen, !self.leftovers.is_empty(), Path::exists) {
            LaunchOpen::Session(path) if !self.claim_session(&path) => LaunchOpen::OpenElsewhere(path),
            other => other,
        };
        let said = match decided {
            LaunchOpen::Nothing => return crate::drops::open_named(self, files, graphics),
            LaunchOpen::Session(path) => {
                self.ui.reopening = Some(path.clone());
                flush(&self.ui);
                crate::drops::open_named(self, &[path.to_string_lossy().into_owned()], graphics);
                if !self.session_file_is(&path) {
                    // The open failed and said why; it did not take the process down.
                    self.ui.reopening = None;
                    return;
                }
                // First, then what the open said (load notes, the graphics, the view's arms).
                let after = self.status.message().map(|m| m.text.clone());
                self.status.set(crate::status::together(std::iter::once(format!("Reopened “{}”.", session_name(&path))).chain(after)));
                return;
            }
            LaunchOpen::Missing(path) => format!("The last session, “{}”, is not there: {}", session_name(&path), path.display()),
            LaunchOpen::HeldForRecovery(path) => format!("“{}” was not reopened: recover or discard the unsaved work first.", session_name(&path)),
            LaunchOpen::Skipped(path) => format!("Shift was held at launch: “{}” was not reopened.", session_name(&path)),
            LaunchOpen::OpenElsewhere(path) => {
                format!("“{}” was not reopened: it is open in another transit window.", session_name(&path))
            }
            LaunchOpen::Unfinished(path) => {
                format!("“{}” was not reopened: the previous launch did not finish opening it. File > Open Recent opens it.", session_name(&path))
            }
        };
        crate::drops::open_named(self, &[], graphics);
        let before = self.status.message().map(|m| m.text.clone());
        self.status.set(crate::status::together(before.into_iter().chain(std::iter::once(said))));
    }

    /// The open session is the file `path`.
    fn session_file_is(&self, path: &Path) -> bool {
        self.engine.path.as_deref().is_some_and(|p| same(&absolute(Path::new(p)), &absolute(path)))
    }

    /// Once a frame: `ui.reopening` (set by a launch's reopen) is cleared once that session has
    /// been open [`REOPEN_SETTLE_SECS`], or when transit quits with it open. Until then a crash
    /// leaves it set and the next launch does not reopen the session. Returns how long to wait
    /// for the next check, while one is due.
    pub(crate) fn settle_reopen(&mut self, now: f64) -> Option<f64> {
        let path = self.ui.reopening.clone()?;
        if !self.session_file_is(&path) {
            self.reopen_open_since = None;
            return None;
        }
        let since = *self.reopen_open_since.get_or_insert(now);
        if self.quit_requested || now - since >= REOPEN_SETTLE_SECS {
            self.ui.reopening = None;
            self.reopen_open_since = None;
            return None;
        }
        Some(REOPEN_SETTLE_SECS - (now - since))
    }

    /// `options.reopen_last {value?}`: Options > Reopen Last Session on Launch, set to `value` or
    /// flipped without it. Per machine (`ui.json`), never in the session. Answers `{value}`.
    pub(crate) fn set_reopen_last(&mut self, p: &Value) -> Result<Value, String> {
        let value = match p.get("value") {
            None => !self.ui.reopen_last,
            Some(v) => v.as_bool().ok_or("options.reopen_last: value must be true or false")?,
        };
        self.ui.reopen_last = value;
        Ok(json!({"value": value}))
    }

    /// Ctrl+Shift+O: the most recent session.
    pub fn open_most_recent(&mut self) {
        if let Some(path) = self.ui.recent_files.first().map(|r| r.path.clone()) {
            self.open_recent(&path);
        }
    }
}

/// Filesystem results live for one second, or until the list changes.
#[derive(Clone, Default)]
struct ExistenceCache {
    checked_at: f64,
    entries: Vec<(PathBuf, bool)>,
}

impl ExistenceCache {
    fn refresh(&mut self, paths: &[PathBuf], now: f64, exists: impl Fn(&Path) -> bool) {
        if now - self.checked_at < 1.0 && self.entries.iter().map(|(p, _)| p).eq(paths.iter()) {
            return;
        }
        self.entries = paths.iter().map(|p| (p.clone(), !exists(p))).collect();
        self.checked_at = now;
    }
}

/// The Open Recent submenu, drawn inside the File menu.
pub fn menu(app: &mut StudioApp, ui: &mut egui::Ui) {
    let empty = app.ui.recent_files.is_empty();
    let sub = ui.add_enabled_ui(!empty, |ui| {
        crate::chrome::submenu(ui, "Open Recent", false, |ui| {
            let mut picked = None;
            let entries: Vec<PathBuf> = app.ui.recent_files.iter().map(|r| r.path.clone()).collect();
            let cache_id = egui::Id::new("recent_file_existence");
            let mut cache = ui.ctx().data_mut(|d| d.get_temp::<ExistenceCache>(cache_id).unwrap_or_default());
            cache.refresh(&entries, ui.input(|i| i.time), Path::exists);
            let entries = cache.entries.clone();
            ui.ctx().data_mut(|d| d.insert_temp(cache_id, cache));
            for (path, missing) in entries {
                let name = path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
                let folder = path.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let text = egui::RichText::new(&name);
                let text = if missing { text.color(TOKENS.text_dim) } else { text };
                let b = ui.add(crate::chrome::MenuRow::new(text).right_text(egui::RichText::new(&folder).color(TOKENS.text_dim)));
                app.recent_menu.push(RecentItemLayout {
                    name,
                    folder,
                    path: path.to_string_lossy().into_owned(),
                    missing,
                    rect: crate::mixer::r4(b.rect),
                });
                if b.clicked() {
                    picked = Some(path);
                }
            }
            ui.separator();
            let clear = ui.add(crate::chrome::MenuRow::new("Clear Menu"));
            app.arrange.bar_menu.push(crate::mixer::MenuItem::at(ui, "Clear Menu".into(), String::new(), clear.rect));
            if clear.clicked() {
                app.ui.recent_files.clear();
                ui.close();
            }
            if let Some(path) = picked {
                ui.close();
                app.open_recent(&path);
            }
        })
    });
    let r = sub.inner.response.rect;
    app.arrange.bar_menu.push(crate::mixer::MenuItem::at(ui, "Open Recent".into(), label(A::OpenRecent), r));
}
