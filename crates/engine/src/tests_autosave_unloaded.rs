//! Recovered copies through the writers that serialize a document's sources. A recovered document
//! whose pass listing is not consistent still loads the snapshot's sources (ADR 0039 amendment
//! 2026-12-08, O.4.3 as amended 2026-12-08 (2)), so an autosave owns its copy of a converted take
//! as on any recovery. A recovered copy recovery could not load is copied byte for byte by a save
//! and by an autosave, so discarding the crash folder it came from loses none of its bytes; an
//! autosave that cannot make that copy publishes nothing. Files are written to temporary folders;
//! nothing opens a device.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::io::Take;
use serde_json::json;
use transit_audio_io::AudioBuffer;
use transit_model::{PassId, TrackId, UnplacedTake};

const P: PassId = PassId::from_bits(0x5a5a_0000_1111_2222_3333_4444_5555_6666);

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
/// a plan of one: the listing is not consistent. Returns the offer and the take's source.
fn inconsistent_offer(root: &Path) -> (Leftover, SourceId) {
    let mut e = Engine::default();
    let a = track(&mut e, "A");
    let take = root.join("Untitled/Audio Files/A_01.wav");
    write_take_at(&take, 44_100, 44_100);
    let p = Recording { pass_id: Some(P), rate: 44_100, takes: vec![Take { track: a, path: take.clone(), channels: 1 }], ..Recording::new(0) };
    let s = e.session_mut();
    let src = crate::io::add_source(s, "A_01", quarter(), None, transit_audio_io::FileFormat::Wav);
    s.unplaced_takes.push(UnplacedTake::new(take.display().to_string(), "refused".into(), Some(src), false).member_of(P, 3, a));
    (crash(&root.join("Autosave"), e.session(), None, Some(&p)), src)
}

/// The listing of pass P in `e`'s document.
fn listed(e: &Engine) -> usize {
    e.session().unplaced_takes.iter().filter(|u| u.pass() == Some(P)).count()
}

/// Recover an offer whose listing is not consistent (refused; the snapshot's sources load), leave
/// it unsaved while an autosave lands as a second offer, discard the first offer, recover the
/// second: nothing is missing and the take is whole and listed.
#[test]
fn an_autosave_of_a_recovered_inconsistent_take_survives_the_discard_of_its_crash_folder() {
    let root = fresh("inconsistent-autosave");
    let (first, src) = inconsistent_offer(&root);
    let mut r = Engine::default();
    let rec = recover(&mut r, &first).unwrap();
    assert!(rec.refused.is_some(), "refused: {rec:?}");
    let mut failed = Vec::new();
    let mut check = |ok: bool, what: String| {
        if !ok {
            failed.push(what);
        }
    };
    check(r.session().pool.get(src).is_some(), "recovery loads the snapshot's source".into());
    // Not saved: the autosave writes the recovered document as a second offer.
    let autosaves = root.join("Autosave");
    let before: Vec<PathBuf> = leftovers(&autosaves).into_iter().map(|l| l.dir).collect();
    let w = Autosaver::new(autosaves.clone());
    w.write(r.session_arc(), None, None);
    w.flush().unwrap();
    drop(w);
    let second = leftovers(&autosaves).into_iter().find(|l| !before.contains(&l.dir)).unwrap();
    discard(&first);
    assert!(!first.dir.exists(), "the first offer is discarded");
    let mut back = Engine::default();
    let rec = recover(&mut back, &second).unwrap();
    let audio = back.session().pool.get(src).map(|x| x.buffer.channels.clone());
    check(rec.missing.is_empty(), format!("nothing of the second offer was in the discarded folder: {:?}", rec.missing));
    check(audio == Some(quarter().channels), "the take's audio, whole".into());
    check(listed(&back) == 1, "still listed".into());
    assert!(failed.is_empty(), "{failed:#?}");
}

/// A recovered copy that cannot be decoded (its audio existed only in memory, and the crash
/// folder's copy is damaged): recovery says it is missing or unreadable, and a save brings its
/// bytes into the session's `Audio Files`, so discarding the crash folder afterwards leaves the
/// saved session naming a file of its own with those bytes.
#[test]
fn a_save_brings_in_a_recovered_copy_that_could_not_be_read() {
    let root = fresh("unloaded-save");
    let mut e = Engine::default();
    let id = crate::io::add_source(e.session_mut(), "Keys", quarter(), None, transit_audio_io::FileFormat::Wav);
    let left = crash(&root.join("Autosave"), e.session(), None, None);
    let copies: Vec<_> = std::fs::read_dir(left.dir.join("Audio Files")).unwrap().flatten().map(|f| f.path()).collect();
    assert_eq!(copies.len(), 1, "the autosave copied the audio held only in memory");
    let damaged = b"RIFF but not a wave file anyone can decode".to_vec();
    std::fs::write(&copies[0], &damaged).unwrap();
    let mut r = Engine::default();
    let rec = recover(&mut r, &left).unwrap();
    assert_eq!(rec.missing.len(), 1, "the copy is unreadable: {:?}", rec.missing);
    let song = root.join("Saved/Song.transit");
    crate::io::save_session(&mut r, &song.display().to_string()).unwrap();
    discard(&left);
    assert!(!left.dir.exists(), "the offer is discarded");
    let path = r.session().sources.iter().find(|x| x.id == id).unwrap().path.clone();
    let named = song.parent().unwrap().join(&path);
    assert!(path.starts_with("Audio Files/"), "named inside the saved session: {path}");
    assert_eq!(std::fs::read(&named).ok(), Some(damaged), "the copy's bytes, kept: {}", named.display());
}

/// A session with one unsaved source whose audio is not loaded and whose file is `file`, outside
/// any autosave folder: what an autosave writes for a document holding a recovered copy recovery
/// could not load.
fn unloaded(file: &Path) -> Session {
    let mut s = Session::default();
    let id = crate::io::add_source(&mut s, "Unloaded", quarter(), None, transit_audio_io::FileFormat::Wav);
    s.pool.remove(id);
    let src = s.sources.iter_mut().find(|x| x.id == id).unwrap();
    src.path = file.display().to_string();
    src.unsaved = true;
    s
}

/// An autosave that cannot copy a recovered file it could not load into its folder fails and
/// publishes nothing: no session file appears in a new folder, and an older one in the folder stays
/// as it was, so no autosave ever names a file in another folder.
#[test]
fn an_autosave_that_cannot_copy_an_unloaded_recovered_file_publishes_nothing() {
    let root = fresh("unloaded-autosave-fails");
    let file = root.join("Crash/Audio Files/Unloaded 1.wav");
    write_take_at(&file, 4_800, 48_000);
    // `Audio Files` is a file: nothing can be copied into the folder.
    let block = |a: &Autosave| std::fs::write(a.dir.join("Audio Files"), b"in the way").unwrap();
    let mut a = Autosave::create(&root.join("Autosave"), "Song").unwrap();
    block(&a);
    let failed = a.write(&unloaded(&file), None, None);
    assert!(failed.as_ref().is_err_and(|e| e.to_string().contains("could not be copied into")), "{failed:?}");
    assert!(!a.dir.join(SESSION).exists(), "nothing published");
    // A folder with an earlier autosave keeps it.
    let mut b = Autosave::create(&root.join("Autosave"), "Song").unwrap();
    b.write(&Session::default(), None, None).unwrap();
    let earlier = std::fs::read(b.dir.join(SESSION)).unwrap();
    block(&b);
    assert!(b.write(&unloaded(&file), None, None).is_err());
    assert_eq!(std::fs::read(b.dir.join(SESSION)).unwrap(), earlier, "the earlier autosave stays");
}
