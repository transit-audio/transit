//! Which MIDI journal belongs to an interrupted recording, and whether recovery may use or delete it (moved from
//! `autosave.rs` for the file-size budget; unchanged).

use super::*;

/// `path`, which `left`'s plan names as its MIDI journal, is one transit wrote: a regular file
/// with the journal extension in a folder it records into (as [`repair_take`] checks a take), or
/// the copy a retained pass owns in `left`'s own folder ([`retain`]).
/// The plan is only a file in a folder, so nothing it names is trusted further than that.
pub(super) fn trusted_journal(left: &Leftover, path: &Path) -> std::io::Result<()> {
    let refuse = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{}: {why}", path.display()));
    if path.extension().and_then(|e| e.to_str()) != Some(crate::midi_journal::EXTENSION) {
        return Err(refuse("not a MIDI journal file name"));
    }
    if !std::fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(refuse("not a regular file"));
    }
    let folder = path.parent().and_then(|d| std::fs::canonicalize(d).ok());
    let owned = std::fs::canonicalize(&left.dir).ok();
    if !folder.is_some_and(|d| owned.as_ref() == Some(&d) || take_folders(left).contains(&d)) {
        return Err(refuse("not in a folder transit records into"));
    }
    Ok(())
}

/// Is `left`'s MIDI journal still there and one [`recover`] may use? After a failed
/// recovery this says the failure may pass (a locked file) and the leftover is worth keeping. The
/// journal is the one its plan names, or the one found by its pass's identity (part 7.8).
pub fn midi_journal_usable(left: &Leftover) -> bool {
    pass_journal(left).is_some_and(|j| trusted_journal(left, &j).is_ok())
}

/// The journal of `left`'s pass: the one its plan names, else, for a plan that expects MIDI and
/// names none, the one journal found by its pass's identity ([`expected_journal`]; part 7.8).
pub(super) fn pass_journal(left: &Leftover) -> Option<PathBuf> {
    left.midi_journal.clone().or_else(|| match expected_journal(left) {
        Expected::Found(path) => Some(path),
        Expected::None | Expected::Several(_) => None,
    })
}

/// What recovery has of an interrupted pass's MIDI ([`journal_pass`]).
pub(super) enum Midi {
    /// No MIDI to place: the plan names no journal, or the autosave
    /// already holds the pass's clips.
    None,
    /// The journal, read back for placing (a journal holding no event places nothing).
    Pass(Box<crate::midi_journal::JournalPass>),
    /// The plan names a journal recovery cannot use, said in `why`; `listed` is the journal when
    /// it is one transit wrote, to list with the pass. The journal is left exactly as it is.
    Unavailable { why: String, listed: Option<PathBuf> },
    /// The journal's header names another pass or another latch than the plan (both sides carry
    /// the identity): said in `why`, the journal listed with the pass and left exactly as it is.
    Conflict { why: String, journal: PathBuf },
}

/// Which identity a journal's header contradicts its plan on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Conflict {
    Pass,
    Latch,
}

/// Does the header of the journal read back as `journal` (its `pass_id` and `latch_id`) contradict
/// `plan`'s? Only when both sides carry an identity: one a journal or plan written before it
/// existed lacks is no evidence either way.
fn conflict(plan: Option<&Recording>, journal: &Recording) -> Option<Conflict> {
    let plan = plan?;
    fn differ<T: PartialEq>(a: Option<T>, b: Option<T>) -> bool {
        matches!((a, b), (Some(a), Some(b)) if a != b)
    }
    if differ(plan.pass_id, journal.pass_id) {
        Some(Conflict::Pass)
    } else if differ(plan.latch_id, journal.latch_id) {
        Some(Conflict::Latch)
    } else {
        None
    }
}

/// The journal at `path` contradicts `left`'s plan ([`conflict`]); a journal whose header cannot
/// be read shows nothing either way.
pub(super) fn conflicting(left: &Leftover, path: &Path) -> bool {
    let header = crate::midi_journal::read(path).ok().map(|j| j.header);
    header.is_some_and(|h| {
        conflict(plan_of(&left.dir).as_ref(), &Recording { pass_id: h.pass_id, latch_id: h.latch_id, ..Recording::new(0) }).is_some()
    })
}

/// The MIDI of the pass `left`'s plan names (#25). A journal the plan names is expected MIDI:
/// missing, not one transit wrote in a folder it records into, unopenable or unreadable, it is
/// unavailable, never deleted, changed, or (when not trusted) read. A journal cut off by the crash
/// reads back its complete records. With the clips already in the autosave, the journal transit
/// wrote is deleted: they are placed.
pub(super) fn journal_pass(left: &Leftover) -> Midi {
    let found;
    let journal = match left.midi_journal.as_deref() {
        Some(journal) => journal,
        None if left.midi_placed => return Midi::None,
        // A pass that expected MIDI and whose plan names no journal yet (its header was written
        // after the plan on disk): the journal naming the pass, never "no MIDI" (part 7.8).
        None => match expected_journal(left) {
            Expected::Found(path) => {
                found = path;
                &found
            }
            Expected::None => return Midi::None,
            Expected::Several(n) => {
                return Midi::Unavailable { why: format!("{n} MIDI journals name its pass, so which one it recorded cannot be told"), listed: None };
            }
        },
    };
    let trusted = trusted_journal(left, journal);
    if left.midi_placed {
        match trusted {
            // Contradicting evidence is never retired automatically (the judge's ruling B).
            Ok(()) if conflicting(left, journal) => log::warn!("autosave: left a MIDI journal naming another recording alone"),
            Ok(()) => {
                let _ = std::fs::remove_file(journal);
            }
            Err(err) => log::warn!("autosave: left the MIDI journal alone: {err}"),
        }
        return Midi::None;
    }
    let shown = journal.display();
    let unavailable = |why: String, listed: bool| Midi::Unavailable { why, listed: listed.then(|| journal.to_path_buf()) };
    match trusted {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return unavailable(format!("its MIDI journal is missing ({shown})"), false),
        Err(err) => return unavailable(format!("its MIDI journal was not used ({err})"), false),
        Ok(()) => {}
    }
    if let Err(err) = std::fs::File::open(journal) {
        return unavailable(format!("its MIDI journal could not be opened ({shown}: {err})"), true);
    }
    // The audio takes of the same pass: its laps are cut through the same end as theirs.
    let plan = plan_of(&left.dir);
    let takes = plan.as_ref().map(|p| p.takes.clone()).unwrap_or_default();
    match crate::midi_journal::read_pass(journal, takes) {
        // A header naming another pass or another latch than the plan's (ADR 0073 part 7.8, the
        // judge's ruling B): the pass is refused whole, saying which and where the journal is.
        Ok(pass) => match conflict(plan.as_ref(), &pass.plan) {
            Some(c) => {
                let what = match c {
                    Conflict::Pass => "recording",
                    Conflict::Latch => "transport latch",
                };
                // Said in the form the plan names it or it was found in (`known_take_folders`).
                let at = crate::file_access::plain(journal.to_path_buf());
                let why = format!("its MIDI journal identifies a different {what}. The journal was kept at {}", at.display());
                Midi::Conflict { why, journal: journal.to_path_buf() }
            }
            None => match pass.ended_by(plan.as_ref()) {
                Ok(pass) => Midi::Pass(Box::new(pass)),
                Err(err) => unavailable(format!("what it holds past the end of its recording could not be kept ({err})"), true),
            },
        },
        Err(err) => unavailable(format!("its MIDI journal could not be read ({err})"), true),
    }
}

/// What [`expected_journal`] found.
enum Expected {
    /// The plan does not expect MIDI (or names no pass), or no journal names the pass: no journal
    /// was written (the pass had not latched its MIDI).
    None,
    Found(PathBuf),
    /// More than one journal names the pass.
    Several(usize),
}

/// The MIDI journal of `left`'s pass when its plan expects MIDI but names no journal: the one
/// journal in the folders transit records into whose header names the pass's identity (ADR 0073
/// amendment 2026-12-13, part 7.8). At most [`crate::orphan_takes::MOST_ENTRIES`] entries of each
/// folder are read.
fn expected_journal(left: &Leftover) -> Expected {
    let Some(pass) = plan_of(&left.dir).filter(|p| p.midi_expected).and_then(|p| p.pass_id) else { return Expected::None };
    let mut found: Vec<PathBuf> = Vec::new();
    for folder in known_take_folders(left) {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for path in entries.flatten().take(crate::orphan_takes::MOST_ENTRIES).map(|e| e.path()) {
            if trusted_journal(left, &path).is_err() || crate::io::is_left_out_copy(&path) || found.contains(&path) {
                continue;
            }
            if crate::midi_journal::read(&path).is_ok_and(|j| j.header.pass_id == Some(pass)) {
                found.push(path);
            }
        }
    }
    match found.len() {
        0 => Expected::None,
        1 => Expected::Found(found.remove(0)),
        n => Expected::Several(n),
    }
}

/// How many folders below the autosave root [`unshared_journal`] searches through, and how many
/// folders it reads at most: a root beyond either keeps the journal.
const SEARCH_DEPTH: usize = 16;
pub(crate) const SEARCH_FOLDERS: usize = 10_000;

/// `journal` (named by `left`'s plan) lies in `left`'s own folder, or no other folder under the
/// autosave root names it in its plan. The root is searched through its whole tree, folder by
/// folder in name order, without following links; `left`'s own folder, removed with it, is left
/// out. Every way the check can stop short counts as naming it, so the journal is kept: a folder
/// that cannot be listed, a plan that cannot be read, a path a plan names that cannot be resolved
/// (a path that does not exist is not this journal), a link to a folder, or a tree larger or
/// deeper than the search goes.
pub(super) fn unshared_journal(left: &Leftover, journal: &Path) -> std::io::Result<()> {
    let shared = |why: String| std::io::Error::other(format!("{}: {why}", journal.display()));
    let own = std::fs::canonicalize(&left.dir)?;
    let wanted = std::fs::canonicalize(journal)?;
    if wanted.parent() == Some(own.as_path()) {
        return Ok(());
    }
    let root = left.dir.parent().ok_or_else(|| shared("the autosave root is unknown".into()))?;
    let names = |j: &Path| {
        j == journal
            || match std::fs::canonicalize(j) {
                Ok(other) => other == wanted,
                Err(err) => err.kind() != std::io::ErrorKind::NotFound,
            }
    };
    let mut pending = vec![(root.to_path_buf(), 0)];
    let mut read = 0;
    while let Some((dir, depth)) = pending.pop() {
        read += 1;
        if read > SEARCH_FOLDERS {
            return Err(shared(format!("the autosave root holds more than {SEARCH_FOLDERS} folders to search")));
        }
        if depth > 0 {
            match std::fs::symlink_metadata(dir.join(RECORDING)) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
                Ok(_) => {
                    let plan = plan_of(&dir).ok_or_else(|| shared(format!("the plan in {} cannot be read", dir.display())))?;
                    if plan.midi_journal.as_deref().is_some_and(names) {
                        return Err(shared(format!("another plan names it, or may ({})", dir.display())));
                    }
                }
            }
        }
        let mut folders = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_symlink() {
                match std::fs::metadata(&path) {
                    Ok(m) if m.is_dir() => return Err(shared(format!("{} is a link to a folder", path.display()))),
                    Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
                    _ => {}
                }
            } else if kind.is_dir() && path != left.dir && std::fs::canonicalize(&path)? != own {
                folders.push(path);
            }
        }
        if !folders.is_empty() && depth >= SEARCH_DEPTH {
            return Err(shared(format!("folders lie deeper than {SEARCH_DEPTH} under the autosave root")));
        }
        folders.sort();
        pending.extend(folders.into_iter().rev().map(|f| (f, depth + 1)));
    }
    Ok(())
}
