//! #846: a session with a hosted plug-in is saved on a dead audio output. The plug-in's own state is
//! still there to be read on this thread as long as the audio side had the document that is saved; after
//! an edit since, the state stored last is saved, and the line says so.

use super::*;

/// The state of the fake in the session file at `path`.
fn saved_state(r: &Rig, path: &std::path::Path) -> Option<Vec<u8>> {
    let mut engine = transit_engine::Engine::default();
    engine.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
    engine.session().track(r.t).unwrap().instrument.as_ref().unwrap().state_bytes()
}

/// The plug-in was changed in its own window, unreported, before the output died, and nothing was edited
/// since: the save holds the change, and has nothing to warn of.
#[test]
fn a_save_on_a_dead_output_reads_the_plugins_that_still_belong_to_the_document() {
    let mut r = rig(true);
    let dir = transit_test_support::TestDir::new("dead-output-hosted-live");
    let path = dir.join("Saved.transit");
    r.made.last().1.set(b"turned");
    r.app.player.as_ref().unwrap().fault_runtime();
    r.frames(2);
    r.app.run("session.save_as", json!({"path": path.to_string_lossy(), "replace": true})).unwrap();
    assert_eq!(saved_state(&r, &path).as_deref(), Some(&b"turned"[..]));
    assert!(!r.app.engine.is_dirty());
    says_no_loss(&r);
}

/// The line does not warn of plug-in settings that may be missing.
fn says_no_loss(r: &Rig) {
    let line = r.app.status.last_text();
    assert!(!line.contains(crate::host::SAVED_WITH_STORED_STATES), "{line}");
}

/// The first save stores what it read, which makes a new document. The plug-ins are still that
/// document's: a second save reads them again, and has nothing to warn of either.
#[test]
fn a_second_save_on_a_dead_output_reads_the_plugins_again() {
    let mut r = rig(true);
    let dir = transit_test_support::TestDir::new("dead-output-hosted-twice");
    let path = dir.join("Saved.transit");
    r.app.player.as_ref().unwrap().fault_runtime();
    r.frames(2);
    r.made.last().1.set(b"first");
    r.app.run("session.save_as", json!({"path": path.to_string_lossy(), "replace": true})).unwrap();
    r.frames(2);
    for state in [&b"second"[..], b"third"] {
        r.made.last().1.set(state);
        r.app.run("session.save", json!({})).unwrap();
        r.frames(2);
        assert_eq!(saved_state(&r, &path).as_deref(), Some(state));
        says_no_loss(&r);
    }
}

/// An edit made on the dead output and undone: the document is the one the plug-ins belong to again.
#[test]
fn a_save_after_the_edit_was_undone_reads_the_plugins() {
    let mut r = rig(true);
    let dir = transit_test_support::TestDir::new("dead-output-hosted-undone");
    let path = dir.join("Saved.transit");
    r.made.last().1.set(b"turned");
    r.app.player.as_ref().unwrap().fault_runtime();
    r.frames(2);
    r.app.run("track.new", json!({"kind": "audio", "name": "Edited"})).unwrap();
    r.app.run("edit.undo", json!({})).unwrap();
    r.app.run("session.save_as", json!({"path": path.to_string_lossy(), "replace": true})).unwrap();
    assert_eq!(saved_state(&r, &path).as_deref(), Some(&b"turned"[..]));
    says_no_loss(&r);
}

/// A session opened on the dead output has no plug-in running that could have changed.
#[test]
fn a_session_opened_on_a_dead_output_is_saved_without_a_warning() {
    let mut r = rig(true);
    let dir = transit_test_support::TestDir::new("dead-output-hosted-opened");
    let path = dir.join("Saved.transit");
    r.app.run("session.save_as", json!({"path": path.to_string_lossy(), "replace": true})).unwrap();
    r.app.player.as_ref().unwrap().fault_runtime();
    r.frames(2);
    // The session opens; that the audio side cannot follow is what the command answers.
    let said = r.app.run("session.open", json!({"path": path.to_string_lossy()})).unwrap_err();
    assert!(said.contains("Reconnect Device"), "{said}");
    r.frames(2);
    r.made.last().1.set(b"of the session before");
    r.app.run("track.new", json!({"kind": "audio", "name": "Edited"})).unwrap();
    r.app.run("session.save", json!({})).unwrap();
    r.frames(1);
    assert_eq!(saved_state(&r, &path).as_deref(), Some(&b"factory"[..]));
    says_no_loss(&r);
}

/// On a running output a save that cannot read the plug-ins yet is refused, and the line that stays says
/// that nothing was saved.
#[test]
fn a_refused_save_on_a_running_output_goes_on_saying_that_nothing_was_saved() {
    let mut r = rig(true);
    let dir = transit_test_support::TestDir::new("live-output-refused");
    let path = dir.join("Saved.transit");
    r.app.state_guard.plan_wait = Duration::ZERO;
    r.app.run("track.new", json!({"kind": "audio", "name": "Edited"})).unwrap();
    let error = r.app.run("session.save_as", json!({"path": path.to_string_lossy(), "replace": true})).unwrap_err();
    assert!(error.starts_with("Not saved: "), "{error}");
    assert!(!path.exists() && r.app.engine.is_dirty());
    r.frames(2);
    assert_eq!(r.app.status.last_text(), error);
}

/// The document was edited after the output died: which plug-in belongs to which slot is not known any
/// more, so the edit is saved with the state stored last, and the line says what may be missing.
#[test]
fn a_save_after_an_edit_on_a_dead_output_keeps_the_stored_state_and_says_so() {
    let mut r = rig(true);
    let dir = transit_test_support::TestDir::new("dead-output-hosted-edited");
    let path = dir.join("Saved.transit");
    r.made.last().1.set(b"turned");
    r.app.player.as_ref().unwrap().fault_runtime();
    r.frames(2);
    r.app.run("track.new", json!({"kind": "audio", "name": "Edited"})).unwrap();
    r.frames(2);
    r.app.run("session.save_as", json!({"path": path.to_string_lossy(), "replace": true})).unwrap();
    assert_eq!(saved_state(&r, &path).as_deref(), Some(&b"factory"[..]), "the state stored last");
    assert!(!r.app.engine.is_dirty());
    r.frames(1);
    let line = r.app.status.last_text();
    assert_eq!(line, "Saved. The audio device had stopped: plug-in settings changed since they were last stored may not be in the file.");
}

/// The save question of a quit reads the plug-ins on a dead output too: an unreported change still asks.
#[test]
fn an_unreported_plugin_change_still_asks_to_be_saved_on_a_dead_output() {
    let mut r = rig(true);
    r.app.player.as_ref().unwrap().fault_runtime();
    r.frames(2);
    assert!(!r.app.unsaved_changes(), "nothing changed");
    r.made.last().1.set(b"turned");
    assert!(r.app.unsaved_changes());
}
