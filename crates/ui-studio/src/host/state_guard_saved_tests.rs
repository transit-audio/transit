//! A session reads unmodified right after it was saved when a hosted plug-in's state bytes differ
//! at a few fixed positions on every read (a counter, a random value or a time in them): the save
//! question reads a changed plug-in twice and the engine learns where its reads disagree. Any
//! other difference still asks: an edit, a plug-in's own notice, a change elsewhere in its state
//! or of its length, a plug-in whose every byte varies, and a change learned nothing from because
//! the reads were not stable (playback). A Save clicked right after an edit saves.

use super::*;

/// Saves the rig's session to a file in `dir` and lets the player confirm the saved document.
fn save(r: &mut Rig, dir: &transit_test_support::TestDir) {
    let path = dir.join("Saved.transit");
    r.app.run("session.save_as", json!({"path": path.to_string_lossy(), "replace": true})).unwrap();
    r.until_loaded(1);
    assert!(!r.app.engine.is_dirty(), "clean right after the save");
}

/// The rig with its fake instrument in `set`'s mode from now on, saved.
fn saved_with(tag: &str, set: impl Fn(&Live)) -> (Rig, Arc<Live>, transit_test_support::TestDir) {
    let mut r = rig(true);
    let (_, live) = r.made.last();
    set(&live);
    let dir = transit_test_support::TestDir::new(tag);
    save(&mut r, &dir);
    (r, live, dir)
}

/// The rig with its fake making fixed-position noise, saved.
fn noisy_saved(tag: &str) -> (Rig, Arc<Live>, transit_test_support::TestDir) {
    saved_with(tag, |live| live.noise.store(true, Ordering::Relaxed))
}

/// The fake instrument's (track, uid).
fn device(r: &Rig) -> (TrackId, u64) {
    (r.t, r.app.engine.session().track(r.t).unwrap().instrument.as_ref().unwrap().uid.get())
}

/// The timed autosave with an interval just passed.
fn timed(r: &mut Rig) {
    r.app.last_autosave = Instant::now().checked_sub(Duration::from_secs(121));
    r.app.autosave();
}

/// Frames until the transport plays (`true`) or has stopped and the player confirms the document.
fn until_playing(r: &mut Rig, playing: bool) {
    for _ in 0..200 {
        if r.app.is_playing() == playing && (playing || r.app.player.as_ref().unwrap().plays(&r.app.engine.session_arc())) {
            return;
        }
        r.frame();
    }
    panic!("the transport did not reach playing = {playing}");
}

/// The report: Save, then close with nothing changed: the question must not ask.
#[test]
fn a_noisy_plugin_does_not_make_the_close_question_ask_after_a_save() {
    let (mut r, _live, _dir) = noisy_saved("saved-noise-close");
    r.frames(10);
    assert!(!r.app.engine.is_dirty(), "the title reads unmodified");
    assert!(!r.app.unsaved_changes(), "closing right after a save does not ask");
    let (t, uid) = device(&r);
    assert_eq!(r.app.engine.state_noise_positions(t, uid), Some(NOISE_AT.len()), "the noise positions were learned");
    r.app.run_or_ask("app.quit", json!({}));
    assert!(r.app.dialog.is_none(), "Quit does not ask");
    assert!(r.app.quit_requested, "Quit goes ahead");
}

/// Asked several times, the question still does not ask.
#[test]
fn the_question_asked_again_still_does_not_ask() {
    let (mut r, _live, _dir) = noisy_saved("saved-noise-again");
    for _ in 0..4 {
        assert!(!r.app.unsaved_changes(), "no question");
        r.frames(4);
    }
}

/// A real edit inside such a plug-in, made in its own window and not reported, asks: a byte
/// outside the noise positions, or a state of another length.
#[test]
fn a_change_elsewhere_in_a_noisy_plugin_asks() {
    let (mut r, live, _dir) = noisy_saved("saved-noise-elsewhere");
    assert!(!r.app.unsaved_changes(), "the noise is learned first");
    r.frames(4);
    live.elsewhere.store(9, Ordering::Relaxed);
    assert!(r.app.unsaved_changes(), "a byte outside the noise positions is a change");
    r.app.run_or_ask("app.quit", json!({}));
    assert!(matches!(r.app.dialog, Some(Dialog::SaveChanges { .. })), "Quit asks to save");

    let (mut r, live, _dir) = noisy_saved("saved-noise-length");
    assert!(!r.app.unsaved_changes(), "the noise is learned first");
    r.frames(4);
    // The same bytes, one longer: only the length and the learned noise differ.
    let mut longer = b"factory".to_vec();
    longer.resize(NOISE_LEN + 1, 0);
    live.set(&longer);
    assert!(r.app.unsaved_changes(), "a state of another length is a change");
}

/// A plug-in whose every byte differs on every read is past the bound: the question asks.
#[test]
fn a_plugin_whose_every_byte_varies_asks() {
    let (mut r, _live, _dir) = saved_with("saved-wild", |live| live.wild.store(true, Ordering::Relaxed));
    assert!(r.app.unsaved_changes(), "too much varies to tell noise from a change");
    let (t, uid) = device(&r);
    assert!(r.app.engine.state_noise_unmaskable(t, uid));
}

/// A plug-in whose reads differ in length (the read count as text, past read 9) asks.
#[test]
fn a_plugin_whose_reads_change_length_asks() {
    let (mut r, live, _dir) = saved_with("saved-drift-length", |live| live.drifting.store(true, Ordering::Relaxed));
    live.reads.store(98, Ordering::Relaxed);
    assert!(r.app.unsaved_changes(), "reads 99 and 100 differ in length");
    let (t, uid) = device(&r);
    assert!(r.app.engine.state_noise_unmaskable(t, uid));
}

/// An edit after the save still asks, with the noisy plug-in in the session.
#[test]
fn a_real_edit_after_the_save_still_asks() {
    let (mut r, _live, _dir) = noisy_saved("saved-noise-edit");
    let t = r.t;
    r.app.run("mix.mute", json!({"track": t.0})).unwrap();
    r.frames(4);
    assert!(r.app.unsaved_changes(), "the edit is unsaved work");
    r.app.run_or_ask("app.quit", json!({}));
    assert!(matches!(r.app.dialog, Some(Dialog::SaveChanges { .. })), "Quit asks to save");
}

/// The noisy plug-in's own notice (VST3 `setDirty`, CLAP `mark_dirty`) still asks.
#[test]
fn a_noisy_plugins_own_notice_still_asks() {
    let (mut r, live, _dir) = noisy_saved("saved-noise-notice");
    live.changed.store(true, Ordering::Relaxed);
    r.frames(2);
    assert!(r.app.unsaved_changes(), "the plug-in said its state changed");
}

/// Review M1: after a Save, timed reads while the user changes the noisy plug-in in its own
/// window (outside the noise positions, unreported) do not hide the change: every timed read
/// still reads it, the autosave holds the newest state, and Close asks.
#[test]
fn timed_reads_of_a_noisy_plugin_keep_its_unreported_changes() {
    let (mut r, live, dir) = noisy_saved("saved-noise-timed");
    r.app.autosave_dir = Some(dir.join("Autosave"));
    for k in 1..=3 {
        live.elsewhere.store(k, Ordering::Relaxed);
        timed(&mut r);
        let stored = r.app.engine.session().track(r.t).unwrap().instrument.as_ref().unwrap().state_bytes().unwrap();
        assert_eq!(stored[ELSEWHERE_AT], k, "timed read {k} read the plug-in");
        r.until_loaded(1);
    }
    assert_eq!(r.app.state_guard.timed_writes, 3, "the autosave wrote after every change");
    r.app.release_autosave(true);
    r.app.autosaver.as_ref().expect("the timed autosave made the writer").flush().expect("the close was taken");
    let left = transit_engine::autosave::leftovers(&dir.join("Autosave"));
    assert_eq!(left.len(), 1);
    let mut back = transit_engine::Engine::default();
    transit_engine::autosave::recover(&mut back, &left[0]).unwrap();
    let state = back.session().track(r.t).and_then(|t| t.instrument.as_ref()).and_then(transit_model::Insert::state_bytes).unwrap();
    assert_eq!(state[ELSEWHERE_AT], 3, "the autosave holds the newest change");
    assert!(r.app.unsaved_changes(), "Close asks");
}

/// Review M2: a well-behaved plug-in whose state follows an automated parameter differs between
/// two reads while the transport plays. The question asked then learns nothing from it, so a later
/// unreported change of those same bytes still asks.
#[test]
fn reads_while_playing_teach_nothing() {
    let mut r = rig(true);
    let (_, live) = r.made.last();
    let mut base = b"factory".to_vec();
    base.resize(NOISE_LEN, 0);
    live.set(&base);
    let dir = transit_test_support::TestDir::new("saved-playing-teach");
    save(&mut r, &dir);
    r.app.run("transport.play", json!({})).unwrap();
    until_playing(&mut r, true);
    // The automation moves values in the state on every read.
    live.noise.store(true, Ordering::Relaxed);
    assert!(r.app.unsaved_changes(), "while playing the question asks");
    live.noise.store(false, Ordering::Relaxed);
    r.app.run("transport.stop", json!({})).unwrap();
    until_playing(&mut r, false);
    let (t, uid) = device(&r);
    assert_eq!(r.app.engine.state_noise_positions(t, uid), None, "nothing learned while playing");
    live.set(&base);
    save(&mut r, &dir);
    // Later, a change in the plug-in's own window it does not report, at the same bytes.
    for at in NOISE_AT {
        base[at] = 0x5a;
    }
    live.set(&base);
    r.frames(4);
    assert!(r.app.unsaved_changes(), "the unreported change asks");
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
    until_playing(&mut r, true);
    r.frames(20);
    assert!(r.app.save(), "Save while playing saves: {}", r.app.status.shown());
}

/// Review r2 SF1: a real edit that changes the plug-in's state length (a preset switch) asks, as it
/// must; after it is saved, closing with nothing changed does not ask (the noise is learned again
/// at the new length instead of the plug-in staying unmaskable for the session).
#[test]
fn after_a_saved_length_change_the_close_question_does_not_ask() {
    let (mut r, live, dir) = noisy_saved("saved-noise-relearn");
    assert!(!r.app.unsaved_changes(), "the noise is learned at the first length");
    r.frames(4);
    let mut preset = b"another preset".to_vec();
    preset.resize(NOISE_LEN + 64, 1);
    live.set(&preset);
    assert!(r.app.unsaved_changes(), "the length-changing edit asks");
    // The question stored the new state: the player confirms that document before the save.
    r.until_loaded(1);
    save(&mut r, &dir);
    r.frames(4);
    assert!(!r.app.unsaved_changes(), "Save, then close with nothing changed, does not ask");
    let (t, uid) = device(&r);
    assert_eq!(r.app.engine.state_noise_positions(t, uid), Some(NOISE_AT.len()), "learned at the new length");
    r.app.run_or_ask("app.quit", json!({}));
    assert!(r.app.dialog.is_none(), "Quit does not ask");
}

/// Review r2 guard: the timed read learns nothing from a plug-in whose own editor window is open
/// (a control held there is no gesture the host sees) and does not read it a second time; the
/// save question still learns from it. With the window closed the timed read learns.
#[test]
fn the_timed_read_learns_nothing_while_the_plugins_editor_is_open() {
    let (mut r, live, dir) = noisy_saved("saved-noise-editor");
    r.app.autosave_dir = Some(dir.join("Autosave"));
    let (t, uid) = device(&r);
    live.editor_open.store(true, Ordering::Relaxed);
    assert!(r.app.player.as_ref().unwrap().editor_open(t, transit_mix::INSTRUMENT_SLOT), "the host sees the window open");
    let before = live.reads.load(Ordering::Relaxed);
    timed(&mut r);
    assert_eq!(live.reads.load(Ordering::Relaxed) - before, 1, "read once, not again to learn");
    assert_eq!(r.app.engine.state_noise_positions(t, uid), None, "nothing learned with its editor open");
    r.until_loaded(1);
    assert!(!r.app.unsaved_changes(), "the question learns with the editor open");
    assert_eq!(r.app.engine.state_noise_positions(t, uid), Some(NOISE_AT.len()));

    let (mut r, _live, dir) = noisy_saved("saved-noise-editor-closed");
    r.app.autosave_dir = Some(dir.join("Autosave"));
    let (t, uid) = device(&r);
    timed(&mut r);
    assert_eq!(r.app.engine.state_noise_positions(t, uid), Some(NOISE_AT.len()), "with the editor closed the timed read learns");
}

/// The question reads again only the plug-ins whose bytes changed: an unchanged one is read once.
#[test]
fn the_question_reads_an_unchanged_plugin_once() {
    let mut r = rig(true);
    let t = r.t;
    r.app.engine.session_mut().track_mut(t).unwrap().mixer.inserts[0] = Some(transit_model::Insert::new(ID));
    r.wait_made(2, |app| app.player.as_ref().unwrap().live_name(t, 0).is_some() && app.player.as_ref().unwrap().plays(&app.engine.session_arc()));
    r.app.capture_plugin_states().unwrap();
    r.until_loaded(2);
    r.app.engine.mark_clean();
    let (noisy, quiet) = {
        let list = r.made.instances.lock().unwrap();
        (Arc::clone(&list[0].1), Arc::clone(&list[1].1))
    };
    noisy.noise.store(true, Ordering::Relaxed);
    let (n, q) = (noisy.reads.load(Ordering::Relaxed), quiet.reads.load(Ordering::Relaxed));
    let _ = r.app.unsaved_changes();
    assert_eq!(noisy.reads.load(Ordering::Relaxed) - n, 2, "the changed plug-in is read twice");
    assert_eq!(quiet.reads.load(Ordering::Relaxed) - q, 1, "the unchanged plug-in is read once");
}

/// KNOWN LIMIT, not a goal (the known issue for #786): a change the plug-in does not report, made
/// only in its own window and touching only bytes already learned as its noise, does not make
/// closing ask to save. The bytes are still stored, so a Save keeps them.
#[test]
fn known_limit_an_unreported_change_only_at_learned_noise_bytes_does_not_ask() {
    let (mut r, live, _dir) = noisy_saved("saved-noise-limit");
    assert!(!r.app.unsaved_changes(), "the noise is learned first");
    r.frames(4);
    live.noise.store(false, Ordering::Relaxed);
    let mut edited = b"factory".to_vec();
    edited.resize(NOISE_LEN, 0);
    for at in NOISE_AT {
        edited[at] = 0x5a;
    }
    live.set(&edited);
    assert!(!r.app.unsaved_changes(), "the known limit: this change is taken for noise");
    let stored = r.app.engine.session().track(r.t).unwrap().instrument.as_ref().unwrap().state_bytes().unwrap();
    assert_eq!(stored, edited, "the changed bytes are stored all the same");
}
