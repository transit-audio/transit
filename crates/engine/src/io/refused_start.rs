//! A recording start that was refused (not placed, ADR 0076 draft): the recorder keeps the audio it
//! captured in a file beside each take ([`transit_model::refused_start_file`]), and the session
//! lists that file as an unplaced take (the placement design's option (b), the maintainer's ruling
//! of 2026-12-15). Never placed: not on Stop, not on open (no retry), not by crash recovery (the
//! file is not the recording plan's take, and a take whose start was refused is never repaired or
//! placed from the plan). The musician can import the file by hand.
use crate::Engine;
use std::path::{Path, PathBuf};
use transit_model::{Session, UnplacedTake};

/// What an entry says of a refused start's kept file: `why` is the refusal's own text.
pub fn refused_start_reason(why: &str) -> String {
    format!("recording start not placed: {why}")
}

/// What an entry says of a kept file crash recovery found (the refusal's reason was not saved).
const FOUND_AFTER_A_CRASH: &str = "recording start not placed; found after the app closed unexpectedly; whether it is complete is not known";

/// The entry for the kept file `path`: no source, never retried on open, in no pass.
fn entry(path: &Path, reason: String) -> UnplacedTake {
    UnplacedTake::new(path.display().to_string(), reason, None, false)
}

/// List each file in `kept` (a refused start's captured audio) as an unplaced take with the
/// refusal `why`, in every history step (Undo never drops it).
pub fn list_refused_start(e: &mut Engine, kept: &[PathBuf], why: &str) {
    let kept: Vec<_> = kept.iter().map(|path| (path.clone(), None)).collect();
    list_refused_captures(e, &kept, why);
}

/// [`list_refused_start`], each file with what it holds of its recording: that a take is not placed
/// says nothing of whether it is complete (#846).
pub fn list_refused_captures(e: &mut Engine, kept: &[(PathBuf, Option<transit_model::Capture>)], why: &str) {
    list_kept(e, kept, &refused_start_reason(why));
}

/// List each file in `kept` with `reason` as it stands: for kept audio whose reason is not its start.
pub fn list_kept(e: &mut Engine, kept: &[(PathBuf, Option<transit_model::Capture>)], reason: &str) {
    let entries: Vec<UnplacedTake> = kept.iter().map(|(path, held)| entry(path, reason.to_string()).captured(*held)).collect();
    e.remember_unplaced_takes(&entries);
}

/// List the file that holds a part of a take the take's own file does not (#846): the take itself
/// may well be placed, and the entry says what the file is.
pub fn list_apart(e: &mut Engine, apart: &crate::recording_notice::Apart) {
    if let Some(file) = &apart.file {
        list_kept(e, &[(file.clone(), None)], &crate::take_origin::apart_reason(apart));
    }
}

/// Was the start of the take `take` refused (its kept file is there)? Such a take holds no frame
/// of its own and is never placed or repaired.
pub(crate) fn start_refused(take: &Path) -> bool {
    transit_model::refused_start_file(take).exists()
}

/// Crash recovery: list the kept file of each take in `takes` whose start was refused, unless the
/// recovered session `s` lists that file already.
pub(crate) fn list_left_refused<'a>(s: &mut Session, takes: impl IntoIterator<Item = &'a Path>) {
    for take in takes {
        let kept = transit_model::refused_start_file(take);
        let shown = kept.display().to_string();
        let listed = s.unplaced_takes.iter().any(|u| matches!(u, UnplacedTake::File { path, .. } if *path == shown));
        if kept.is_file() && !listed {
            s.unplaced_takes.push(entry(&kept, FOUND_AFTER_A_CRASH.into()));
        }
    }
}

/// Crash recovery: list `take`, which holds audio beside its kept file (the beginning it lacks is in
/// that one), as kept and not placed, unless `s` lists it already.
pub(crate) fn list_left_beside(s: &mut Session, take: &Path) {
    let shown = take.display().to_string();
    if !s.unplaced_takes.iter().any(|u| matches!(u, UnplacedTake::File { path, .. } if *path == shown)) {
        s.unplaced_takes.push(entry(take, FOUND_AFTER_A_CRASH.into()));
    }
}

#[cfg(test)]
#[path = "refused_start_tests.rs"]
mod tests;
