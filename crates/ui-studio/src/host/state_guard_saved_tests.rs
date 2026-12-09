//! A session reads unmodified right after it was saved, whatever its hosted plug-ins do on their
//! own: a plug-in whose state bytes differ on every read (a timestamp, a counter or an id in them)
//! does not make the save question ask, and a Save clicked right after an edit saves. What the
//! user did after the save still asks: an edit, a plug-in's own notice.

use super::*;

/// Saves the rig's session to a file in `dir` and lets the player confirm the saved document.
fn save(r: &mut Rig, dir: &transit_test_support::TestDir) {
    let path = dir.join("Saved.transit");
    r.app.run("session.save_as", json!({"path": path.to_string_lossy(), "replace": true})).unwrap();
    r.until_loaded(1);
    assert!(!r.app.engine.is_dirty(), "clean right after the save");
}

/// The rig with its fake drifting from now on, saved.
fn drifting_saved(tag: &str) -> (Rig, transit_test_support::TestDir) {
    let mut r = rig(true);
    let (_, live) = r.made.last();
    live.drifting.store(true, Ordering::Relaxed);
    let dir = transit_test_support::TestDir::new(tag);
    save(&mut r, &dir);
    (r, dir)
}

/// The report: Save, then close with nothing changed: the question must not ask.
#[test]
fn a_drifting_plugin_does_not_make_the_close_question_ask_after_a_save() {
    let (mut r, _dir) = drifting_saved("saved-drift-close");
    r.frames(10);
    assert!(!r.app.engine.is_dirty(), "the title reads unmodified");
    assert!(!r.app.unsaved_changes(), "closing right after a save does not ask");
    r.app.run_or_ask("app.quit", json!({}));
    assert!(r.app.dialog.is_none(), "Quit does not ask");
    assert!(r.app.quit_requested, "Quit goes ahead");
}

/// Asked twice, the question still does not ask: the plug-in stays known as drifting.
#[test]
fn the_question_asked_again_still_does_not_ask() {
    let (mut r, _dir) = drifting_saved("saved-drift-twice");
    for _ in 0..3 {
        assert!(!r.app.unsaved_changes(), "no question");
        r.frames(4);
    }
}

/// An edit after the save still asks, with the drifting plug-in in the session.
#[test]
fn a_real_edit_after_the_save_still_asks() {
    let (mut r, _dir) = drifting_saved("saved-drift-edit");
    let t = r.t;
    r.app.run("mix.mute", json!({"track": t.0})).unwrap();
    r.frames(4);
    assert!(r.app.unsaved_changes(), "the edit is unsaved work");
    r.app.run_or_ask("app.quit", json!({}));
    assert!(matches!(r.app.dialog, Some(Dialog::SaveChanges { .. })), "Quit asks to save");
}

/// The drifting plug-in's own notice (VST3 `setDirty`, CLAP `mark_dirty`) still asks.
#[test]
fn a_drifting_plugins_own_notice_still_asks() {
    let (mut r, _dir) = drifting_saved("saved-drift-notice");
    let (_, live) = r.made.last();
    live.changed.store(true, Ordering::Relaxed);
    r.frames(2);
    assert!(r.app.unsaved_changes(), "the plug-in said its state changed");
}

/// The dialog's Save, some frames after the question stored a change the plug-in did not report,
/// saves (the stored state is applied by then).
#[test]
fn the_dialogs_save_after_the_question_stored_a_change_saves() {
    let mut r = rig(false);
    let (_, live) = r.made.last();
    live.set(b"patch C");
    let dir = transit_test_support::TestDir::new("saved-dialog");
    r.app.engine.path = Some(dir.join("Dialog.transit").to_string_lossy().into_owned());
    r.app.run_or_ask("app.quit", json!({}));
    assert!(matches!(r.app.dialog, Some(Dialog::SaveChanges { .. })), "asks");
    r.frames(10);
    assert!(r.app.save(), "the dialog's Save saves: {}", r.app.status.shown());
    assert!(!r.app.unsaved_changes(), "and the session is clean");
}

/// A Save right after an edit, before the audio side applied it, waits for it and saves instead
/// of refusing ("still updating"), so a Save the user clicked is a Save. The wait is made
/// unbounded here, so the test ends on the handshake, not on a time.
#[test]
fn a_save_right_after_an_edit_waits_for_the_plan_and_saves() {
    let engine = transit_engine::Engine::default();
    let clock: Arc<dyn transit_playback::backend::null::PaceClock> = Arc::new(super::round2::FreeClock(AtomicU64::new(0)));
    let player = transit_playback::Player::with_null_device_clock(engine.session_arc(), clock);
    let mut r = rig_with(engine, player, false, false);
    r.app.state_guard.plan_wait = Duration::from_secs(600);
    let dir = transit_test_support::TestDir::new("saved-right-after");
    r.app.engine.path = Some(dir.join("After.transit").to_string_lossy().into_owned());
    let t = r.t;
    r.app.run("mix.mute", json!({"track": t.0})).unwrap();
    assert!(r.app.save(), "Save right after the edit saves: {}", r.app.status.shown());
    assert!(!r.app.engine.is_dirty(), "the edit is saved");
}

/// Save while the transport plays saves.
#[test]
fn a_save_while_playing_saves() {
    let mut r = rig(false);
    let dir = transit_test_support::TestDir::new("saved-playing");
    r.app.engine.path = Some(dir.join("Playing.transit").to_string_lossy().into_owned());
    r.app.run("transport.play", json!({})).unwrap();
    for _ in 0..200 {
        if r.app.is_playing() {
            break;
        }
        r.frame();
    }
    assert!(r.app.is_playing(), "playing");
    r.frames(20);
    assert!(r.app.save(), "Save while playing saves: {}", r.app.status.shown());
}
