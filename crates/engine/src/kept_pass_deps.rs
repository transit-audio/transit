//! The dependency check that guards deleting a kept or crash folder (ADR 0039 amendment, A.4):
//! one check over every persisted media and recovery reference, never only the sources. It reads
//! and deletes nothing itself; when it cannot be completed, the folder holds.

use super::{KEPT_PASS, Readout, read_id};
use crate::Engine;
use crate::io::Recording;
use std::path::{Component, Path, PathBuf};
use transit_model::{PassId, Session, UnplacedTake};

/// What holds the folder `folder` under the autosave `root`, one line per reference found; empty
/// when nothing does. `open` are the open document and every step of its history, whose stored
/// paths resolve against the session file `links` (else each document's own folder).
///
/// Every kind of reference is examined, in the open documents and in every other snapshot under
/// the root (each folder's `session.transit`, the open session's own autosave and every kept
/// folder's included): a pending entry tagged with the folder's pass (its `kept-pass`) and that
/// pass's placed mark; a source whose stored path resolves inside the folder; a frozen recording's
/// audio or continuation file inside it; a pending file entry's path inside it (with or without a
/// source); a legacy text entry any of whose candidate paths does. A surviving recording plan
/// (`recording.json`) whose take or journal path lies inside it holds it too. (A journal file
/// names no path, so it holds nothing.) Paths resolve as an open resolves them and compare
/// canonically, through the nearest folder that still exists when a file is gone. A snapshot,
/// plan or marker that cannot be read, a path that cannot be resolved or compared, and a root that
/// cannot be listed are dependencies too.
pub fn dependencies(root: &Path, folder: &Path, open: &[&Session], links: Option<&Path>) -> Vec<String> {
    let mut held = Vec::new();
    let Some(inside) = Inside::new(folder) else { return vec![format!("{} cannot be compared", folder.display())] };
    let pass = match read_id(&folder.join(KEPT_PASS)) {
        Readout::Found(p) => Some(p),
        Readout::Missing => None,
        Readout::Damaged => {
            held.push(format!("the {KEPT_PASS} of {} cannot be read", folder.display()));
            None
        }
    };
    for (n, doc) in open.iter().enumerate() {
        let own = doc.folder.as_ref().map(|f| f.join("session.transit"));
        let links = links.map(Path::to_path_buf).or(own);
        let label = if n == 0 { "the open document".to_string() } else { format!("step {n} of its history") };
        references(doc, links.as_deref(), pass, &inside, &label, &mut held);
    }
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(err) => {
            held.push(format!("{}: {err}", root.display()));
            return held;
        }
    };
    for entry in entries {
        let dir = match entry {
            Ok(d) => d.path(),
            Err(err) => {
                held.push(format!("{}: {err}", root.display()));
                continue;
            }
        };
        if !dir.is_dir() || std::fs::canonicalize(&dir).ok().as_ref() == Some(&inside.canonical) {
            continue;
        }
        snapshot(&dir, pass, &inside, &mut held);
    }
    held
}

impl Engine {
    /// [`dependencies`] of `folder` on the open document and its whole history (undo and redo).
    pub fn kept_dependencies(&self, root: &Path, folder: &Path) -> Vec<String> {
        let docs: Vec<&Session> = std::iter::once(&self.doc).chain(self.undo.iter().chain(&self.redo).map(|h| &h.doc)).map(|d| &**d).collect();
        dependencies(root, folder, &docs, self.path.as_deref().map(Path::new))
    }
}

/// The references to the folder of the snapshot and the plan in the autosave folder `dir`.
fn snapshot(dir: &Path, pass: Option<PassId>, inside: &Inside, held: &mut Vec<String>) {
    let file = dir.join("session.transit");
    if std::fs::symlink_metadata(&file).is_ok() {
        match std::fs::read_to_string(&file).ok().and_then(|text| Session::from_json(&text).ok()) {
            Some(s) => {
                let origin = crate::autosave::origin_of(dir).map(PathBuf::from);
                let links = origin.unwrap_or_else(|| file.clone());
                references(&s, Some(&links), pass, inside, &file.display().to_string(), held);
            }
            None => held.push(format!("{} cannot be read", file.display())),
        }
    }
    let plan = dir.join("recording.json");
    if std::fs::symlink_metadata(&plan).is_ok() {
        match std::fs::read_to_string(&plan).ok().and_then(|text| serde_json::from_str::<Recording>(&text).ok()) {
            Some(r) => {
                for path in r.takes.iter().map(|t| t.path.as_path()).chain(r.midi_journal.as_deref()) {
                    if inside.contains(path) != Some(false) {
                        held.push(format!("the recording plan {} names {}", plan.display(), path.display()));
                    }
                }
            }
            None => held.push(format!("{} cannot be read", plan.display())),
        }
    }
}

/// The references of the document `s` (its stored paths resolving against `links`) to the folder.
fn references(s: &Session, links: Option<&Path>, pass: Option<PassId>, inside: &Inside, label: &str, held: &mut Vec<String>) {
    if let Some(p) = pass {
        if s.unplaced_takes.iter().any(|u| u.pass() == Some(p)) {
            held.push(format!("{label} holds a recording of the kept pass {p}"));
        }
        if s.placed_passes.contains(&p) {
            held.push(format!("{label} marks the kept pass {p} placed"));
        }
    }
    let mut stored: Vec<(&str, &str)> = s.sources.iter().map(|src| (src.path.as_str(), "the source")).collect();
    for frozen in s.tracks.iter().flat_map(|t| t.mixer.inserts.iter().flatten()).filter_map(|i| i.frozen_recording.as_ref()) {
        stored.extend([&frozen.path, &frozen.continuation].into_iter().filter(|p| !p.is_empty()).map(|p| (p.as_str(), "the frozen recording")));
    }
    for (path, what) in stored {
        if !resolves_outside(path, links, inside) {
            held.push(format!("{label}: {what} {path}"));
        }
    }
    for u in &s.unplaced_takes {
        match u {
            UnplacedTake::File { path, .. } => {
                if !resolves_outside(path, links, inside) {
                    held.push(format!("{label}: the recording kept but not placed {path}"));
                }
            }
            // A legacy entry is `<path> (<what it holds>)`, and its path may itself hold " (": the
            // whole text and every prefix before a " (" are candidates, and each must resolve
            // outside the folder.
            UnplacedTake::Legacy(text) => {
                let candidates = std::iter::once(text.as_str()).chain(text.match_indices(" (").map(|(i, _)| &text[..i]));
                if candidates.into_iter().any(|c| !resolves_outside(c, links, inside)) {
                    held.push(format!("{label}: the recording kept but not placed {text}"));
                }
            }
        }
    }
}

/// Does the stored path `stored` resolve (against the session file `links`) to somewhere known to
/// be outside the folder? Not when it cannot be resolved or compared.
fn resolves_outside(stored: &str, links: Option<&Path>, inside: &Inside) -> bool {
    let path = match links {
        Some(l) => crate::io::stored_path(stored, l).ok(),
        None => Some(PathBuf::from(stored)).filter(|p| p.is_absolute()),
    };
    path.is_some_and(|p| inside.contains(&p) == Some(false))
}

/// A folder, to tell whether a path lies inside it.
struct Inside {
    canonical: PathBuf,
    lexical: PathBuf,
}

impl Inside {
    fn new(folder: &Path) -> Option<Inside> {
        Some(Inside { canonical: std::fs::canonicalize(folder).ok()?, lexical: lexical(folder)? })
    }

    /// Whether the absolute `path` lies inside the folder: compared lexically, then through the
    /// canonical form of its nearest existing ancestor. `None` when it cannot be compared.
    fn contains(&self, path: &Path) -> Option<bool> {
        if path.is_relative() {
            return None;
        }
        let plain = lexical(path)?;
        if plain.starts_with(&self.lexical) || plain.starts_with(&self.canonical) {
            return Some(true);
        }
        let mut rest = Vec::new();
        let mut at = plain.as_path();
        loop {
            if let Ok(real) = std::fs::canonicalize(at) {
                let full = rest.iter().rev().fold(real, |p: PathBuf, c| p.join(c));
                return Some(full.starts_with(&self.canonical));
            }
            rest.push(at.file_name()?.to_os_string());
            at = at.parent()?;
        }
    }
}

/// `path` made absolute, with `.` and `..` folded away; `None` for a relative path that has no
/// absolute form.
fn lexical(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    let mut out = PathBuf::new();
    for c in absolute.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}
