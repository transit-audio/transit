//! The dependency check that guards deleting a kept or crash folder (ADR 0039 amendment, A.4):
//! one check over every persisted media and recovery reference, never only the sources. It reads
//! and deletes nothing itself; when it cannot be completed, the folder holds.
//!
//! Only a file system answer of "not found" proves that something is absent. Every other failure
//! (permission denied, an I/O error, a path that is not a directory, anything else) leaves the
//! state unknown, and an unknown state holds the folder as a reference does
//! ([`Dependency::Unknown`]).

use super::{KEPT_PASS, Readout, read_id};
use crate::Engine;
use crate::io::Recording;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use transit_model::{PassId, Session, UnplacedTake};

/// One thing that holds a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dependency {
    /// A reference to the folder or a file inside it.
    Reference(String),
    /// Something whose state could not be established (a folder, snapshot, plan, marker or origin
    /// that cannot be read, a path that cannot be resolved or compared): it may refer to the
    /// folder, so the folder is kept.
    Unknown(String),
}

impl std::fmt::Display for Dependency {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Dependency::Reference(what) => f.write_str(what),
            Dependency::Unknown(what) => write!(f, "{what}: it cannot be checked, so the folder is kept"),
        }
    }
}

/// What the dependency check asks of the file system. Every call returns the operating system's
/// error as it is, so "not found" stays apart from every other failure.
pub(crate) trait Probe {
    /// The path with every link resolved ([`std::fs::canonicalize`]).
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf>;
    /// Whether the path, followed through links, is a directory ([`std::fs::metadata`]).
    fn is_dir(&self, path: &Path) -> std::io::Result<bool>;
    /// The text of a file ([`std::fs::read_to_string`]).
    fn read_to_string(&self, path: &Path) -> std::io::Result<String>;
    /// The entries of a directory ([`std::fs::read_dir`]), each its own result.
    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<std::io::Result<PathBuf>>>;
    /// What the node at `path` itself is, its last name not followed ([`std::fs::symlink_metadata`]).
    fn node(&self, path: &Path) -> std::io::Result<Node>;
}

/// What a file system node is, not following it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Node {
    /// A link (a symbolic link, or on Windows a junction) and its target as stored in it.
    Link(PathBuf),
    /// A file or a folder that is not a link.
    Plain,
    /// Something that may redirect but cannot be read as a link (on Windows, a reparse point that
    /// is neither a symbolic link nor a junction).
    #[cfg_attr(not(any(windows, test)), expect(dead_code, reason = "only the Windows disk probe and the tests build this variant"))]
    Unclear,
}

/// The file system itself.
pub(crate) struct Disk;

impl Probe for Disk {
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }

    fn is_dir(&self, path: &Path) -> std::io::Result<bool> {
        std::fs::metadata(path).map(|m| m.is_dir())
    }

    fn read_to_string(&self, path: &Path) -> std::io::Result<String> {
        std::fs::read_to_string(path)
    }

    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<std::io::Result<PathBuf>>> {
        Ok(std::fs::read_dir(path)?.map(|entry| entry.map(|d| d.path())).collect())
    }

    fn node(&self, path: &Path) -> std::io::Result<Node> {
        let meta = std::fs::symlink_metadata(path)?;
        // On Windows a symbolic link and a junction are both links here, and read as one.
        if meta.file_type().is_symlink() {
            return std::fs::read_link(path).map(Node::Link);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Ok(Node::Unclear);
            }
        }
        Ok(Node::Plain)
    }
}

/// What holds the folder `folder` under the autosave `root`; empty when nothing does. `open` are
/// the open document and every step of its history, whose stored paths resolve against the
/// session file `links` (else each document's own folder).
///
/// Every kind of reference is examined, in the open documents and in every other snapshot under
/// the root (each folder's `session.transit`, the open session's own autosave and every kept
/// folder's included): a pending entry tagged with the folder's pass (its `kept-pass`) and that
/// pass's placed mark; a source whose stored path resolves inside the folder; a frozen recording's
/// audio or continuation file inside it; a pending file entry's path inside it (with or without a
/// source); a legacy text entry any of whose candidate paths does. A surviving recording plan
/// (`recording.json`) whose take or journal path lies inside it holds it too. (A journal file
/// names no path, so it holds nothing.) Stored paths resolve as an open resolves them; a path
/// depends on the folder when any node the file system meets while resolving it, a link on the
/// way included, lies inside the folder (see [`Inside::holds`]). A root, folder, snapshot, plan, origin or marker whose state
/// cannot be read, and a path that cannot be resolved or compared, hold the folder as
/// [`Dependency::Unknown`].
pub fn dependencies(root: &Path, folder: &Path, open: &[&Session], links: Option<&Path>) -> Vec<Dependency> {
    dependencies_with(&Disk, root, folder, open, links)
}

/// [`dependencies`], asking the file system through `probe`.
pub(crate) fn dependencies_with(probe: &dyn Probe, root: &Path, folder: &Path, open: &[&Session], links: Option<&Path>) -> Vec<Dependency> {
    let canonical = match probe.canonicalize(folder) {
        Ok(c) => c,
        Err(err) => return vec![Dependency::Unknown(format!("{}: {err}", folder.display()))],
    };
    let mut c = Check { probe, inside: Inside { canonical }, pass: None, held: Vec::new() };
    match read_id(&folder.join(KEPT_PASS)) {
        Readout::Found(p) => c.pass = Some(p),
        Readout::Missing => {}
        Readout::Damaged => c.unknown(format!("the {KEPT_PASS} of {}", folder.display())),
    }
    for (n, doc) in open.iter().enumerate() {
        let own = doc.folder.as_ref().map(|f| f.join("session.transit"));
        let links = links.map(Path::to_path_buf).or(own);
        let label = if n == 0 { "the open document".to_string() } else { format!("step {n} of its history") };
        c.references(doc, links.as_deref(), &label);
    }
    let entries = match probe.read_dir(root) {
        Ok(entries) => entries,
        Err(err) => {
            c.unknown(format!("{}: {err}", root.display()));
            return c.held;
        }
    };
    for entry in entries {
        match entry {
            Ok(dir) => c.folder(&dir),
            Err(err) => c.unknown(format!("{}: {err}", root.display())),
        }
    }
    c.held
}

impl Engine {
    /// [`dependencies`] of `folder` on the open document and its whole history (undo and redo).
    pub fn kept_dependencies(&self, root: &Path, folder: &Path) -> Vec<Dependency> {
        let docs: Vec<&Session> = std::iter::once(&self.doc).chain(self.undo.iter().chain(&self.redo).map(|h| &h.doc)).map(|d| &**d).collect();
        dependencies(root, folder, &docs, self.path.as_deref().map(Path::new))
    }
}

/// One run of the check.
struct Check<'a> {
    probe: &'a dyn Probe,
    inside: Inside,
    /// The folder's own pass (its `kept-pass`).
    pass: Option<PassId>,
    held: Vec<Dependency>,
}

impl Check<'_> {
    fn unknown(&mut self, what: String) {
        self.held.push(Dependency::Unknown(what));
    }

    /// Hold the folder when the absolute `path` lies inside it, or when that cannot be told.
    fn path(&mut self, path: &Path, what: impl FnOnce() -> String) {
        match self.inside.holds(self.probe, path) {
            Ok(false) => {}
            Ok(true) => self.held.push(Dependency::Reference(what())),
            Err(why) => self.unknown(format!("{}: {why}", what())),
        }
    }

    /// Hold the folder when the stored path `stored` resolves (against the session file `links`)
    /// inside it, or when it cannot be resolved or compared.
    fn stored(&mut self, stored: &str, links: Option<&Path>, what: impl FnOnce() -> String) {
        let path = match links {
            Some(l) => crate::io::stored_path(stored, l),
            None => Some(PathBuf::from(stored)).filter(|p| p.is_absolute()).ok_or_else(|| "a relative path with no session file".to_string()),
        };
        match path {
            Ok(p) => self.path(&p, what),
            Err(why) => self.unknown(format!("{}: {why}", what())),
        }
    }

    /// The entry `dir` of the autosave root: a folder other than the one checked is a snapshot to
    /// examine; an entry that is gone or is no folder holds nothing.
    fn folder(&mut self, dir: &Path) {
        match self.probe.is_dir(dir) {
            Ok(true) => {}
            Ok(false) => return,
            Err(err) if err.kind() == ErrorKind::NotFound => return,
            Err(err) => return self.unknown(format!("{}: {err}", dir.display())),
        }
        match self.probe.canonicalize(dir) {
            Ok(c) if c == self.inside.canonical => {}
            Ok(_) => self.snapshot(dir),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => self.unknown(format!("{}: {err}", dir.display())),
        }
    }

    /// The text of the file `path`: `None` when there is none; unknown when it cannot be read.
    fn read(&mut self, path: &Path) -> Option<String> {
        match self.probe.read_to_string(path) {
            Ok(text) => Some(text),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => {
                self.unknown(format!("{}: {err}", path.display()));
                None
            }
        }
    }

    /// The references to the folder of the snapshot and the plan in the autosave folder `dir`.
    fn snapshot(&mut self, dir: &Path) {
        let file = dir.join("session.transit");
        if let Some(text) = self.read(&file) {
            match Session::from_json(&text) {
                Ok(s) => {
                    let origin = dir.join(crate::autosave::ORIGIN);
                    let links = self.read(&origin).filter(|o| !o.is_empty()).map_or_else(|| file.clone(), PathBuf::from);
                    self.references(&s, Some(&links), &file.display().to_string());
                }
                Err(_) => self.unknown(format!("{} is not a session this build can read", file.display())),
            }
        }
        let plan = dir.join("recording.json");
        if let Some(text) = self.read(&plan) {
            match serde_json::from_str::<Recording>(&text) {
                Ok(r) => {
                    for path in r.takes.iter().map(|t| t.path.as_path()).chain(r.midi_journal.as_deref()) {
                        self.path(path, || format!("the recording plan {} names {}", plan.display(), path.display()));
                    }
                }
                Err(_) => self.unknown(format!("{} is not a recording plan this build can read", plan.display())),
            }
        }
    }

    /// The references of the document `s` (its stored paths resolving against `links`) to the folder.
    fn references(&mut self, s: &Session, links: Option<&Path>, label: &str) {
        if let Some(p) = self.pass {
            if s.unplaced_takes.iter().any(|u| u.pass() == Some(p)) {
                self.held.push(Dependency::Reference(format!("{label} holds a recording of the kept pass {p}")));
            }
            if s.placed_passes.contains(&p) {
                self.held.push(Dependency::Reference(format!("{label} marks the kept pass {p} placed")));
            }
        }
        let mut stored: Vec<(&str, &str)> = s.sources.iter().map(|src| (src.path.as_str(), "the source")).collect();
        for frozen in s.tracks.iter().flat_map(|t| t.mixer.inserts.iter().flatten()).filter_map(|i| i.frozen_recording.as_ref()) {
            stored.extend([&frozen.path, &frozen.continuation].into_iter().filter(|p| !p.is_empty()).map(|p| (p.as_str(), "the frozen recording")));
        }
        for (path, what) in stored {
            self.stored(path, links, || format!("{label}: {what} {path}"));
        }
        for u in &s.unplaced_takes {
            match u {
                UnplacedTake::File { path, .. } => self.stored(path, links, || format!("{label}: the recording kept but not placed {path}")),
                // A legacy entry is `<path> (<what it holds>)`, and its path may itself hold " (": the
                // whole text and every prefix before a " (" are candidates, and each must resolve
                // outside the folder.
                UnplacedTake::Legacy(text) => {
                    let candidates = std::iter::once(text.as_str()).chain(text.match_indices(" (").map(|(i, _)| &text[..i]));
                    for c in candidates {
                        self.stored(c, links, || format!("{label}: the recording kept but not placed {text}"));
                    }
                }
            }
        }
    }
}

/// A folder, by its canonical path, to tell whether a path depends on it.
struct Inside {
    canonical: PathBuf,
}

/// The most links one path may pass through before it counts as one that cannot be resolved (below
/// the 40 of Linux, so the check gives up before the file system does).
const MAX_LINKS: usize = 32;

impl Inside {
    fn contains(&self, path: &Path) -> bool {
        path.starts_with(&self.canonical)
    }

    /// Whether the absolute `path` depends on the folder: any file system node visited while
    /// resolving it lies inside the folder, the links on the way included (deleting the folder
    /// would break the path even when it ends outside). Three readings, any of which holds:
    /// [`Inside::endpoints`] (the path and each of its prefixes resolved whole), and
    /// [`Inside::walk`] with and without folding `..` lexically first (as a Windows path is, and
    /// as a Unix path is not), so each platform's reading is one of them. An error in any reading
    /// is `Err`, which holds.
    fn holds(&self, probe: &dyn Probe, path: &Path) -> Result<bool, String> {
        Ok(self.endpoints(probe, path)? || self.walk(probe, path, false)? || self.walk(probe, path, true)?)
    }

    /// Resolve the absolute `path` one name at a time through the file system and tell whether any
    /// node visited lies inside the folder. From the root's canonical path, each name is looked at
    /// unfollowed ([`Probe::node`]) at `<where the walk is>/<name>`, and that location is tested
    /// first: a link inside the folder holds it before it is followed. A plain node moves the walk
    /// to its canonical path (tested again). A link is followed: its target (absolute, or relative
    /// to the link's folder) followed by the names still to come becomes the path walked, from its
    /// root (folded again when `fold`). A `..` goes to the parent of where the walk is (with every
    /// link before it resolved, as Unix resolves it). From the first name that is not found, the
    /// rest is applied by name (`..` removing the name before it), every location tested. Not
    /// found is the only error that counts as absence: any other failure, an unclear node, a link
    /// target that is neither absolute nor relative (a Windows path rooted on no drive, or a
    /// drive with no root), and more than [`MAX_LINKS`] links (a loop among them) are `Err`.
    fn walk(&self, probe: &dyn Probe, path: &Path, fold: bool) -> Result<bool, String> {
        let mut path = if fold { folded(path) } else { path.to_path_buf() };
        let mut links = 0;
        'path: loop {
            let comps: Vec<Component<'_>> = path.components().collect();
            let base = match comps.iter().position(|c| matches!(c, Component::RootDir)) {
                Some(i) if path.is_absolute() => i + 1,
                _ => return Err(format!("{}: not an absolute path", path.display())),
            };
            let root: PathBuf = comps[..base].iter().collect();
            let mut at = probe.canonicalize(&root).map_err(|err| format!("{}: {err}", root.display()))?;
            if self.contains(&at) {
                return Ok(true);
            }
            let mut missing = false;
            for (i, c) in comps.iter().enumerate().skip(base) {
                let name = match c {
                    Component::CurDir => continue,
                    Component::ParentDir => {
                        at.pop();
                        if self.contains(&at) {
                            return Ok(true);
                        }
                        continue;
                    }
                    Component::Normal(name) => name,
                    Component::Prefix(_) | Component::RootDir => return Err(format!("{}: a root inside the path", path.display())),
                };
                let next = at.join(name);
                if self.contains(&next) {
                    return Ok(true);
                }
                if missing {
                    at = next;
                    continue;
                }
                match probe.node(&next) {
                    Err(err) if err.kind() == ErrorKind::NotFound => {
                        missing = true;
                        at = next;
                    }
                    Err(err) => return Err(format!("{}: {err}", next.display())),
                    Ok(Node::Unclear) => return Err(format!("{}: it may redirect, and cannot be read as a link", next.display())),
                    Ok(Node::Plain) => {
                        at = probe.canonicalize(&next).map_err(|err| format!("{}: {err}", next.display()))?;
                        if self.contains(&at) {
                            return Ok(true);
                        }
                    }
                    Ok(Node::Link(target)) => {
                        links += 1;
                        if links > MAX_LINKS {
                            return Err(format!("{}: more than {MAX_LINKS} links on the way (or a loop)", next.display()));
                        }
                        if !target.is_absolute() && (target.has_root() || matches!(target.components().next(), Some(Component::Prefix(_)))) {
                            return Err(format!("{} leads to {}, which is neither absolute nor relative", next.display(), target.display()));
                        }
                        // `at` is the link's folder; an absolute target replaces it.
                        let mut then = at.join(&target);
                        for rest in &comps[i + 1..] {
                            then.push(rest.as_os_str());
                        }
                        path = if fold { folded(&then) } else { then };
                        continue 'path;
                    }
                }
            }
            return Ok(false);
        }
    }

    /// Whether the absolute `path` resolves, or any of its prefixes resolves, into the folder,
    /// each resolved whole by the file system. The path is resolved as it is written, before
    /// anything is folded: first the whole path, then each of its prefixes (the root, the root and
    /// its first name, and so on). A prefix that exists and resolves into the folder holds it
    /// (the way to the file goes through the folder). When the whole path exists, its resolution
    /// is where it leads. When it does not, it leads to the resolution of its longest existing
    /// prefix followed by the rest of its names, a `..` there removing the name before it (none of
    /// those names exists, so none is a link). Only "not found" counts as not existing: any other
    /// failure, a path that is not absolute and a path none of whose prefixes exists are `Err`.
    fn endpoints(&self, probe: &dyn Probe, path: &Path) -> Result<bool, String> {
        let comps: Vec<Component<'_>> = path.components().collect();
        let base = match comps.iter().position(|c| matches!(c, Component::RootDir)) {
            Some(i) if path.is_absolute() => i + 1,
            _ => return Err("not an absolute path".into()),
        };
        let whole = match probe.canonicalize(path) {
            Ok(real) if real.starts_with(&self.canonical) => return Ok(true),
            Ok(real) => Some(real),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => return Err(err.to_string()),
        };
        // Every prefix shorter than the whole path, `prefix` holding the first `k` components.
        let mut prefix: PathBuf = comps[..base].iter().collect();
        let mut deepest: Option<(usize, PathBuf)> = None;
        for k in base..comps.len() {
            if k > base {
                // Pushed as written: a `..` is kept for the file system to resolve.
                prefix.push(comps[k - 1].as_os_str());
            }
            match probe.canonicalize(&prefix) {
                Ok(real) if real.starts_with(&self.canonical) => return Ok(true),
                Ok(real) => deepest = Some((k, real)),
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(format!("{}: {err}", prefix.display())),
            }
        }
        if whole.is_some() {
            return Ok(false);
        }
        let Some((k, mut at)) = deepest else { return Err("no folder on its way exists".into()) };
        for c in &comps[k..] {
            match c {
                Component::ParentDir => {
                    at.pop();
                }
                Component::CurDir => {}
                other => at.push(other.as_os_str()),
            }
        }
        Ok(at.starts_with(&self.canonical))
    }
}

/// `path` with `.` dropped and each `..` removing the name before it (never the root), by name only.
fn folded(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}
