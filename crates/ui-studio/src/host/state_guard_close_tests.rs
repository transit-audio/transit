//! Issue #789: the window's close checks for unsaved changes once. Before, a close on a modified
//! session ran the check, then the save question's own check, which found the document the first
//! check had just changed not yet confirmed and failed as "still updating" on every such close.

use super::*;

/// A change the plug-in did not report, then the window's close: the question goes up, the live
/// state was read (first read and its recheck), and nothing said the session was still updating.
#[test]
fn a_close_on_a_modified_session_checks_once() {
    let mut r = rig(false);
    let (_, live) = r.made.last();
    live.set(b"patch D");
    r.frames(2);
    let before = live.reads.load(Ordering::Relaxed);
    r.app.request_close();
    assert!(matches!(r.app.dialog, Some(Dialog::SaveChanges { .. })), "the close asks to save");
    let status = r.app.status.last_text().to_lowercase();
    assert!(!status.contains("still updating"), "a second check was refused: {status}");
    assert_eq!(live.reads.load(Ordering::Relaxed) - before, 2, "one check: the read and its recheck");
    assert!(!r.app.closing(), "closing waits for the answer");
}

/// On a session with no unsaved changes the close starts closing with no question.
#[test]
fn a_close_on_a_clean_session_starts_closing_without_asking() {
    let mut r = rig(false);
    r.app.request_close();
    assert!(r.app.dialog.is_none(), "nothing to ask");
    assert!(r.app.quit_requested, "Quit goes ahead");
    r.frames(1);
    assert!(r.app.closing(), "the next frame starts closing");
}
