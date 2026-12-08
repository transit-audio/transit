//! Crash recovery keeps what a pass recorded over, as Stop does (#25): a take that crashed while
//! recording over existing material is placed on a copy of the playlist, so the material under it
//! stays as the previous take, straight through, in laps over a cycle and inside a punch; and a
//! recovery repeated from the autosave of a recovered session places nothing twice. Take files are
//! written to temporary folders; nothing opens a device.

use super::*;

/// The leftover autosave of the session `s` that crashed while recording `plan` (whose one take
/// file, of `frames` frames for `a`, is written here first).
fn crashed_over(root: &Path, s: &transit_model::Session, a: TrackId, plan: &Recording, frames: i64) -> (crate::autosave::Leftover, Recording) {
    let audio = root.join(crate::io::sanitize_name(&s.name)).join("Audio Files/A_01.wav");
    write_take(&audio, frames);
    let plan = Recording { takes: vec![crate::io::Take { track: a, path: audio, channels: 1 }], end: None, ..plan.clone() };
    let w = crate::autosave::Autosaver::new(root.to_path_buf());
    w.write(std::sync::Arc::new(s.clone()), None, Some(plan.clone()));
    drop(w);
    let mut left = crate::autosave::leftovers(root);
    assert_eq!(left.len(), 1);
    (left.remove(0), plan)
}

/// An engine holding `s`, as Stop would find it.
fn engine_with(s: &transit_model::Session) -> Engine {
    let mut e = Engine::default();
    let before = e.checkpoint();
    *e.session_mut() = s.clone();
    e.one_step_since(before, "Earlier edit");
    e
}

/// Compare the whole persisted document, including source metadata and every playlist/clip.
/// Audio pools are runtime caches, not undo document content. The session identity is compared
/// too: an autosave of a document with an identity is that document, and its recovery keeps the
/// identity (ADR 0039 amendment 2026-12-08, O.4.6).
fn same_document(a: &Engine, b: &Engine, context: &str) {
    assert_eq!(serde_json::to_value(a.session()).unwrap(), serde_json::to_value(b.session()).unwrap(), "{context}");
}

/// Every playlist of `t` with its clips, and which one plays.
fn playlists(e: &Engine, t: TrackId) -> (usize, Vec<transit_model::Playlist>) {
    let tr = e.session().track(t).unwrap();
    (tr.active_playlist, tr.playlists.clone())
}

/// The scenarios: an overdub straight through, a cycle recorded in two laps, and a punch inside
/// the take, each over the clip of `[0, L)` already on A.
fn scenarios() -> [(&'static str, Recording, i64); 3] {
    [
        ("overdub", plan(0, None, L), L),
        ("cycle", Recording { cycle: Some(Range::new(0, L)), ..plan(0, Some(L), 2 * L) }, 2 * L),
        ("punch", Recording { punch: Some(Range::new(L / 4, 3 * L / 4)), ..plan(0, None, L) }, L),
    ]
}

/// Crash during an overdub, during cycle recording and inside a punch over existing audio:
/// recovery places the take as Stop places it (the same playlists, clips and take numbers), and the
/// clip that was there stays on a playlist of the track as the previous take.
#[test]
fn crash_recovery_over_existing_audio_keeps_the_previous_take_as_stop_does() {
    for (n, (name, p, frames)) in scenarios().into_iter().enumerate() {
        let mut e = Engine::default();
        let a = track(&mut e, "A", "audio");
        let old = stack(&mut e, a, &[None], false)[0];
        // A document with its identity, as every document created or loaded has one.
        crate::io::give_identity(e.session_mut());
        let s = e.session().clone();
        assert!(s.id.is_some());
        let root = transit_test_support::TestDir::new(&format!("recovery-preserves-{n}"));
        let (left, p) = crashed_over(&root, &s, a, &p, frames);
        let mut r = Engine::default();
        track(&mut r, "Previously open", "audio");
        assert!(!r.undo_history().is_empty());
        // Recovery installs a document and clears the previously open document's history.
        // Give Stop that same loaded document, but with an earlier edit in its history.
        let (mut loaded, missing) = crate::autosave::open_left(&left.dir, left.origin.as_deref(), true).unwrap();
        assert!(missing.is_empty());
        crate::autosave::home_relative(&mut loaded, left.origin.as_deref());
        let rec = crate::autosave::recover(&mut r, &left).unwrap();
        assert_eq!(rec.refused, None, "{name}");
        let kept = r.session().track(a).unwrap().playlists.iter().flat_map(|pl| pl.clips.iter()).any(|c| c.id == old);
        assert!(kept, "{name}: the clip recorded over stays as the previous take: {:?}", playlists(&r, a));
        let mut live = engine_with(&loaded);
        let earlier = live.undo_history();
        assert_eq!(earlier, ["Earlier edit"]);
        let takes: Vec<(TrackId, PathBuf)> = p.takes.iter().map(|t| (t.track, t.path.clone())).collect();
        let stop = Recording { end: Some(frames), ..p.clone() };
        let placed = place_pass(&mut live, &stop, takes, true, None);
        assert_eq!(placed.refused, None, "{name}");
        assert_eq!(playlists(&r, a), playlists(&live, a), "{name}: recovery places as Stop does");
        assert_eq!(r.undo_history(), ["Record"]);
        assert_eq!(live.undo_history(), ["Earlier edit", "Record"]);
        same_document(&r, &live, name);
        assert!(r.undo() && live.undo());
        same_document(&r, &live, &format!("{name}: after undo"));
        assert_eq!(serde_json::to_value(live.session()).unwrap(), serde_json::to_value(&loaded).unwrap());
        assert_eq!(live.undo_history(), earlier);
        assert!(r.redo() && live.redo());
        same_document(&r, &live, &format!("{name}: after redo"));
        assert!(live.undo());
        assert!(live.undo(), "the earlier edit remains undoable");
        // Undo keeps the document's identity, which the loaded session brought (ADR 0039 amendment
        // 2026-12-08, O.4.6); everything else is the session before the earlier edit.
        let mut back = live.session().clone();
        assert_eq!(back.id, loaded.id, "the identity is kept");
        back.id = None;
        assert_eq!(&back, &transit_model::Session::default());
    }
}

/// A recovery repeated from the autosave of the recovered session (a second crash before the plan
/// was dropped) finds the take already placed: no second copy of the playlist, no second clip and no
/// second source.
#[test]
fn a_repeated_recovery_places_no_take_twice() {
    for (n, (name, p, frames)) in scenarios().into_iter().enumerate() {
        let mut e = Engine::default();
        let a = track(&mut e, "A", "audio");
        stack(&mut e, a, &[None], false);
        let s = e.session().clone();
        let root = transit_test_support::TestDir::new(&format!("recovery-repeated-{n}"));
        let (left, p) = crashed_over(&root, &s, a, &p, frames);
        let mut r = Engine::default();
        crate::autosave::recover(&mut r, &left).unwrap();
        let once = (playlists(&r, a), r.session().sources.len());
        crate::autosave::discard(&left);
        let w = crate::autosave::Autosaver::new(root.to_path_buf());
        w.write(r.session_arc(), None, Some(p.clone()));
        drop(w);
        let again = crate::autosave::leftovers(&root);
        assert_eq!(again.len(), 1, "{name}");
        let mut twice = Engine::default();
        let rec = crate::autosave::recover(&mut twice, &again[0]).unwrap();
        assert_eq!(rec.refused, None, "{name}");
        assert_eq!((playlists(&twice, a), twice.session().sources.len()), once, "{name}: placed once");
    }
}
