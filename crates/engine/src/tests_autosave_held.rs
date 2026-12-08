//! Media recovery holds unread (ADR 0039 amendment 2026-12-08, O.4.3) through every writer that
//! serializes a document's sources: an autosave, a kept pass's folder and a save each own a copy of
//! a held file, so discarding the crash folder it came from loses nothing; an autosave that cannot
//! make its copy publishes nothing. Files are written to temporary folders; nothing opens a device.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::io::Take;
use serde_json::json;
use transit_audio_io::AudioBuffer;
use transit_model::{PassId, TrackId, UnplacedTake};

const P: PassId = PassId::from_bits(0x5a5a_0000_1111_2222_3333_4444_5555_6666);
const Q: PassId = PassId::from_bits(0x0bad_0000_0000_0000_0000_0000_0000_0007);

/// An empty scratch folder.
fn fresh(name: &str) -> transit_test_support::TestDir {
    let d = transit_test_support::TestDir::new(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn track(e: &mut Engine, name: &str) -> TrackId {
    TrackId(e.execute("track.new", &json!({"name": name, "kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap())
}

/// A mono float take file of `frames` frames at `rate`, as a recorder writes it.
fn write_take_at(path: &Path, frames: usize, rate: u32) {
    let mut bytes = transit_audio_io::wav_float_header(1, rate, frames as u64).unwrap();
    bytes.extend((0..frames).flat_map(|i| (i as f32 / frames as f32 - 0.5).to_le_bytes()));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// The plan of pass P on track `a`'s take `file`, at `rate`.
fn plan_of(a: TrackId, file: &Path, rate: u32) -> Recording {
    Recording { pass_id: Some(P), rate, takes: vec![Take { track: a, path: file.to_path_buf(), channels: 1 }], ..Recording::new(0) }
}

/// The leftover autosave under `root` of `s` (autosaved from `origin`) while `plan` recorded, as
/// the host writes it.
fn crash(root: &Path, s: &Session, origin: Option<&Path>, plan: Option<&Recording>) -> Leftover {
    let before: Vec<PathBuf> = leftovers(root).into_iter().map(|l| l.dir).collect();
    let w = Autosaver::new(root.to_path_buf());
    w.write(Arc::new(s.clone()), origin.map(|o| o.display().to_string()), plan.cloned());
    drop(w);
    leftovers(root).into_iter().find(|l| !before.contains(&l.dir)).unwrap()
}

fn quarter() -> AudioBuffer {
    AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4_800]] }
}

/// A crash folder under `root` holding a converted take of pass P (its audio only in memory, as
/// Stop keeps it, so the folder's copy is its only one at the session's rate) listed as take 3 of
/// a plan of one: the listing is not consistent, so recovery holds the copy unread. Returns the
/// offer, the take's source and the plan.
fn held_offer(root: &Path) -> (Leftover, SourceId, Recording) {
    let mut e = Engine::default();
    let a = track(&mut e, "A");
    let take = root.join("Untitled/Audio Files/A_01.wav");
    write_take_at(&take, 44_100, 44_100);
    let p = plan_of(a, &take, 44_100);
    let s = e.session_mut();
    let src = crate::io::add_source(s, "A_01", quarter(), None, transit_audio_io::FileFormat::Wav);
    s.unplaced_takes.push(UnplacedTake::new(take.display().to_string(), "refused".into(), Some(src), false).member_of(P, 3, a));
    (crash(&root.join("Autosave"), e.session(), None, Some(&p)), src, p)
}

/// The listing of pass P in `e`'s document.
fn listed(e: &Engine) -> usize {
    e.session().unplaced_takes.iter().filter(|u| u.pass() == Some(P)).count()
}

/// The review's sequence: recover an offer whose listing is not consistent (refused, its converted
/// take held), leave it unsaved while an autosave lands as a second offer, discard the first offer,
/// recover the second: nothing is missing and the take is whole. The same again with the first
/// offer gone while the autosave still runs: its next write keeps the copy it made.
#[test]
fn an_autosave_of_a_held_take_survives_the_discard_of_its_crash_folder() {
    let mut failed = Vec::new();
    for gone_while_open in [false, true] {
        let root = fresh(if gone_while_open { "held-autosave-open" } else { "held-autosave" });
        let (first, src, _) = held_offer(&root);
        let mut r = Engine::default();
        let rec = recover(&mut r, &first).unwrap();
        assert!(rec.refused.is_some() && r.session().pool.get(src).is_none(), "refused, the take held: {rec:?}");
        // Not saved: the autosave writes the recovered document as a second offer.
        let autosaves = root.join("Autosave");
        let before: Vec<PathBuf> = leftovers(&autosaves).into_iter().map(|l| l.dir).collect();
        let w = Autosaver::new(autosaves.clone());
        w.write(r.session_arc(), None, None);
        w.flush().unwrap();
        if gone_while_open {
            discard(&first);
            w.write(r.session_arc(), None, None);
            w.flush().unwrap();
        }
        drop(w);
        let second = leftovers(&autosaves).into_iter().find(|l| !before.contains(&l.dir)).unwrap();
        discard(&first);
        assert!(!first.dir.exists(), "the first offer is discarded");
        let mut back = Engine::default();
        let rec = recover(&mut back, &second).unwrap();
        let audio = back.session().pool.get(src).map(|x| x.buffer.channels.clone());
        for (ok, what) in [
            (rec.missing.is_empty(), format!("nothing of the second offer was in the discarded folder: {:?}", rec.missing)),
            (audio == Some(quarter().channels), "the take's audio, whole".into()),
            (listed(&back) == 1, "still listed".into()),
        ] {
            if !ok {
                failed.push(format!("gone while open {gone_while_open}: {what}"));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// A pass refused in a recovered document that holds a take: its kept folder (`retain`) owns a copy
/// of the held file, so discarding the crash folder the take came from leaves the kept folder whole.
#[test]
fn a_kept_folder_of_a_document_holding_a_take_owns_its_copy() {
    let root = fresh("held-retain");
    let (first, src, _) = held_offer(&root);
    let mut r = Engine::default();
    assert!(recover(&mut r, &first).unwrap().refused.is_some());
    let other = Recording { pass_id: Some(Q), ..Recording::new(0) };
    let kept = retain(&root.join("Kept"), r.session(), None, &other).unwrap();
    discard(&first);
    let left = leftovers(&root.join("Kept")).into_iter().find(|l| l.dir == kept).unwrap();
    let mut back = Engine::default();
    let rec = recover(&mut back, &left).unwrap();
    assert!(rec.missing.is_empty(), "nothing of the kept folder was in the discarded folder: {:?}", rec.missing);
    assert_eq!(back.session().pool.get(src).map(|x| x.buffer.channels.clone()), Some(quarter().channels), "the take's audio, whole");
}

/// A session with one unsaved source whose audio is not loaded and whose file is `file`, outside
/// any autosave folder: what an autosave writes for a document holding a recovered copy.
fn holding(file: &Path) -> Session {
    let mut s = Session::default();
    let id = crate::io::add_source(&mut s, "Held", quarter(), None, transit_audio_io::FileFormat::Wav);
    s.pool.remove(id);
    let src = s.sources.iter_mut().find(|x| x.id == id).unwrap();
    src.path = file.display().to_string();
    src.unsaved = true;
    s
}

/// An autosave that cannot copy a held file into its folder fails and publishes nothing: no
/// session file appears in a new folder, and an older one in the folder stays as it was, so no
/// autosave ever names a file in another folder.
#[test]
fn an_autosave_that_cannot_copy_a_held_file_publishes_nothing() {
    let root = fresh("held-autosave-fails");
    let file = root.join("Crash/Audio Files/Held 1.wav");
    write_take_at(&file, 4_800, 48_000);
    // `Audio Files` is a file: nothing can be copied into the folder.
    let block = |a: &Autosave| std::fs::write(a.dir.join("Audio Files"), b"in the way").unwrap();
    let mut a = Autosave::create(&root.join("Autosave"), "Song").unwrap();
    block(&a);
    let failed = a.write(&holding(&file), None, None);
    assert!(failed.as_ref().is_err_and(|e| e.to_string().contains("could not be copied into")), "{failed:?}");
    assert!(!a.dir.join(SESSION).exists(), "nothing published");
    // A folder with an earlier autosave keeps it.
    let mut b = Autosave::create(&root.join("Autosave"), "Song").unwrap();
    b.write(&Session::default(), None, None).unwrap();
    let earlier = std::fs::read(b.dir.join(SESSION)).unwrap();
    block(&b);
    assert!(b.write(&holding(&file), None, None).is_err());
    assert_eq!(std::fs::read(b.dir.join(SESSION)).unwrap(), earlier, "the earlier autosave stays");
}

/// The saved source of `e`'s document `id` and the bytes of the file it names, read against the
/// folder of `e`'s session file.
fn saved_file(e: &Engine, id: SourceId) -> (String, Option<Vec<u8>>) {
    let path = e.session().sources.iter().find(|x| x.id == id).unwrap().path.clone();
    let dir = Path::new(e.path.as_deref().unwrap()).parent().unwrap().to_path_buf();
    let bytes = std::fs::read(dir.join(&path)).ok();
    (path, bytes)
}

/// A take recorded into a folder of its own (not converted, so its source names the take file) and
/// held by recovery: the first save of the untitled document, and a Save As of a saved one into
/// another folder, each bring a byte copy into the saved session's `Audio Files`, so the saved
/// session names nothing outside its folder; a save into the session's own folder copies nothing.
#[test]
fn a_held_take_is_brought_into_the_folder_of_every_save() {
    let mut failed = Vec::new();
    let root = fresh("held-save-brings");
    for saved_before in [false, true] {
        let mut check = |ok: bool, what: String| {
            if !ok {
                failed.push(format!("saved before {saved_before}: {what}"));
            }
        };
        let home = root.join(if saved_before { "Song" } else { "Untitled" });
        let origin = saved_before.then(|| home.join("Song.transit"));
        let take = home.join("Audio Files/A_01.wav");
        write_take_at(&take, 4_800, 48_000);
        let bytes = std::fs::read(&take).unwrap();
        let mut e = Engine::default();
        let a = track(&mut e, "A");
        let s = e.session_mut();
        let src = crate::io::add_source(s, "A_01", quarter(), Some(&take.display().to_string()), transit_audio_io::FileFormat::Wav);
        s.sources.last_mut().unwrap().unsaved = false;
        s.unplaced_takes.push(UnplacedTake::new(take.display().to_string(), "refused".into(), Some(src), false).member_of(P, 3, a));
        let p = plan_of(a, &take, 48_000);
        let autosaves = root.join(format!("Autosave {saved_before}"));
        let left = crash(&autosaves, e.session(), origin.as_deref(), Some(&p));
        let mut r = Engine::default();
        assert!(recover(&mut r, &left).unwrap().refused.is_some());
        check(r.session().pool.get(src).is_none(), "held".into());
        if let Some(own) = &origin {
            // A save into its own folder: the file is the session's already.
            crate::io::save_session(&mut r, &own.display().to_string()).unwrap();
            let (path, copy) = saved_file(&r, src);
            check(path == "Audio Files/A_01.wav" && copy.as_ref() == Some(&bytes), format!("own folder: {path}"));
        }
        let elsewhere = root.join(format!("Elsewhere {saved_before}/Song.transit"));
        // The first save of the untitled document, or Save As of the saved one.
        let save = if saved_before { crate::io::save_session_as } else { crate::io::save_session };
        save(&mut r, &elsewhere.display().to_string()).unwrap();
        let (path, copy) = saved_file(&r, src);
        check(path.starts_with("Audio Files/"), format!("named inside the saved session: {path}"));
        check(copy.as_ref() == Some(&bytes), "a byte copy of the take".into());
        let mut back = Engine::default();
        let missing = crate::io::open_session(&mut back, &elsewhere.display().to_string()).unwrap();
        check(missing.is_empty(), format!("reopened whole: {missing:?}"));
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
