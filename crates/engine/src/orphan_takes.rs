//! Interrupted take files no plan accounts for (ADR 0073 amendment 2026-12-13, 4.6): autosave
//! recovery looks in the recording folders it trusts for the files the recorder wrote under the
//! take-origin protocol (those carrying a `tlpl` chunk before `data`) that nothing accounts for:
//! not a source of the document, not listed as an unplaced take, not named by the plan being
//! recovered or by another kept recording's plan. It does not depend on a readable plan.
//!
//! A file found is never repaired, moved or deleted. One whose verified descriptor names the pass
//! being recovered is listed as an unplaced take of that pass, never retried on open (the plan
//! does not name it, so no member is claimed). Any other (another pass, no plan, a pending or
//! unverifiable descriptor) is kept where it is and attached to nothing: a folder, a file name
//! or a track number alone establishes neither session nor destination. Each is said with its
//! full path.

use crate::Engine;
use crate::io::Recording;
use std::path::{Path, PathBuf};
use transit_audio_io::take_origin::Origin;
use transit_model::{PassId, Session};

/// The most entries read from one recording folder; a folder holding more is said to have been
/// searched only that far.
pub(crate) const MOST_ENTRIES: usize = 10_000;

/// An interrupted take file nothing accounts for: its path (canonical) and what its header says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub path: PathBuf,
    pub origin: Origin,
}

/// What [`discover`] found, and the folders it searched only `MOST_ENTRIES` far.
#[derive(Debug, Default)]
pub(crate) struct Discovery {
    pub found: Vec<Found>,
    pub partial: Vec<PathBuf>,
}

/// The files of `folders` carrying a `tlpl` chunk whose canonical path is not in `accounted`:
/// regular files named `.wav` (any case), links not followed, in name order; at most
/// [`MOST_ENTRIES`] entries of each folder are read.
pub(crate) fn discover(folders: &[PathBuf], accounted: &[PathBuf]) -> Discovery {
    let mut d = Discovery::default();
    for folder in folders {
        let Ok(entries) = std::fs::read_dir(folder) else { continue };
        let mut files = Vec::new();
        for (n, entry) in entries.enumerate() {
            if n >= MOST_ENTRIES {
                d.partial.push(folder.clone());
                break;
            }
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            let wav = path.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("wav"));
            if wav && entry.file_type().is_ok_and(|t| t.is_file()) {
                files.push(path);
            }
        }
        files.sort();
        for path in files {
            let Ok(canonical) = std::fs::canonicalize(&path) else { continue };
            if accounted.contains(&canonical) || d.found.iter().any(|f| f.path == canonical) {
                continue;
            }
            let origin = crate::take_origin::origin_of(&canonical);
            if origin != Origin::Absent {
                d.found.push(Found { path: canonical, origin });
            }
        }
    }
    d
}

/// The canonical paths the document `s` (opened from the session file `origin`), the `plan` being
/// recovered and the plans of the other folders directly under the autosave root `root` (kept
/// recordings and other leftovers; `own` is the one being recovered) account for. A path that
/// cannot be resolved accounts for nothing.
pub(crate) fn accounted(s: &Session, origin: Option<&str>, plan: Option<&Recording>, root: Option<&Path>, own: &Path) -> Vec<PathBuf> {
    let home = origin.and_then(|o| Path::new(o).parent());
    let resolve = |p: &str| {
        let p = Path::new(p);
        let p = if p.is_relative() { home.map(|h| h.join(p))? } else { p.to_path_buf() };
        std::fs::canonicalize(p).ok()
    };
    let mut out: Vec<PathBuf> = s.sources.iter().filter_map(|src| resolve(&src.path)).collect();
    out.extend(s.unplaced_takes.iter().filter_map(|u| match u {
        transit_model::UnplacedTake::File { path, .. } => resolve(path),
        transit_model::UnplacedTake::Legacy(_) => None,
    }));
    let named = |plan: &Recording, out: &mut Vec<PathBuf>| out.extend(plan.takes.iter().filter_map(|t| std::fs::canonicalize(&t.path).ok()));
    if let Some(plan) = plan {
        named(plan, &mut out);
    }
    let others = root.and_then(|r| std::fs::read_dir(r).ok()).into_iter().flatten().flatten().take(crate::autosave::SEARCH_FOLDERS);
    for dir in others.map(|e| e.path()).filter(|d| d != own && d.is_dir()) {
        if let Some(plan) = crate::autosave::plan_of(&dir) {
            named(&plan, &mut out);
        }
    }
    out
}

/// Keep what [`discover`] found in `e`'s document: a file whose verified descriptor names the pass
/// `pass` listed unplaced, tagged with it (so never retried on open); every file said with its
/// full path, and a folder searched only part way said.
///
/// The rule for the listing: a descriptor's member index never satisfies or breaks a listing
/// check by itself. The entry is tagged with the pass ([`transit_model::UnplacedTake::tagged`]),
/// never made a member of it (`member_of`), so the O.4.3 consistency check and the recovery of
/// the pass's members by index see only what the plan itself names.
pub(crate) fn keep(e: &mut Engine, d: Discovery, pass: Option<PassId>) {
    for f in d.found {
        let shown = crate::file_access::plain(f.path);
        let ours = match (f.origin, pass) {
            (Origin::Verified(o), Some(p)) => o.pass == p.bits().to_le_bytes(),
            _ => false,
        };
        if let (true, Some(p)) = (ours, pass) {
            let entry = transit_model::UnplacedTake::new(shown.display().to_string(), OWN_PASS.to_string(), None, false).tagged(p);
            e.session_mut().unplaced_takes.push(entry);
        }
        log::warn!("recovery: {}: an interrupted recording nothing accounts for ({:?}); kept where it is", shown.display(), f.origin);
        e.warn(crate::take_origin::unplaced_text(&shown));
    }
    for folder in d.partial {
        let shown = crate::file_access::plain(folder);
        log::warn!("recovery: {}: searched only its first {MOST_ENTRIES} entries for interrupted recordings", shown.display());
        e.warn(format!("Only the first {MOST_ENTRIES} files in {} were checked for interrupted recordings.", shown.display()));
    }
}

/// The reason a file of the recovered pass its plan does not name is listed with.
pub(crate) const OWN_PASS: &str = "an interrupted recording of this pass that its plan does not name";
