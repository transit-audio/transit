//! Interrupted recordings no plan accounts for (ADR 0073 amendment 2026-12-13, 4.6, and the
//! judge's ruling A, approved by the maintainer 2026-12-15): autosave recovery looks in the
//! recording folders it trusts for the take files the recorder wrote under the take-origin protocol
//! (those carrying a `tlpl` chunk before `data`) and the MIDI journals that nothing accounts for:
//! not a source of the document, not listed as an unplaced take, not named by the plan being
//! recovered or by another kept recording's plan, not the journal of the pass being recovered,
//! and, for a journal, not one whose header names another kept recording's pass. It does not
//! depend on a readable plan.
//!
//! A file found is never repaired, moved, deleted or placed. One whose verified descriptor names
//! the pass being recovered is listed as an unplaced take of that pass, never retried on open (the
//! plan does not name it, so no member is claimed). Every other one (another pass, no plan, a
//! pending or unverifiable descriptor, a journal, readable or not) is listed once, untagged, with
//! no source and no member, never retried on open, for discovery only: the entry establishes no
//! session ownership, pass membership or placement destination. Each is said with its full path.

use crate::Engine;
use crate::io::Recording;
use std::path::{Path, PathBuf};
use transit_audio_io::take_origin::Origin;
use transit_model::{PassId, Session};

/// The most entries read from one recording folder; a folder holding more is said to have been
/// searched only that far.
pub(crate) const MOST_ENTRIES: usize = 10_000;

/// An interrupted take file nothing accounts for: its path, as found in the folder searched (the
/// form the session knows that folder by), and what its header says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub path: PathBuf,
    pub origin: Origin,
}

/// A MIDI journal nothing accounts for: its path, as found in the folder searched, and whether it
/// could be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FoundJournal {
    pub path: PathBuf,
    pub readable: bool,
}

/// What [`discover`] found, and the folders it searched only `MOST_ENTRIES` far.
#[derive(Debug, Default)]
pub(crate) struct Discovery {
    pub found: Vec<Found>,
    pub journals: Vec<FoundJournal>,
    pub partial: Vec<PathBuf>,
}

/// What the document, the plan being recovered and the other plans under the autosave root
/// account for: canonical paths, and the passes of the other plans.
#[derive(Debug, Default)]
pub(crate) struct Accounted {
    pub paths: Vec<PathBuf>,
    pub passes: Vec<PassId>,
}

/// The files of `folders` nothing in `accounted` accounts for: regular files named `.wav` (any
/// case) carrying a `tlpl` chunk, and regular files with the MIDI journal's extension whose header
/// does not name a pass `accounted` holds; links not followed, in name order; at most
/// [`MOST_ENTRIES`] entries of each folder are read. A file is known by its resolved path (two
/// names of one file are one file) and kept with the path it was found at, so it is said in the
/// form of the folder searched, never in a resolved form the person did not choose.
pub(crate) fn discover(folders: &[PathBuf], accounted: &Accounted) -> Discovery {
    let mut d = Discovery::default();
    let mut kept: Vec<PathBuf> = Vec::new();
    for folder in folders {
        let Ok((entries, more)) = crate::io::list_dir(folder, MOST_ENTRIES) else { continue };
        if more {
            d.partial.push(folder.clone());
        }
        let ext = |p: &Path, x: &str| p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(x));
        let mut files: Vec<PathBuf> = entries.into_iter().filter(|(_, kind)| *kind == crate::io::EntryKind::File).map(|(p, _)| p).collect();
        files.sort();
        for path in files {
            let (wav, journal) = (ext(&path, "wav"), ext(&path, crate::midi_journal::EXTENSION));
            if !wav && !journal {
                continue;
            }
            let Ok(canonical) = crate::io::canonical(&path) else { continue };
            if accounted.paths.contains(&canonical) || kept.contains(&canonical) {
                continue;
            }
            if wav {
                let origin = crate::take_origin::origin_of(&canonical);
                if origin != Origin::Absent {
                    kept.push(canonical);
                    d.found.push(Found { path, origin });
                }
                continue;
            }
            let header = crate::midi_journal::read(&canonical).ok().map(|j| j.header);
            if header.as_ref().and_then(|h| h.pass_id).is_some_and(|p| accounted.passes.contains(&p)) {
                continue;
            }
            kept.push(canonical);
            d.journals.push(FoundJournal { path, readable: header.is_some() });
        }
    }
    d
}

/// What the document `s` (opened from the session file `origin`), the `plan` being recovered, the
/// journal of its pass (`journal`, named or found by its identity) and the plans of the other
/// folders directly under the autosave root `root` (kept recordings and other leftovers; `own` is
/// the one being recovered) account for. A path that cannot be resolved accounts for nothing.
pub(crate) fn accounted(
    s: &Session,
    origin: Option<&str>,
    plan: Option<&Recording>,
    journal: Option<&Path>,
    root: Option<&Path>,
    own: &Path,
) -> Accounted {
    let home = origin.and_then(|o| Path::new(o).parent());
    let resolve = |p: &str| {
        let p = Path::new(p);
        let p = if p.is_relative() { home.map(|h| h.join(p))? } else { p.to_path_buf() };
        crate::io::canonical(&p).ok()
    };
    let mut out = Accounted { paths: s.sources.iter().filter_map(|src| resolve(&src.path)).collect(), passes: Vec::new() };
    out.paths.extend(s.unplaced_takes.iter().filter_map(|u| match u {
        transit_model::UnplacedTake::File { path, .. } => resolve(path),
        transit_model::UnplacedTake::Legacy(_) => None,
    }));
    out.paths.extend(journal.and_then(|j| crate::io::canonical(j).ok()));
    let named = |plan: &Recording, out: &mut Vec<PathBuf>| {
        out.extend(plan.takes.iter().map(|t| t.path.as_path()).chain(plan.midi_journal.as_deref()).filter_map(|p| crate::io::canonical(p).ok()));
    };
    if let Some(plan) = plan {
        named(plan, &mut out.paths);
    }
    let others = root.and_then(|r| crate::io::list_dir(r, crate::autosave::SEARCH_FOLDERS).ok()).map(|(entries, _)| entries).unwrap_or_default();
    for dir in others.into_iter().filter(|(d, kind)| d != own && *kind == crate::io::EntryKind::Folder).map(|(d, _)| d) {
        if let Some(plan) = crate::autosave::plan_of(&dir) {
            named(&plan, &mut out.paths);
            out.passes.extend(plan.pass_id);
        }
    }
    out
}

/// Keep what [`discover`] found in `e`'s document: a take file whose verified descriptor names the
/// pass `pass` listed unplaced, tagged with it (so never retried on open); every other file found
/// listed once, untagged, with no source and no member, never retried on open, for discovery only;
/// every file said with its full path, and a folder searched only part way said.
///
/// The rule for the listing: a descriptor's member index never satisfies or breaks a listing
/// check by itself. The entry is tagged with the pass ([`transit_model::UnplacedTake::tagged`]),
/// never made a member of it (`member_of`), so the O.4.3 consistency check and the recovery of
/// the pass's members by index see only what the plan itself names. An untagged entry claims no
/// pass: only a verified descriptor names one.
///
/// The facts of the takes the document already lists for the pass are stored with them here too:
/// this is recovery's last step for a pass, placed or refused.
pub(crate) fn keep(e: &mut Engine, d: Discovery, pass: Option<PassId>) {
    if let Some(pass) = pass {
        crate::io::describe_recovered(e, pass);
    }
    for f in d.found {
        let shown = crate::file_access::plain(f.path);
        let ours = match (f.origin, pass) {
            (Origin::Verified(o), Some(p)) => o.pass == p.bits().to_le_bytes(),
            _ => false,
        };
        let why = if ours { OWN_PASS } else { UNACCOUNTED };
        let track = match f.origin {
            Origin::Verified(o) if ours => Some(transit_model::TrackId(o.track)),
            _ => None,
        };
        let entry = transit_model::UnplacedTake::new(shown.display().to_string(), why.to_string(), None, false)
            .described(crate::io::recovered_facts(&shown, track));
        let entry = match (ours, pass) {
            (true, Some(p)) => entry.tagged(p),
            _ => entry,
        };
        e.session_mut().unplaced_takes.push(entry);
        log::warn!("recovery: {}: an interrupted recording nothing accounts for ({:?}); kept where it is", shown.display(), f.origin);
        e.warn(crate::take_origin::unplaced_text(&shown));
    }
    for j in d.journals {
        let shown = crate::file_access::plain(j.path);
        let why = if j.readable { JOURNAL } else { UNREADABLE_JOURNAL };
        e.session_mut().unplaced_takes.push(transit_model::UnplacedTake::new(shown.display().to_string(), why.to_string(), None, false));
        log::warn!("recovery: {}: a MIDI journal nothing accounts for (readable: {}); kept where it is", shown.display(), j.readable);
        // A readable journal no plan names may hold notes Stop already placed: said as hedged as
        // its listing's reason (independent read N3). One that cannot be read is a recording that
        // could not be placed (part 5's "No trustworthy destination").
        e.warn(if j.readable { found_journal_text(&shown) } else { crate::take_origin::unplaced_text(&shown) });
    }
    for folder in d.partial {
        let shown = crate::file_access::plain(folder);
        log::warn!("recovery: {}: searched only its first {MOST_ENTRIES} entries for interrupted recordings", shown.display());
        e.warn(partial_text(&shown));
    }
}

/// What is said of a readable MIDI journal found and listed for discovery: that it was kept and
/// where, and that its notes may already be in the session (no plan names it, so nothing shows
/// whether Stop placed them). A warning in plain text (design language, "Warnings and errors").
pub(crate) fn found_journal_text(path: &Path) -> String {
    format!("{FOUND_JOURNAL_LEAD}{}{FOUND_JOURNAL_END}", path.display())
}

/// How [`found_journal_text`] begins.
pub(crate) const FOUND_JOURNAL_LEAD: &str = "A MIDI recording journal was found and kept at ";

/// How [`found_journal_text`] ends.
pub(crate) const FOUND_JOURNAL_END: &str = ". Its notes may already be in the session.";

/// What is said of a recording folder searched only part way.
pub(crate) fn partial_text(folder: &Path) -> String {
    format!("{PARTIAL_LEAD}{MOST_ENTRIES} files in {}{PARTIAL_END}", folder.display())
}

/// How [`partial_text`] begins.
pub(crate) const PARTIAL_LEAD: &str = "Only the first ";

/// How [`partial_text`] ends.
pub(crate) const PARTIAL_END: &str = " were checked for interrupted recordings.";

/// The reason a file of the recovered pass its plan does not name is listed with.
pub(crate) const OWN_PASS: &str = "an interrupted recording of this pass that its plan does not name";

/// The reason any other interrupted take file found is listed with (discovery only).
pub const UNACCOUNTED: &str = "an interrupted recording this session cannot be shown to own; listed so it can be found, never placed automatically";

/// The reason a readable MIDI journal found is listed with (discovery only).
pub const JOURNAL: &str = "a MIDI recording journal no recording plan names (its notes may already be in the session); listed so it can be found, never placed automatically";

/// The reason a MIDI journal found that cannot be read is listed with (discovery only).
pub const UNREADABLE_JOURNAL: &str = "a MIDI recording journal that could not be read; listed so it can be found, never placed automatically";
