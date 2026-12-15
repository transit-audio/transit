//! A recording start that was refused (not placed, ADR 0076 draft): the recorder keeps the audio it
//! captured in a file beside each take ([`transit_model::refused_start_file`]), and the session
//! lists that file as an unplaced take (the placement design's option (b), the maintainer's ruling
//! of 2026-12-15). Never placed: not on Stop, not on open (no retry), not by crash recovery (the
//! file is not the recording plan's take, and a take whose start was refused is never repaired or
//! placed from the plan). The musician can import the file by hand.
use crate::Engine;
use std::path::{Path, PathBuf};
use transit_model::UnplacedTake;

/// What an entry says of a refused start's kept file: `why` is the refusal's own text.
pub fn refused_start_reason(why: &str) -> String {
    format!("recording start not placed: {why}")
}

/// The entry for the kept file `path`: no source, never retried on open, in no pass.
fn entry(path: &Path, reason: String) -> UnplacedTake {
    UnplacedTake::new(path.display().to_string(), reason, None, false)
}

/// List each file in `kept` (a refused start's captured audio) as an unplaced take with the
/// refusal `why`, in every history step (Undo never drops it).
pub fn list_refused_start(e: &mut Engine, kept: &[PathBuf], why: &str) {
    let entries: Vec<UnplacedTake> = kept.iter().map(|path| entry(path, refused_start_reason(why))).collect();
    e.remember_unplaced_takes(&entries);
}

/// Was the start of the take `take` refused (its kept file is there)? Such a take holds no frame
/// of its own and is never placed or repaired.
pub(crate) fn start_refused(take: &Path) -> bool {
    transit_model::refused_start_file(take).exists()
}

#[cfg(test)]
#[path = "refused_start_tests.rs"]
mod tests;
