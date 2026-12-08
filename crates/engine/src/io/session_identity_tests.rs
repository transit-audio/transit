//! The identity of a session document (ADR 0039 amendment 2026-12-08, O.4.6): given once, when a
//! document is created or loaded without one, kept by its saves, autosaves and recoveries and by
//! undo, renewed by Save As (only once the file is written) and in a Save Session Copy In copy,
//! and never written into a template.

use crate::Engine;
use serde_json::json;
use std::path::Path;
use transit_model::{Session, SessionId};

fn fresh(name: &str) -> transit_test_support::TestDir {
    let d = transit_test_support::TestDir::new(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The identity the session file at `path` carries.
fn file_id(path: &Path) -> Option<SessionId> {
    Session::from_json(&std::fs::read_to_string(path).unwrap()).unwrap().id
}

fn save(e: &mut Engine, command: &str, path: &Path) {
    e.execute(command, &json!({"path": path.display().to_string()})).unwrap();
}

/// Created (a new session and the demo), saved, loaded without one, autosaved and recovered,
/// Save As and Save Session Copy In, with undo across them.
#[test]
fn a_session_gets_an_identity_once_and_save_as_and_save_copy_give_new_ones() {
    let d = fresh("session-identity");
    let mut e = Engine::default();
    e.execute("session.new", &json!({"name": "Song"})).unwrap();
    let created = e.session().id.expect("a new session has an identity");
    let demo = crate::demo::demo_engine().session().id;
    assert!(demo.is_some() && demo != Some(created) && demo != crate::demo::demo_engine().session().id, "each demo is a document of its own");
    // Saved: the file carries it and the document keeps it; a load keeps the file's.
    let song = d.join("Song.transit");
    save(&mut e, "session.save", &song);
    assert_eq!((file_id(&song), e.session().id), (Some(created), Some(created)));
    let mut opened = Engine::default();
    crate::io::open_session(&mut opened, &song.display().to_string()).unwrap();
    assert_eq!(opened.session().id, Some(created), "loaded with its identity");
    // Loaded without one: given one, which is no edit, survives undo and is written by the next save.
    let bare = d.join("Bare.transit");
    std::fs::write(&bare, Session::new("Bare", transit_time::SampleRate::HZ_48000).to_json().unwrap()).unwrap();
    assert_eq!(file_id(&bare), None);
    let mut b = Engine::default();
    crate::io::open_session(&mut b, &bare.display().to_string()).unwrap();
    let given = b.session().id.expect("given at load");
    assert!(!b.is_dirty(), "an identity given at load is not a change");
    b.execute("track.new", &json!({"kind": "audio"})).unwrap();
    assert!(b.undo() && b.redo() && b.undo());
    assert_eq!(b.session().id, Some(given), "undo and redo keep it");
    save(&mut b, "session.save", &bare);
    assert_eq!(file_id(&bare), Some(given), "the next save writes it");
    // Autosaved and recovered: the same document.
    let root = d.join("Autosave");
    let w = crate::autosave::Autosaver::new(root.clone());
    w.write(e.session_arc(), Some(song.display().to_string()), None);
    drop(w);
    let left = crate::autosave::leftovers(&root).into_iter().next().expect("the autosave is offered");
    let mut r = Engine::default();
    crate::autosave::recover(&mut r, &left).unwrap();
    assert_eq!(r.session().id, Some(created), "an autosave and its recovery are that document");
    // Save As: a new identity for the file and the open document; the old file keeps its own, and an
    // undo to before the Save As keeps the new one.
    e.execute("track.new", &json!({"kind": "audio"})).unwrap();
    let other = d.join("Other.transit");
    save(&mut e, "session.save_as", &other);
    let renewed = e.session().id.expect("an identity after Save As");
    assert_ne!(renewed, created);
    assert_eq!((file_id(&other), file_id(&song)), (Some(renewed), Some(created)));
    assert!(e.undo());
    assert_eq!(e.session().id, Some(renewed), "undo keeps the document's identity");
    // Save Session Copy In: the copy is another document; the open one keeps its own.
    let copy = d.join("Copy.transit");
    save(&mut e, "session.save_copy", &copy);
    let copied = file_id(&copy).expect("the copy has an identity");
    assert!(copied != renewed && copied != created, "a new one");
    assert_eq!(e.session().id, Some(renewed), "the open document keeps its own");
}

/// Save Session with a path that names another file than the document's own is a save to another
/// file, as Save As: the new file gets a new identity, which the document takes, and the old file
/// keeps its own. A save to the document's own file, spelled out or not, keeps the identity.
#[test]
fn saving_to_another_file_never_shares_the_identity() {
    let d = fresh("session-identity-save-elsewhere");
    let mut e = Engine::default();
    e.execute("session.new", &json!({"name": "Song"})).unwrap();
    let created = e.session().id.expect("a new session has an identity");
    let song = d.join("Song.transit");
    save(&mut e, "session.save", &song);
    e.execute("session.save", &json!({})).unwrap();
    save(&mut e, "session.save", &song);
    assert_eq!((file_id(&song), e.session().id), (Some(created), Some(created)), "its own file: kept");
    let elsewhere = d.join("Elsewhere.transit");
    save(&mut e, "session.save", &elsewhere);
    let moved = e.session().id.expect("an identity after the save elsewhere");
    assert_ne!(moved, created, "two files never share one");
    assert_eq!((file_id(&elsewhere), file_id(&song)), (Some(moved), Some(created)));
}

/// Save Session to a file link that leads to the document's own file: the save renames its file
/// over the link, never through it, so the link's place becomes a file of its own, apart from the
/// document's file. It is a save to another file: it gets a new identity and the old file keeps its
/// own. (Unix only: making a file link on Windows needs a privilege tests do not have.)
#[cfg(unix)]
#[test]
fn saving_through_a_link_to_the_own_file_never_shares_the_identity() {
    let d = fresh("session-identity-save-link");
    let mut e = Engine::default();
    e.execute("session.new", &json!({"name": "Song"})).unwrap();
    let created = e.session().id.expect("a new session has an identity");
    let song = d.join("Song.transit");
    save(&mut e, "session.save", &song);
    let link = d.join("Link.transit");
    std::os::unix::fs::symlink(&song, &link).unwrap();
    save(&mut e, "session.save", &link);
    assert!(!std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the save replaced the link with a file");
    let moved = e.session().id.expect("an identity after the save");
    assert_ne!(moved, created, "two files never share one");
    assert_eq!((file_id(&link), file_id(&song)), (Some(moved), Some(created)));
}

/// A Save As whose write fails (a folder stands at the session file's path, so the written file
/// cannot replace it) leaves the open document's identity as it was.
#[test]
fn a_failed_save_as_keeps_the_identity() {
    let d = fresh("session-identity-failed-save-as");
    let mut e = Engine::default();
    e.execute("session.new", &json!({"name": "Song"})).unwrap();
    let id = e.session().id;
    assert!(id.is_some());
    let taken = d.join("Taken.transit");
    std::fs::create_dir_all(taken.join("inside")).unwrap();
    // The Save As itself (a refused command is rolled back as a whole besides).
    let failed = crate::io::save_session_as(&mut e, &taken.display().to_string());
    assert!(failed.as_ref().is_err_and(|err| err.to_string().contains("Taken.transit")), "the write itself fails: {failed:?}");
    assert_eq!(e.session().id, id, "the identity is unchanged");
    let failed = e.execute("session.save_as", &json!({"path": taken.display().to_string(), "replace": true}));
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(e.session().id, id, "the identity is unchanged by the command");
    assert!(taken.join("inside").is_dir(), "the folder is left as it was");
}

/// Save As Template writes no identity; two sessions loaded from one template file each get one of
/// their own, neither the template's source document's.
#[test]
fn a_session_from_a_template_gets_a_fresh_identity() {
    let d = fresh("session-identity-template");
    let mut e = Engine::default();
    e.execute("session.new", &json!({"name": "Song"})).unwrap();
    let template = d.join("Template.transit");
    save(&mut e, "session.save_template", &template);
    assert_eq!(file_id(&template), None, "a template carries no identity");
    let load = || {
        let mut x = Engine::default();
        crate::io::open_session(&mut x, &template.display().to_string()).unwrap();
        x.session().id
    };
    let (first, second) = (load(), load());
    assert!(first.is_some() && second.is_some(), "each gets one");
    assert_ne!(first, second, "two sessions made from one template are two documents");
    assert!(first != e.session().id && second != e.session().id);
}
