//! Clear old logs (#805): the Monitor's log files are kept until the user deletes them. Nothing
//! here runs by itself: [`StudioApp::ask_clear_logs`] is the button, the dialog is the chrome's
//! modal, and only a Delete in that dialog removes files.
//!
//! What may be deleted: regular files directly in the logs folder whose names are
//! `midi-monitor-<something>.log` ([`is_monitor_log`]), and never the file the running log is
//! writing. `transit.log` and its rotations, folders and everything else stay, whatever the
//! caller passes: [`delete_with`] checks every path again.

use super::log_file::{DIR, FILE_PREFIX, size_text};
use crate::StudioApp;
use crate::chrome::Severity;
use std::path::{Path, PathBuf};

/// A button as last drawn, for `ui.inspect` and the tests.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ButtonLayout {
    pub label: String,
    pub enabled: bool,
    pub rect: crate::arrange::R4,
}

/// Where the row's two buttons were last drawn.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Buttons {
    pub show: ButtonLayout,
    pub clear: ButtonLayout,
}

/// What a clear did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub deleted: usize,
    pub bytes: u64,
    /// File name and the reason it stayed.
    pub failed: Vec<(String, String)>,
}

/// Whether `name` is one of the Monitor's own log files.
pub fn is_monitor_log(name: &str) -> bool {
    name.len() > FILE_PREFIX.len() + ".log".len() && name.starts_with(FILE_PREFIX) && name.ends_with(".log")
}

/// The Monitor's log files in `dir` with their sizes, oldest name first, without `keep`.
pub fn scan(dir: &Path, keep: Option<&Path>) -> Vec<(PathBuf, u64)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<(PathBuf, u64)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_str().is_some_and(is_monitor_log))
        .filter(|e| keep != Some(e.path().as_path()))
        .filter_map(|e| {
            let meta = std::fs::symlink_metadata(e.path()).ok()?;
            meta.is_file().then(|| (e.path(), meta.len()))
        })
        .collect();
    files.sort();
    files
}

/// `3 files, 1.2 MB`.
pub fn count_text(files: usize, bytes: u64) -> String {
    format!("{files} {}, {}", if files == 1 { "file" } else { "files" }, size_text(bytes))
}

/// The clear button's label: its name, with what it would delete when that is known.
pub fn button_label(old: Option<(usize, u64)>) -> String {
    match old {
        Some((n, bytes)) if n > 0 => format!("Clear old logs\u{2026} ({})", count_text(n, bytes)),
        _ => "Clear old logs\u{2026}".to_owned(),
    }
}

/// Deletes `files` with `remove`, skipping (and not counting) anything that is not a Monitor log
/// or is `keep`. A file that cannot be removed is listed with its reason.
pub fn delete_with(files: &[(PathBuf, u64)], keep: Option<&Path>, remove: &dyn Fn(&Path) -> std::io::Result<()>) -> Outcome {
    let mut out = Outcome::default();
    for (path, size) in files {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if !is_monitor_log(name) || keep == Some(path.as_path()) {
            continue;
        }
        match remove(path) {
            Ok(()) => {
                out.deleted += 1;
                out.bytes += size;
            }
            Err(e) => out.failed.push((name.to_owned(), e.to_string())),
        }
    }
    out
}

/// What the window says after a clear: the text, and a severity when something stayed.
pub fn result_text(planned: usize, o: &Outcome) -> (String, Option<Severity>) {
    let logs = |n: usize| if n == 1 { "old MIDI Monitor log" } else { "old MIDI Monitor logs" };
    if o.failed.is_empty() {
        return (format!("Deleted {} {} ({}).", o.deleted, logs(o.deleted), size_text(o.bytes)), None);
    }
    let stayed: Vec<String> = o.failed.iter().map(|(name, why)| format!("{name} ({why})")).collect();
    (
        format!("Deleted {} of {planned} {} ({}). Could not delete: {}.", o.deleted, logs(planned), size_text(o.bytes), stayed.join("; ")),
        Some(Severity::Error),
    )
}

impl StudioApp {
    fn monitor_logs_dir(&self) -> Option<PathBuf> {
        self.services.config_dir.as_ref().map(|d| d.join(DIR))
    }

    /// The running log's file, which a clear never touches.
    fn active_monitor_log(&self) -> Option<PathBuf> {
        self.midi_monitor.log.as_ref().map(|l| l.path().to_path_buf())
    }

    /// The button: lists what a clear would delete now and asks. With nothing to delete it says so.
    pub(crate) fn ask_clear_logs(&mut self) {
        let Some(dir) = self.monitor_logs_dir() else { return };
        let plan = scan(&dir, self.active_monitor_log().as_deref());
        let s = &mut self.midi_monitor;
        s.old_logs = Some((plan.len(), plan.iter().map(|(_, n)| n).sum()));
        if plan.is_empty() {
            s.log_note = Some(("There are no old MIDI Monitor logs to delete.".into(), None));
        } else {
            s.log_note = None;
            s.clear_plan = Some(plan);
        }
    }

    /// The confirmation, drawn every frame while the question is open.
    pub(crate) fn clear_logs_dialog(&mut self, ctx: &egui::Context) {
        let Some(plan) = self.midi_monitor.clear_plan.clone() else { return };
        let bytes: u64 = plan.iter().map(|(_, n)| n).sum();
        let ask = crate::chrome::Ask {
            question: format!("Delete {} old MIDI Monitor {}?", plan.len(), if plan.len() == 1 { "log" } else { "logs" }),
            detail: Some(format!(
                "{} will be deleted from the logs folder. This cannot be undone. The log being written and transit.log are not touched.",
                count_text(plan.len(), bytes)
            )),
            default: "Delete Logs",
            cancel: "Cancel",
            third: None,
        };
        match crate::chrome::modal(ctx, egui::Id::new("clear_monitor_logs"), &ask) {
            Some(crate::chrome::Choice::Default) => self.confirm_clear_logs(&plan),
            Some(_) => self.midi_monitor.clear_plan = None,
            None => {}
        }
    }

    fn confirm_clear_logs(&mut self, plan: &[(PathBuf, u64)]) {
        let active = self.active_monitor_log();
        #[cfg(test)]
        let fail = self.midi_monitor.clear_fail.clone();
        let remove = |p: &Path| {
            #[cfg(test)]
            if let Some(name) = &fail
                && p.to_string_lossy().contains(name.as_str())
            {
                return Err(std::io::Error::other("test: access denied"));
            }
            std::fs::remove_file(p)
        };
        let outcome = delete_with(plan, active.as_deref(), &remove);
        let (text, severity) = result_text(plan.len(), &outcome);
        self.status.set(text.clone());
        let s = &mut self.midi_monitor;
        s.clear_plan = None;
        s.log_note = Some((text, severity));
        s.old_logs_stale = true;
    }

    /// Once a frame while the window is open: a changed folder is counted again off the UI
    /// thread, and the answer taken when it arrives.
    pub(crate) fn poll_old_logs(&mut self, open: bool) {
        let s = &mut self.midi_monitor;
        if open && !s.old_logs_seen_open {
            s.old_logs_stale = true;
        }
        s.old_logs_seen_open = open;
        if !open {
            return;
        }
        if let Some(rx) = &s.old_logs_scan {
            let got = if cfg!(test) { rx.recv().ok() } else { rx.try_recv().ok() };
            if let Some(found) = got {
                s.old_logs = Some(found);
                s.old_logs_scan = None;
            } else if cfg!(test) {
                s.old_logs_scan = None;
            }
        }
        if s.old_logs_stale
            && s.old_logs_scan.is_none()
            && let Some(dir) = self.monitor_logs_dir()
        {
            let keep = self.active_monitor_log();
            let (tx, rx) = std::sync::mpsc::channel();
            let spawned = std::thread::Builder::new().name("transit-midi-log-count".into()).spawn(move || {
                let files = scan(&dir, keep.as_deref());
                let _ = tx.send((files.len(), files.iter().map(|(_, n)| n).sum()));
            });
            let s = &mut self.midi_monitor;
            s.old_logs_stale = false;
            if spawned.is_ok() {
                s.old_logs_scan = Some(rx);
            }
        }
    }
}
