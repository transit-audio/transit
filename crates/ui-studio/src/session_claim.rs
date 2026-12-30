//! Which running copy of transit has a session open, so that a launch does not reopen one that another
//! copy is working on (the last save would silently win).
//!
//! A copy holds a lock on a small file of the session's in `<settings>/open-sessions` for as long as the
//! session is open in it. The operating system gives the lock to one of any number that ask at the same
//! moment, and takes it back however the process ends, so nothing is left to clean up after a crash. The
//! files are empty and are never removed: one taken away while another copy opens it would be two locks.
//!
//! Only the reopen at launch asks ([`StudioApp::claim_session`]). Opening by hand works as it did, and
//! holds the claim when it is free.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use crate::StudioApp;

/// The folder of the claims, beside the autosaves.
const DIR: &str = "open-sessions";
/// A claim another copy has is asked for again this often, in seconds: it may have closed the session.
const AGAIN: f64 = 1.0;

/// The claim this copy holds.
#[derive(Debug, Default)]
pub struct State {
    /// The session it is about, and the locked file; `None` while another copy has it.
    of: Option<(PathBuf, Option<File>)>,
    asked: f64,
}

/// One name for a session file however it is written.
fn key(path: &Path) -> String {
    let path = std::fs::canonicalize(path).or_else(|_| std::path::absolute(path)).unwrap_or_else(|_| path.to_path_buf());
    let mut text = path.to_string_lossy().into_owned();
    if cfg!(windows) {
        text = text.to_lowercase();
    }
    // FNV-1a: the same in every build, which the standard library's hasher does not promise.
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{hash:016x}.lock")
}

/// Asks for the session at `path`: the locked file, or `None` when another copy has it.
fn claim(dir: &Path, path: &Path) -> std::io::Result<Option<File>> {
    std::fs::create_dir_all(dir)?;
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join(key(path)))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

impl StudioApp {
    /// Takes the session at `path` for this copy. False when another running copy has it open. Where nothing
    /// can be locked (no settings folder, a network drive without locks) it is said to be free, as before.
    pub(crate) fn claim_session(&mut self, path: &Path) -> bool {
        let Some(dir) = self.autosave_dir.as_deref().map(|d| d.with_file_name(DIR)) else { return true };
        if self.session_claim.of.as_ref().is_some_and(|(of, file)| of == path && file.is_some()) {
            return true;
        }
        let taken = claim(&dir, path);
        if let Err(e) = &taken {
            log::warn!("no claim on the open session: {}: {e}", dir.display());
        }
        let is_free = !matches!(taken, Ok(None));
        self.session_claim.of = Some((path.to_path_buf(), taken.ok().flatten()));
        is_free
    }

    /// Once a frame: the claim goes with the open session's file.
    pub(crate) fn keep_session_claim(&mut self, now: f64) {
        let path = self.engine.path.as_deref().map(|p| std::path::absolute(p).unwrap_or_else(|_| PathBuf::from(p)));
        let Some(path) = path else {
            self.session_claim.of = None;
            return;
        };
        let is_due = match &self.session_claim.of {
            Some((of, file)) if *of == path => file.is_none() && !(0.0..AGAIN).contains(&(now - self.session_claim.asked)),
            _ => true,
        };
        if is_due {
            self.session_claim.asked = now;
            self.claim_session(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn of_many_that_ask_at_the_same_moment_one_gets_it() {
        let dir = transit_test_support::TestDir::created("session-claim");
        let session = dir.join("a.transit");
        std::fs::write(&session, "{}").unwrap();
        for _ in 0..20 {
            let start = std::sync::Barrier::new(8);
            let got: Vec<Option<File>> = std::thread::scope(|s| {
                let ask = || {
                    start.wait();
                    claim(&dir.join(DIR), &session).unwrap()
                };
                let threads: Vec<_> = (0..8).map(|_| s.spawn(ask)).collect();
                threads.into_iter().map(|t| t.join().unwrap()).collect()
            });
            assert_eq!(got.iter().flatten().count(), 1);
        }
        assert!(claim(&dir.join(DIR), &session).unwrap().is_some(), "let go of when its holder is gone");
        assert!(claim(&dir.join(DIR), &dir.join("b.transit")).unwrap().is_some(), "another session is another claim");
    }

    #[test]
    fn a_session_has_one_name_however_its_path_is_written() {
        let dir = transit_test_support::TestDir::created("session-claim-name");
        std::fs::create_dir_all(dir.join("in")).unwrap();
        std::fs::write(dir.join("a.transit"), "{}").unwrap();
        assert_eq!(key(&dir.join("a.transit")), key(&dir.join("in").join("..").join("a.transit")));
        assert_ne!(key(&dir.join("a.transit")), key(&dir.join("b.transit")));
    }
}
