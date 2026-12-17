//! Held MIDI journals across several passes (#808): a placed pass's journal, its only
//! recoverable copy, is deleted only once a durable save holds the pass's clips, whatever passes
//! come after it, and every journal is released once that save is confirmed. The autosave writer
//! is driven with its test gate: held (a writer lagging behind until the crash) or failing; a
//! crash is the app dropped with the writer held, so nothing still waiting reaches the disk.
use super::audit_tests::{pitches, play_note};
use super::*;
use std::path::{Path, PathBuf};
use transit_engine::autosave::TestGate;
use transit_model::TrackId;

fn gate(app: &StudioApp, g: TestGate) {
    app.autosaver.as_ref().unwrap().set_test_gate(g);
}

/// The writer catches up once: the current state is handed over and written, then it lags again.
fn land(app: &mut StudioApp) {
    gate(app, TestGate::Open);
    assert!(app.write_autosave(), "the write landed");
    gate(app, TestGate::Held);
}

/// Record one pass with the note `key` and leave it recording; the pass's journal.
fn record(app: &mut StudioApp, t: TrackId, key: u8) -> PathBuf {
    cmd(app, "transport.record", json!({})).unwrap();
    until(app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    steps(app, 5);
    play_note(app, t, key);
    let journal = app.midi_journal.as_mut().unwrap();
    journal.flush().unwrap();
    journal.path().to_path_buf()
}

fn stop(app: &mut StudioApp) {
    cmd(app, "transport.stop", json!({})).unwrap();
    until(app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    steps(app, 3);
}

/// An armed MIDI track and pass A (C4) recording, its recording-time autosave on disk (the
/// session without the clip, the plan naming A's journal unplaced); the writer lags from here.
fn first_pass_on_disk() -> (StudioApp, TrackId, PathBuf, transit_test_support::TestDir) {
    let (mut app, dir) = armed();
    let t = app.engine.session().tracks[0].id;
    let a = record(&mut app, t, 60);
    land(&mut app);
    (app, t, a, dir)
}

/// The crash, then the next launch's recovery of the one leftover autosave: the pitches on `t`
/// and the status said.
fn crash_and_recover(app: StudioApp, dir: &Path, t: TrackId) -> (Vec<u8>, String) {
    gate(&app, TestGate::Held);
    drop(app);
    let left = transit_engine::autosave::leftovers(&dir.join("Autosave"));
    assert_eq!(left.len(), 1, "one leftover autosave");
    let mut next = StudioApp::new(Engine::default(), None, Services::default());
    next.autosave_dir = Some(dir.join("Autosave"));
    next.recover(&left[0]);
    (pitches(&next, t), next.status.shown().to_string())
}

/// The writer catching up after the passes, one action at a time: a write of the current state
/// lands, the held journals are polled, and so on until none is held.
#[derive(Clone, Copy, Debug)]
enum CatchUp {
    Land,
    Poll,
}
const CATCH_UP: [CatchUp; 4] = [CatchUp::Land, CatchUp::Poll, CatchUp::Land, CatchUp::Poll];

fn catch_up(app: &mut StudioApp, done: usize) {
    for action in &CATCH_UP[..done] {
        match action {
            CatchUp::Land => land(app),
            CatchUp::Poll => app.poll_journal(),
        }
    }
}

/// Three passes in a row while the writer lags after pass A's recording-time autosave: every
/// journal is kept (three held); a crash then recovers A from its journal (B and C never reached
/// a durable autosave, and their journals stay on disk). The writer then catches up, and a crash
/// after each step of that recovers every pass exactly once, while the held journals drop to one
/// and then none, each deleted only after a landed write holds its clip.
#[test]
fn three_passes_with_a_lagging_autosaver_keep_every_journal_until_a_landed_write_holds_its_clip() {
    for done in 0..=CATCH_UP.len() {
        let (mut app, t, a, dir) = first_pass_on_disk();
        stop(&mut app);
        let b = record(&mut app, t, 64);
        stop(&mut app);
        let c = record(&mut app, t, 67);
        stop(&mut app);
        assert_eq!(pitches(&app, t), vec![60, 64, 67], "three passes placed in memory");
        let lagging = (app.held_journals.len(), a.is_file() && b.is_file() && c.is_file());
        catch_up(&mut app, done);
        let (held, expect_held) = (app.held_journals.len(), [3, 3, 1, 1, 0][done]);
        let gone = [!a.exists(), !b.exists(), !c.exists()];
        let (recovered, status) = crash_and_recover(app, &dir, t);
        let at = format!("crash after {:?}", &CATCH_UP[..done]);
        if done == 0 {
            assert_eq!(recovered, vec![60], "{at}: A once from its journal; status {status:?}");
            assert!(b.is_file() && c.is_file(), "{at}: B's and C's journals stay on disk");
        } else {
            assert_eq!(recovered, vec![60, 64, 67], "{at}: every pass exactly once; status {status:?}");
        }
        assert_eq!(lagging, (3, true), "every pass's journal held, on disk, while nothing landed");
        assert_eq!(held, expect_held, "{at}: journals held");
        // A and B go once the write holding their clips has landed and been seen; C after its own
        // handoff.
        assert_eq!(gone, [done >= 2, done >= 2, done >= 4], "{at}: journals deleted (A, B, C)");
    }
}

/// An autosave that fails after pass A's recording-time autosave: pass A's and pass B's journals
/// stay held through the failure and a crash then recovers A; the next write that lands releases
/// them, and a crash after each step of that recovers each pass exactly once.
#[test]
fn an_autosave_that_fails_then_lands_releases_the_journals_only_after_it_lands() {
    for done in 0..=CATCH_UP.len() {
        let (mut app, t, a, dir) = first_pass_on_disk();
        gate(&app, TestGate::Failing);
        stop(&mut app);
        assert!(!app.write_autosave(), "the write after pass A failed");
        app.poll_journal();
        assert_eq!(app.held_journals.len(), 1, "A's journal held through the failure");
        let b = record(&mut app, t, 64);
        stop(&mut app);
        assert!(!app.write_autosave(), "the write after pass B failed");
        app.poll_journal();
        let failing = (app.held_journals.len(), a.is_file() && b.is_file());
        gate(&app, TestGate::Held);
        catch_up(&mut app, done);
        let (held, expect_held) = (app.held_journals.len(), [2, 2, 1, 1, 0][done]);
        let gone = [!a.exists(), !b.exists()];
        let (recovered, status) = crash_and_recover(app, &dir, t);
        let at = format!("crash after {:?}", &CATCH_UP[..done]);
        if done == 0 {
            assert_eq!(recovered, vec![60], "{at}: A once from its journal; status {status:?}");
            assert!(b.is_file(), "{at}: B's journal stays on disk");
        } else {
            assert_eq!(recovered, vec![60, 64], "{at}: both passes exactly once; status {status:?}");
        }
        assert_eq!(failing, (2, true), "both journals held, on disk, through the failures");
        assert_eq!(held, expect_held, "{at}: journals held");
        assert_eq!(gone, [done >= 2, done >= 4], "{at}: journals deleted (A, B)");
    }
}

/// The user saves between passes: the saved session file holds pass A, so A's journal goes at
/// once. Pass B's recording-time autosave lands, the writer lags, pass C is placed after it: B's
/// journal is kept, and a crash recovers A (from the session) and B (from its journal) once each.
#[test]
fn a_save_between_passes_releases_the_saved_pass_and_keeps_the_next_until_durable() {
    let (mut app, t, a, dir) = first_pass_on_disk();
    stop(&mut app);
    assert_eq!(app.held_journals.len(), 1, "A's journal held after its Stop");
    let file = dir.join("Song.transit").to_string_lossy().into_owned();
    cmd(&mut app, "session.save", json!({"path": file})).unwrap();
    assert!(!app.engine.is_dirty(), "saved");
    steps(&mut app, 2);
    assert!(app.held_journals.is_empty() && !a.exists(), "the saved session file holds A: its journal released");
    let b = record(&mut app, t, 64);
    land(&mut app);
    stop(&mut app);
    let c = record(&mut app, t, 67);
    stop(&mut app);
    let lagging = (app.held_journals.len(), b.is_file() && c.is_file());
    let (recovered, status) = crash_and_recover(app, &dir, t);
    assert_eq!(recovered, vec![60, 64], "A from the session, B from its journal, once each; status {status:?}");
    assert_eq!(lagging, (2, true), "B's and C's journals held, on disk, while the writer lags");
}

/// Closing with the autosave kept, two passes held: the kept write names B placed and holds A's
/// clip, so A's journal goes once it landed and B's stays for recovery, which then has both
/// once. When that kept write fails, both journals stay and the autosave on disk (A's
/// recording-time one) recovers A from its journal.
#[test]
fn closing_with_the_autosave_kept_releases_a_journal_only_once_the_kept_write_landed() {
    for fails in [true, false] {
        let (mut app, t, a, dir) = first_pass_on_disk();
        stop(&mut app);
        let b = record(&mut app, t, 64);
        stop(&mut app);
        let held = app.held_journals.len();
        gate(&app, if fails { TestGate::Failing } else { TestGate::Open });
        assert_eq!(app.close_autosave(), !fails, "the kept write landed (or failed)");
        let closed = (app.held_journals.len(), a.exists(), b.exists());
        let at = if fails { "kept write failed" } else { "kept write landed" };
        let (recovered, status) = crash_and_recover(app, &dir, t);
        let want: &[u8] = if fails { &[60] } else { &[60, 64] };
        assert_eq!(recovered, want, "{at}: each recoverable pass once; status {status:?}");
        assert_eq!(held, 2, "{at}: both journals held before the close");
        assert_eq!(closed, (0, fails, true), "{at}: the close took the held journals; on disk (A, B)");
    }
}
